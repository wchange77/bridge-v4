use super::*;
mod engineering;
use rusqlite::Connection;
use serde_json::json;

const A: &str = "00000000000000000000000000000001";
const B: &str = "00000000000000000000000000000002";
const C: &str = "00000000000000000000000000000003";

struct Fixture {
    live: Option<Online>,
    db: Connection,
    clock: Instant,
    when: i64,
    grant: String,
    stream: Option<String>,
}

impl Fixture {
    fn new() -> Self {
        Self {
            live: None,
            db: Connection::open_in_memory().unwrap(),
            clock: Instant::now(),
            when: 2_000_000,
            grant: digest("first"),
            stream: None,
        }
    }

    fn run(&mut self, side: Side, action: Value) -> Result<Value> {
        let action: Action = serde_json::from_value(action).unwrap();
        let grant = Grant {
            side,
            stamp: self.grant.clone(),
            lead: digest("lead"),
            stream: self.stream.clone(),
        };
        let tx = self.db.transaction().unwrap();
        let mut pending = self.live.clone();
        let result = queue::apply(
            &tx,
            &grant,
            &mut pending,
            action,
            &Privacy::default(),
            self.clock,
            self.when,
        )?;
        tx.commit().unwrap();
        self.live = pending;
        Ok(result)
    }

    fn pulse(&mut self) -> Value {
        self.run(
            Side::Worker,
            json!({"op":"pulse","ready":true,"worker":worker()}),
        )
        .unwrap()
    }

    fn submit(&mut self, key: &str) -> Value {
        let offer = self.pulse()["offer"].clone();
        self.run(Side::Sender, submit(key, &offer)).unwrap()
    }
}

use vessel_intel::Privacy;

fn worker() -> Value {
    json!({"instance":A,"scope":digest("scope")})
}
fn submit(id: &str, offer: &Value) -> Value {
    json!({"op":"submit","id":id,"text":"synthetic prompt","offer":offer})
}

fn work(op: &str, id: &str) -> Value {
    json!({"op":op,"id":id,"worker":worker()})
}

fn finish(id: &str, status: &str) -> Value {
    json!({"op":"finish","id":id,"worker":worker(),"status":status})
}

#[test]
fn duplicate_has_no_prompt_and_a_changed_digest_is_never_accepted() {
    let mut f = Fixture::new();
    let offer = f.pulse()["offer"].clone();
    let action = submit(A, &offer);
    assert!(f.run(Side::Worker, action.clone()).is_err());
    let first = f.run(Side::Sender, action.clone()).unwrap();
    assert_eq!(first["duplicate"], false);
    assert_eq!(first["receipt"]["status"], "queued");
    assert!(f.run(Side::Sender, work("claim", A)).is_err());
    let job = f.run(Side::Worker, work("claim", A)).unwrap();
    assert_eq!(job["text"], "synthetic prompt");
    let erased: bool =
        f.db.query_row("SELECT prompt IS NULL FROM crush_runs_v1", [], |r| r.get(0))
            .unwrap();
    assert!(erased);
    assert!(f.run(Side::Worker, work("claim", A)).is_err());
    assert_eq!(f.pulse()["next"]["status"], "preparing");
    assert!(f.run(Side::Worker, finish(A, "done")).is_err());
    assert_eq!(
        f.run(Side::Worker, work("start", A)).unwrap()["status"],
        "running"
    );
    assert!(f.run(Side::Worker, work("start", A)).is_err());
    assert!(f.run(Side::Sender, json!({"op":"cancel","id":A})).is_err());
    assert!(f.run(Side::Sender, finish(A, "done")).is_err());
    f.run(Side::Worker, finish(A, "done")).unwrap();
    f.run(Side::Worker, finish(A, "done")).unwrap();
    f.live = None;
    let duplicate = f.run(Side::Sender, action.clone()).unwrap();
    assert_eq!(duplicate["duplicate"], true);
    assert_eq!(duplicate["receipt"]["status"], "done");
    assert!(!duplicate.to_string().contains("prompt"));
    let mut altered = action.clone();
    altered["text"] = json!("other");
    assert!(f.run(Side::Sender, altered).is_err());
    assert!(f.run(Side::Sender, submit(B, &offer)).is_err());
    f.grant = digest("replaced");
    assert!(f.run(Side::Sender, action).is_err());
    assert!(f.run(Side::Sender, json!({"op":"get","id":A})).is_err());
    assert_eq!(
        f.run(Side::Sender, json!({"op":"recent"})).unwrap()["runs"],
        json!([])
    );
}

