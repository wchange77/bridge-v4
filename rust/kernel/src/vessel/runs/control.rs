//! On-demand pairing and a bounded, opaque transit slot per direction.
//! Execution receipts, chat streams and controls have independent policies.
use super::{Access, Grant, Route, Side, Vessel, access, headers_ok, id, workspace};
use axum::{
    body::to_bytes,
    extract::{ConnectInfo, Request, State},
    http::HeaderMap,
    response::Response,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use vessel_intel::{Error, Result};

const MAX_LINKS: usize = 16;
const PAIR: Duration = Duration::from_secs(120);
const WAIT: Duration = Duration::from_secs(12);
const LIVE: Duration = Duration::from_secs(4);
// The relay accepts only canonical hex ciphertext. Arbitrary base64url binary
// can be indistinguishable from credentials to the shared outbound scanner.
const LIMIT: usize = 672 * 1024;
const VIEW_LIMIT: usize = 96 * 1024;
const DURATION: Duration = Duration::from_secs(60 * 60);
type Rooms = BTreeMap<String, Session>;

pub(super) struct Relay {
    policy: PathBuf,
    rooms: Mutex<Rooms>,
}

impl Relay {
    pub(super) fn new(state: &Path) -> Self {
        Self {
            policy: state.join("vessel-control.json"),
            rooms: Mutex::new(Rooms::new()),
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
enum Command {
    List {},
    Control {
        route: Route,
        grant: String,
        link: String,
        key: String,
        action: Action,
    },
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
enum Action {
    Open {
        target: String,
        files: bool,
        direct: bool,
    },
    Join {
        host: String,
        files: bool,
    },
    Confirm {
        peer: String,
    },
    Exchange {
        packet: Option<Packet>,
    },
    Close {},
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Packet {
    seq: u32,
    body: String,
}

#[derive(Clone)]
struct End {
    key: String,
    seen: Instant,
    confirmed: bool,
    sent: u32,
    pending: Option<Packet>,
}

impl End {
    fn new(key: String, now: Instant) -> Self {
        Self {
            key,
            seen: now,
            confirmed: false,
            sent: 0,
            pending: None,
        }
    }

    fn send(&mut self, packet: Packet, max: usize) -> Result<()> {
        if self.pending.is_some()
            || self.sent.checked_add(1) != Some(packet.seq)
            || !(60..=max).contains(&packet.body.len())
            || !packet.body.len().is_multiple_of(2)
            || !packet
                .body
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
        {
            return Err(Error::Forbidden);
        }
        self.sent = packet.seq;
        self.pending = Some(packet);
        Ok(())
    }
}

#[derive(Clone)]
struct Session {
    opened: Instant,
    target: String,
    link: String,
    files: bool,
    direct: bool,
    host: End,
    viewer: Option<End>,
}

impl Session {
    fn active(&self) -> bool {
        self.host.confirmed && self.viewer.as_ref().is_some_and(|v| v.confirmed)
    }

    fn expired(&self, now: Instant) -> bool {
        let (age, idle) = if self.active() {
            (DURATION, LIVE)
        } else {
            (PAIR, WAIT)
        };
        let stale = |end: &End| now.saturating_duration_since(end.seen) >= idle;
        now.saturating_duration_since(self.opened) >= age
            || stale(&self.host)
            || self.viewer.as_ref().is_some_and(stale)
    }

    fn end_mut(&mut self, side: Side) -> Result<(&mut End, Option<&mut End>)> {
        match side {
            Side::Worker => Ok((&mut self.host, self.viewer.as_mut())),
            Side::Sender => Ok((
                self.viewer.as_mut().ok_or(Error::Forbidden)?,
                Some(&mut self.host),
            )),
        }
    }

    fn state(&self, side: Side, packet: Option<Packet>) -> Value {
        let (me, peer) = match side {
            Side::Worker => (Some(&self.host), self.viewer.as_ref()),
            Side::Sender => (self.viewer.as_ref(), Some(&self.host)),
        };
        json!({
            "link":self.link, "target":self.target, "direct":self.direct, "files":self.files,
            "peer":peer.map(|e|&e.key), "confirmed":me.is_some_and(|e|e.confirmed),
            "active":self.active(), "pending":me.is_some_and(|e|e.pending.is_some()), "packet":packet
        })
    }
}

fn files_allowed(access: &Access, route: &Route) -> bool {
    route.source == "screen"
        && access.contains_key(&Route {
            source: "files".into(),
            ..route.clone()
        })
}

fn list(access: &Access, rooms: &Rooms) -> Value {
    let routes: Vec<_> = access
        .iter()
        .filter(|(r, _)| r.source != "files")
        .map(|(route, grant)| {
            let room = rooms.get(&grant.stamp);
            let offer = room
                .filter(|r| r.viewer.is_none() && grant.side == Side::Sender)
                .map(|r| {
                    json!({"link":r.link, "target":r.target, "host":r.host.key,
                "files":r.files, "direct":r.direct})
                });
            json!({
                "route":route, "grant":grant.stamp, "files":files_allowed(access, route),
                "side":if grant.side == Side::Worker {"host"} else {"viewer"},
                "busy":room.is_some(), "offer":offer
            })
        })
        .collect();
    json!({"routes":routes})
}

struct Call<'a> {
    grant: &'a Grant,
    link: String,
    key: String,
    files: bool,
    now: Instant,
}

fn transact(rooms: &mut Rooms, call: Call<'_>, action: Action) -> Result<Value> {
    let Call {
        grant,
        link,
        key,
        files,
        now,
    } = call;
    let side = grant.side;
    if !id(&link) || !crate::pow::sha256(&key) {
        return Err(Error::Invalid);
    }
    let previous = rooms.get(&grant.stamp);
    let mut packet = None;
    let next = match action {
        Action::Open {
            target,
            files: share,
            direct,
        } => {
            if side != Side::Worker
                || !id(&target)
                || (share && !files)
                || previous.is_some()
                || rooms.len() >= MAX_LINKS
            {
                return Err(Error::Forbidden);
            }
            Session {
                opened: now,
                target,
                link,
                files: share,
                direct,
                host: End::new(key, now),
                viewer: None,
            }
        }
        _ => {
            let mut room = previous
                .filter(|r| r.link == link && !r.expired(now))
                .ok_or(Error::Forbidden)?
                .clone();
            if let Action::Join {
                host,
                files: request,
            } = action
            {
                if side != Side::Sender
                    || room.viewer.is_some()
                    || host != room.host.key
                    || host == key
                    || (request && !room.files)
                {
                    return Err(Error::Forbidden);
                }
                room.files = request;
                room.viewer = Some(End::new(key, now));
            } else {
                let active = room.active();
                let direct = room.direct;
                let (me, peer) = room.end_mut(side)?;
                if me.key != key {
                    return Err(Error::Forbidden);
                }
                me.seen = now;
                match action {
                    Action::Close {} => {
                        rooms.remove(&grant.stamp);
                        return Ok(json!({"closed":true}));
                    }
                    Action::Confirm { peer: expected } => {
                        if me.confirmed || peer.is_none_or(|p| p.key != expected) {
                            return Err(Error::Forbidden);
                        }
                        me.confirmed = true;
                    }
                    Action::Exchange { packet: outgoing } => {
                        if let Some(outgoing) = outgoing {
                            if !active || direct {
                                return Err(Error::Forbidden);
                            }
                            me.send(
                                outgoing,
                                if side == Side::Worker {
                                    LIMIT
                                } else {
                                    VIEW_LIMIT
                                },
                            )?;
                        }
                        if active {
                            packet = peer.and_then(|p| p.pending.take());
                        }
                    }
                    _ => return Err(Error::Forbidden),
                }
            }
            room
        }
    };
    if next.expired(now) {
        return Err(Error::Forbidden);
    }
    let response = next.state(side, packet);
    rooms.insert(grant.stamp.clone(), next);
    Ok(response)
}

fn perform(app: &Vessel, headers: &HeaderMap, command: Command) -> Result<Value> {
    app.members.intel_identity(headers)?;
    let _guard = app
        .members
        .intel_write_lock()
        .map_err(|_| Error::Unavailable)?;
    let relay = &app.runs.control;
    let verify = || access::authorized(app, headers, access::Scope::Control, &relay.policy);
    let access = verify()?;
    let mut rooms = relay.rooms.lock().map_err(|_| Error::Unavailable)?;
    let now = Instant::now();
    rooms.retain(|_, session| !session.expired(now));
    let Command::Control {
        route,
        grant,
        link,
        key,
        action,
    } = command
    else {
        if verify()? != access {
            return Err(Error::Forbidden);
        }
        return Ok(list(&access, &rooms));
    };
    let allowed = access
        .get(&route)
        .filter(|g| g.stamp == grant && route.source != "files")
        .ok_or(Error::Forbidden)?;
    let result = transact(
        &mut rooms,
        Call {
            grant: allowed,
            link,
            key,
            files: files_allowed(&access, &route),
            now,
        },
        action,
    )?;
    if verify().ok().as_ref() != Some(&access)
        || rooms.get(&grant).is_some_and(|r| r.expired(Instant::now()))
    {
        rooms.remove(&grant);
        return Err(Error::Forbidden);
    }
    Ok(result)
}

pub(in crate::vessel) async fn endpoint(
    State(app): State<Arc<Vessel>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    if !addr.ip().is_loopback() {
        return workspace::reply(Err(Error::Forbidden));
    }
    let (parts, body) = req.into_parts();
    if parts.uri.query().is_some() || !headers_ok(&parts.headers) {
        return workspace::reply(Err(Error::Forbidden));
    }
    let Ok(Ok(bytes)) =
        tokio::time::timeout(Duration::from_secs(4), to_bytes(body, LIMIT + 4096)).await
    else {
        return workspace::reply(Err(Error::Invalid));
    };
    let Ok(command) = serde_json::from_slice::<Command>(&bytes) else {
        return workspace::reply(Err(Error::Invalid));
    };
    let result = tokio::task::spawn_blocking(move || perform(&app, &parts.headers, command))
        .await
        .unwrap_or(Err(Error::Unavailable));
    workspace::reply(result.map(|data| json!({"schema":"crush.control/1","data":data})))
}

#[cfg(test)]
mod tests;
