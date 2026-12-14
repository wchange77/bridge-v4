//! Narrow data contract for the Cindy Vessel plugin. No filesystem paths or account secrets.
use super::{Vessel, join::project_entries};
use crate::members::registry::{level, valid_id};
use axum::{
    extract::{Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};
use vessel_intel::{Error, Identity, Privacy};

type Visits = BTreeMap<(String, String), Instant>;
static SEEN: LazyLock<Mutex<Visits>> = LazyLock::new(|| Mutex::new(BTreeMap::new()));
const ALIVE: Duration = Duration::from_secs(95);

fn project_rows(data: &Value, member: &str, privacy: &Privacy) -> Vec<Value> {
    project_entries(data, member, privacy)
        .into_iter()
        .filter_map(|(id, repo)| {
            let access = level(data, member, &id)?;
            Some(json!({"project_id":id,"repo":repo,"access":access.name()}))
        })
        .collect()
}

fn visible_devices(
    seen: &mut Visits,
    member: &str,
    device: &str,
    now: Instant,
    post: bool,
) -> Vec<Value> {
    seen.retain(|_, t| now.saturating_duration_since(*t) < ALIVE);
    if post && seen.len() < 4096 {
        seen.insert((member.to_owned(), device.to_owned()), now);
    }
    seen.iter().filter(|((m,_),_)| m == member).map(|((_,d),t)| {
        json!({"name":d, "current":d == device, "age":now.saturating_duration_since(*t).as_secs()})
    }).collect()
}

fn snapshot(app: &Vessel, req: &Request, post: bool) -> vessel_intel::Result<Value> {
    let headers = req.headers();
    if req.uri().query().is_some()
        || headers.get("X-Bridge").and_then(|v| v.to_str().ok()) != Some("1")
    {
        return Err(Error::Invalid);
    }
    let (who, data) = app.members.intel_snapshot(headers)?;
    let Identity::Link(member) = who else {
        return Err(Error::Forbidden);
    };
    if super::intel_bridge::service_actor(&member) {
        return Err(Error::Forbidden);
    }
    let device = app.members.intel_link_device(headers, &member)?;
    if !valid_id(&device) || app.privacy.check(&device, &[]).is_err() {
        return Err(Error::Forbidden);
    }
    let projects = if post {
        vec![]
    } else {
        project_rows(&data, &member, &app.privacy)
    };
    let (again, current) = app.members.intel_snapshot(headers)?;
    if again.member() != Some(member.as_str())
        || (!Arc::ptr_eq(&data, &current) && data != current)
        || app.members.intel_link_device(headers, &member)? != device
    {
        return Err(Error::Forbidden);
    }
    let mut seen = SEEN.lock().map_err(|_| Error::Unavailable)?;
    let devices = visible_devices(&mut seen, &member, &device, Instant::now(), post);
    Ok(
        json!({"schema":"bridge.workspace/1","version":env!("CARGO_PKG_VERSION"),
        "projects":projects, "devices":devices, "current":device, "ttl":ALIVE.as_secs()}),
    )
}

pub(super) fn reply(result: vessel_intel::Result<Value>) -> Response {
    let (code, body) = match result {
        Ok(data) => (StatusCode::OK, data),
        Err(Error::Invalid) => (StatusCode::BAD_REQUEST, json!({"ok":false})),
        Err(Error::Auth) => (StatusCode::UNAUTHORIZED, json!({"ok":false})),
        Err(Error::Forbidden) => (StatusCode::FORBIDDEN, json!({"ok":false})),
        Err(_) => (StatusCode::SERVICE_UNAVAILABLE, json!({"ok":false})),
    };
    (
        code,
        [
            (header::CONTENT_TYPE, "application/json; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        body.to_string(),
    )
        .into_response()
}
pub(super) async fn read(State(app): State<Arc<Vessel>>, req: Request) -> Response {
    reply(snapshot(&app, &req, false))
}
pub(super) async fn presence(State(app): State<Arc<Vessel>>, req: Request) -> Response {
    reply(snapshot(&app, &req, true))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn device_presence_is_member_scoped_and_expires() {
        let mut visits = Visits::new();
        let t = Instant::now();
        assert!(visible_devices(&mut visits, "alice", "a", t, false).is_empty());
        assert_eq!(visible_devices(&mut visits, "alice", "a", t, true).len(), 1);
        assert_eq!(visible_devices(&mut visits, "alice", "b", t, true).len(), 2);
        assert_eq!(visible_devices(&mut visits, "bob", "c", t, true).len(), 1);
        assert!(visible_devices(&mut visits, "alice", "a", t + ALIVE, false).is_empty());
    }
    #[test]
    fn visible_rows_exclude_private_and_ungranted_repos() {
        let data = json!({"members":{"alice":{"role":"member","status":"active"}},
            "projects":{"alpha":{"repo":"visible"},"beta":{"repo":"other"},"hidden":{"private":true}},
            "grants":{"alice":{"alpha":"handback","hidden":"merge"}}});
        let rows = project_rows(&data, "alice", &Privacy::default());
        assert_eq!(
            rows,
            vec![json!({"project_id":"alpha","repo":"visible","access":"handback"})]
        );
        assert!(project_rows(&data, "other", &Privacy::default()).is_empty());
    }
}