#[test]
fn lost_claim_or_crash_queries_first_and_does_not_redeliver() {
    let mut f = Fixture::new();
    f.submit(A);
    f.submit(B);
    f.run(Side::Worker, work("claim", A)).unwrap();
    assert!(f.run(Side::Worker, work("claim", B)).is_err());
    f.live = None;
    assert!(f.run(Side::Worker, work("start", A)).is_err());
    let mut new_worker = worker();
    new_worker["instance"] = json!(B);
    let next = f
        .run(
            Side::Worker,
            json!({"op":"pulse","ready":true,"worker":new_worker}),
        )
        .unwrap();
    assert_eq!(next["next"]["status"], "preparing");
    assert!(next["next"].get("text").is_none());
    assert!(
        f.run(
            Side::Worker,
            json!({"op":"start","id":A,"worker":new_worker})
        )
        .is_err()
    );
    assert!(f.run(Side::Worker, work("start", A)).is_err());
    assert!(
        f.run(
            Side::Worker,
            json!({"op":"pulse","ready":true,"worker":worker()})
        )
        .is_err()
    );
    f.run(
        Side::Worker,
        json!({"op":"finish","id":A,"worker":new_worker,"status":"unknown"}),
    )
    .unwrap();
    assert!(
        f.run(
            Side::Worker,
            json!({"op":"finish","id":A,"worker":new_worker,"status":"done"})
        )
        .is_err()
    );
    f.live = None;
    assert_eq!(f.pulse()["next"]["id"], B);
    assert_eq!(f.submit(A)["receipt"]["status"], "unknown");
}

#[test]
fn revoked_scope_cannot_start_or_read_and_changed_workspace_cannot_claim() {
    let mut f = Fixture::new();
    f.submit(A);
    f.submit(B);
    f.run(Side::Worker, work("claim", A)).unwrap();
    let original = f.grant.clone();
    f.grant = digest("renewed");
    assert!(f.pulse()["next"].is_null());
    assert!(f.run(Side::Worker, work("start", A)).is_err());
    assert!(f.run(Side::Worker, work("claim", B)).is_err());
    assert!(f.run(Side::Worker, json!({"op":"get","id":A})).is_err());
    f.grant = original;
    f.live = None;
    let changed = json!({"instance":C,"scope":digest("new-workspace")});
    assert!(
        f.run(
            Side::Worker,
            json!({"op":"pulse","ready":true,"worker":changed})
        )
        .unwrap()["next"]
            .is_null()
    );
    assert!(
        f.run(Side::Worker, json!({"op":"claim","id":B,"worker":changed}))
            .is_err()
    );
    assert!(
        f.run(
            Side::Worker,
            json!({"op":"finish","status":"unknown","id":A,"worker":changed})
        )
        .is_err()
    );
}

#[test]
fn cancel_stop_and_expiry_only_affect_pre_dispatch_work() {
    let mut f = Fixture::new();
    f.submit(A);
    f.submit(B);
    f.submit(C);
    f.run(Side::Worker, work("claim", A)).unwrap();
    f.run(Side::Sender, json!({"op":"cancel","id":A})).unwrap();
    assert!(f.run(Side::Worker, work("start", A)).is_err());
    f.run(Side::Worker, work("claim", B)).unwrap();
    f.run(Side::Worker, work("start", B)).unwrap();
    assert_eq!(
        f.run(Side::Worker, json!({"op":"stop","worker":worker()}))
            .unwrap()["cancelled"],
        1
    );
    assert!(f.live.is_none());
    f.when += 600_001;
    assert_eq!(f.pulse()["next"]["status"], "running");
    f.run(Side::Worker, finish(B, "done")).unwrap();
    for id in [A, C] {
        assert_eq!(
            f.run(Side::Sender, json!({"op":"get","id":id})).unwrap()["status"],
            "cancelled"
        );
    }
    let key = "abcdefabcdefabcdefabcdefabcdefab";
    f.submit(key);
    f.when += 600_000;
    assert!(f.pulse()["next"].is_null());
    assert_eq!(f.submit(key)["receipt"]["status"], "expired");
}

