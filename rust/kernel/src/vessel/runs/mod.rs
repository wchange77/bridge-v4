//! A pull-only coordinator. No local runtime socket, command, native session,
//! process arguments, permission answer or filesystem path crosses this boundary.
mod access;
pub(super) mod control;
mod queue;
mod workflow;

use super::{Vessel, db, workspace};
use access::{Access, Grant, Route, Side};
use axum::{
    body::to_bytes,
    extract::{ConnectInfo, Request, State},
    http::HeaderMap,
    response::Response,
};
use rusqlite::TransactionBehavior;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use vessel_intel::{Error, Result, digest};

const TTL: Duration = Duration::from_secs(45);
type Presence = BTreeMap<String, Online>;

pub(super) struct Coordinator {
    policy: PathBuf,
    devices: Mutex<Presence>,
    control: control::Relay,
}

impl Coordinator {
    pub(super) fn new(state: &Path) -> Self {
        Self {
            policy: state.join("vessel-runs.json"),
            devices: Mutex::new(Presence::new()),
            control: control::Relay::new(state),
        }
    }
}

#[derive(Deserialize, Eq, PartialEq, Clone)]
#[serde(deny_unknown_fields)]
struct Worker {
    instance: String,
    scope: String,
    stream: Option<String>,
}

fn id(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

impl Worker {
    fn validate(&self) -> Result<()> {
        if id(&self.instance)
            && crate::pow::sha256(&self.scope)
            && self.stream.as_ref().is_none_or(|s| id(s))
        {
            Ok(())
        } else {
            Err(Error::Invalid)
        }
    }

    fn offer(&self, grant: &Grant) -> String {
        if let Some(stream) = &self.stream {
            return digest(
                &json!(["crush-room-offer-v1", grant.stamp, self.scope, stream]).to_string(),
            );
        }
        digest(&format!(
            "crush-run-offer-v1\0{}\0{}",
            grant.stamp, self.scope
        ))
    }
}

#[derive(Clone)]
struct Online {
    worker: Worker,
    seen: Instant,
    ready: bool,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
enum Command {
    List {},
    Run {
        route: Route,
        action: Action,
    },
    Workflows {},
    Workflow {
        route: Route,
        action: Action,
        ticket: Option<workflow::Ticket>,
        proof: Option<workflow::Proof>,
    },
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
enum Action {
    Recent {},
    Stream {
        stream: String,
    },
    Sync {
        stream: String,
        after: i64,
    },
    Letter {
        stream: String,
        id: String,
    },
    Post {
        stream: String,
        epoch: String,
        previous: Option<String>,
        id: String,
        offer: String,
        text: String,
        copy: String,
    },
    Get {
        id: String,
    },
    Submit {
        id: String,
        text: String,
        offer: String,
    },
    Cancel {
        id: String,
    },
    Pulse {
        worker: Worker,
        ready: bool,
        previous: Option<String>,
    },
    Stop {
        worker: Worker,
    },
    Claim {
        id: String,
        worker: Worker,
    },
    Start {
        id: String,
        worker: Worker,
        text: Option<String>,
    },
    Finish {
        id: String,
        worker: Worker,
        status: String,
        answer: Option<String>,
    },
}

fn prune(live: &mut Presence, now: Instant) {
    live.retain(|_, row| now.saturating_duration_since(row.seen) < TTL);
}

fn list(access: &Access, live: &Presence) -> Value {
    let rows: Vec<_> = access
        .iter()
        .map(|(route, grant)| {
            let online = live.get(&grant.stamp).filter(|row| row.ready);
            json!({"route":route, "side":if grant.side == Side::Worker {"worker"} else {"sender"},
            "online":online.is_some(), "offer":online.map(|row|row.worker.offer(grant))})
        })
        .collect();
    json!({"routes":rows,"ttl":TTL.as_secs()})
}

fn headers_ok(headers: &HeaderMap) -> bool {
    let one = |key: &str| headers.get_all(key).iter().count() == 1;
    one("authorization")
        && one("x-bridge")
        && one("content-type")
        && headers["x-bridge"] == "1"
        && headers["content-type"] == "application/json"
        && !headers.contains_key("origin")
        && !headers.contains_key("cookie")
        && !headers.contains_key("sec-fetch-site")
        && !headers.contains_key("content-encoding")
}

fn perform(app: &Vessel, headers: &HeaderMap, command: Command) -> Result<Value> {
    // Match the lock order of the vessel administrator and health writers.
    // Fail bad identities before acquiring the exclusive registry lock.
    app.members.intel_identity(headers)?;
    let _guard = app
        .members
        .intel_write_lock()
        .map_err(|_| Error::Unavailable)?;
    let workflow = matches!(command, Command::Workflow { .. } | Command::Workflows {});
    let authorize = || {
        if workflow {
            access::authorized(
                app,
                headers,
                access::Scope::Workflow,
                &app.runs.policy.with_file_name("vessel-workflows.json"),
            )
        } else {
            access::authorize(app, headers)
        }
    };
    let access = authorize()?;
    let mut live = app.runs.devices.lock().map_err(|_| Error::Unavailable)?;
    prune(&mut live, Instant::now());
    let (route, action, ticket, proof) = match command {
        Command::Run { route, action } => (route, action, None, None),
        Command::Workflow {
            route,
            action,
            ticket,
            proof,
        } => (route, action, ticket, proof),
        Command::List {} | Command::Workflows {} => return Ok(list(&access, &live)),
    };
    let grant = access.get(&route).ok_or(Error::Forbidden)?;
    let mut conn = db::open(&app.shared_db).map_err(queue::db_error)?;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(queue::db_error)?;
    let now = Instant::now();
    prune(&mut live, now);
    let when = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::Unavailable)?
        .as_millis() as i64;
    let mut pending = live.get(&grant.stamp).cloned();
    let apply = |action| queue::apply(&tx, grant, &mut pending, action, &app.privacy, now, when);
    let result = if workflow {
        workflow::apply(&tx, grant, action, ticket, proof, when, apply)?
    } else {
        let mut apply = apply;
        apply(action)?
    };
    // Also check the separately replaceable policy file and token expiration.
    if authorize()?.get(&route) != Some(grant) {
        return Err(Error::Forbidden);
    }
    if pending
        .as_ref()
        .is_some_and(|row| row.seen.elapsed() >= TTL)
    {
        return Err(Error::Unavailable);
    }
    tx.commit().map_err(queue::db_error)?;
    if let Some(row) = pending {
        live.insert(grant.stamp.clone(), row);
    } else {
        live.remove(&grant.stamp);
    }
    Ok(result)
}

pub(super) async fn endpoint(
    State(app): State<Arc<Vessel>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    // The raw vessel listener has no TLS. Terminate a verified private TLS or
    // SSH transport at loopback. Never infer trust from proxy headers.
    if !addr.ip().is_loopback() {
        return workspace::reply(Err(Error::Forbidden));
    }
    let (parts, body) = req.into_parts();
    if parts.uri.query().is_some() || !headers_ok(&parts.headers) {
        return workspace::reply(Err(Error::Forbidden));
    }
    let bytes = tokio::time::timeout(Duration::from_secs(5), to_bytes(body, 32768)).await;
    let Ok(Ok(bytes)) = bytes else {
        return workspace::reply(Err(Error::Invalid));
    };
    let Ok(command) = serde_json::from_slice::<Command>(&bytes) else {
        return workspace::reply(Err(Error::Invalid));
    };
    let result = tokio::task::spawn_blocking(move || perform(&app, &parts.headers, command))
        .await
        .unwrap_or(Err(Error::Unavailable));
    workspace::reply(result.map(|data| json!({"schema":"crush.runs/1","data":data})))
}

#[cfg(test)]
mod tests;