#[test]
fn presence_expires_at_the_boundary_and_never_returns_worker_details() {
    let mut f = Fixture::new();
    f.pulse();
    let mut live = Presence::from([(f.grant.clone(), f.live.take().unwrap())]);
    let grant = Grant {
        stamp: f.grant,
        lead: digest("lead"),
        stream: None,
        side: Side::Sender,
    };
    let route = Route {
        project: "pr".into(),
        repo: "repo".into(),
        from: "one".into(),
        to: "two".into(),
        source: "codex".into(),
    };
    let access = Access::from([(route, grant)]);
    prune(&mut live, f.clock + TTL - Duration::from_millis(1));
    let rows = list(&access, &live);
    assert_eq!(rows["routes"][0]["online"], true);
    assert!(!rows.to_string().contains(A));
    assert!(!rows.to_string().contains(&digest("scope")));
    prune(&mut live, f.clock + TTL);
    assert_eq!(list(&access, &live)["routes"][0]["online"], false);
}

#[test]
fn invalid_input_and_limits_fail_closed() {
    let mut f = Fixture::new();
    let offer = f.pulse()["offer"].clone();
    for text in [" ", "a\0b", "\u{202e}task", &"x".repeat(8193)] {
        let mut action = submit(A, &offer);
        action["text"] = json!(text);
        assert!(f.run(Side::Sender, action).is_err());
    }
    assert!(f.run(Side::Sender, submit("short", &offer)).is_err());
    for n in 0..32 {
        f.run(Side::Sender, submit(&format!("{n:032x}"), &offer))
            .unwrap();
    }
    assert!(
        f.run(Side::Sender, submit(&format!("{:032x}", 33), &offer))
            .is_err()
    );
    for extra in [
        "write", "cwd", "member", "url", "session", "private", "args", "token",
    ] {
        let mut request = submit(A, &offer);
        request[extra] = json!(true);
        assert!(serde_json::from_value::<Action>(request).is_err());
    }
    assert!(serde_json::from_str::<Command>(r#"{"op":"list","member":"other"}"#).is_err());
    assert!(serde_json::from_str::<Action>(r#"{"op":"get","id":"x","id":"y"}"#).is_err());
    let mut headers = HeaderMap::new();
    headers.insert("x-bridge", "1".parse().unwrap());
    headers.insert("content-type", "application/json".parse().unwrap());
    headers.insert("authorization", "Bearer fixture".parse().unwrap());
    assert!(headers_ok(&headers));
    for key in [
        "origin",
        "cookie",
        "authorization",
        "x-bridge",
        "content-type",
        "sec-fetch-site",
        "content-encoding",
    ] {
        let mut extra = headers.clone();
        extra.append(key, "1".parse().unwrap());
        assert!(!headers_ok(&extra));
    }
}

#[test]
fn recovery_only_worker_cannot_accept_fresh_work_or_revive_a_stale_offer() {
    let mut f = Fixture::new();
    let offer = f.pulse()["offer"].clone();
    f.submit(A);
    f.submit(B);
    let pulse = json!({"op":"pulse","worker":worker(),"ready":false,"previous":offer});
    assert!(f.run(Side::Worker, pulse.clone()).unwrap()["next"].is_null());
    assert!(f.run(Side::Sender, submit(C, &offer)).is_err());
    assert!(f.run(Side::Worker, work("claim", A)).is_err());
    f.pulse();
    f.run(Side::Worker, work("claim", A)).unwrap();
    assert_eq!(f.run(Side::Worker, pulse.clone()).unwrap()["next"]["id"], A);
    assert!(f.run(Side::Worker, work("start", A)).is_err());
    f.run(Side::Worker, finish(A, "unknown")).unwrap();
    assert!(f.run(Side::Worker, pulse.clone()).unwrap()["next"].is_null());
    f.grant = digest("replaced");
    f.live = None;
    assert!(f.run(Side::Worker, pulse).is_err());
    assert!(f.live.is_none());
    assert_ne!(f.pulse()["offer"], offer);
    assert!(f.run(Side::Sender, submit(C, &offer)).is_err());
}

#[test]
fn severed_connection_and_wall_clock_rewind_never_restore_a_claim() {
    let mut f = Fixture::new();
    f.submit(A);
    f.submit(B);
    f.run(Side::Worker, work("claim", A)).unwrap();
    f.live = None;
    f.when -= 1;
    assert!(f.pulse()["next"].is_null());
    for id in [A, B] {
        assert_eq!(
            f.run(Side::Worker, json!({"op":"get","id":id})).unwrap()["status"],
            "expired"
        );
        assert!(f.run(Side::Worker, work("claim", id)).is_err());
    }
    assert_eq!(
        f.db.query_row("SELECT count(prompt) FROM crush_runs_v1", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

mod messages;
