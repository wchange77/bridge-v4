use super::*;

const STREAM: &str = "c16f036cbeec4bea989ef83de9282732";
fn device() -> Value {
    let mut value = worker();
    value["stream"] = json!(STREAM);
    value
}
fn pulse() -> Value {
    json!({"op":"pulse","worker":device(),"ready":true})
}
fn observe() -> Value {
    json!({"op":"stream","stream":STREAM})
}
fn sync(after: i64) -> Value {
    json!({"op":"sync","stream":STREAM,"after":after})
}
fn create() -> Fixture {
    let mut f = Fixture::new();
    f.stream = Some(STREAM.into());
    f.run(Side::Worker, pulse()).unwrap();
    f
}
fn post(f: &mut Fixture, id: &str) -> Value {
    let data = f.run(Side::Sender, observe()).unwrap();
    json!({"op":"post","stream":STREAM,"epoch":data["epoch"],"id":id,"offer":data["offer"],
        "previous":data["previous"],"text":"public question","copy":"X".repeat(64)})
}
fn advance(f: &mut Fixture, id: &str, op: &str) -> Value {
    let mut request = json!({"op":op,"worker":device(),"id":id});
    if op == "start" {
        request["text"] = json!("public question");
    }
    f.run(Side::Worker, request).unwrap()
}

#[test]
fn policy_and_active_receiver_must_both_select_this_stream() {
    let mut f = Fixture::new();
    assert!(f.run(Side::Worker, pulse()).is_err());
    assert!(f.run(Side::Sender, observe()).is_err());
    assert!(f.run(Side::Sender, sync(0)).is_err());
    f.stream = Some(STREAM.into());
    f.pulse();
    let pending = f.run(Side::Sender, observe()).unwrap();
    assert!(pending["offer"].is_null());
    let mut msg = post(&mut f, A);
    msg["offer"] = f.pulse()["offer"].clone();
    assert!(f.run(Side::Sender, msg).is_err());
    f.live = None;
    f.run(Side::Worker, pulse()).unwrap();
    for action in [sync(0), observe(), post(&mut f, A)] {
        assert!(f.run(Side::Worker, action.clone()).is_err());
        let mut other = action;
        other["stream"] = json!(B);
        assert!(f.run(Side::Sender, other).is_err());
    }
}

#[test]
fn changes_are_scoped_incremental_and_immutable_after_completion() {
    let mut f = create();
    let a = post(&mut f, A);
    assert_eq!(f.run(Side::Sender, a.clone()).unwrap()["duplicate"], false);
    assert_eq!(f.run(Side::Sender, a.clone()).unwrap()["duplicate"], true);
    let first = f.run(Side::Sender, sync(0)).unwrap();
    assert_eq!(first["items"].as_array().unwrap().len(), 1);
    assert!(!first.to_string().contains("public question"));
    let cursor = first["items"][0]["cursor"].as_i64().unwrap();
    assert!(
        f.run(Side::Sender, sync(cursor)).unwrap()["items"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let stored: String =
        f.db.query_row("SELECT prompt FROM crush_runs_v1 WHERE id=?1", [A], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(stored.is_empty());
    let claimed = advance(&mut f, A, "claim");
    assert!(claimed.get("text").is_none());
    assert!(!claimed.to_string().contains("public question"));
    assert!(
        f.run(Side::Worker, json!({"op":"start","worker":device(),"id":A}))
            .is_err()
    );
    assert!(
        f.run(
            Side::Worker,
            json!({"op":"start","worker":device(),"id":A,"text":"replaced"})
        )
        .is_err()
    );
    assert_eq!(claimed["message"]["epoch"], a["epoch"]);
    assert_eq!(claimed["message"]["copy"], a["copy"]);
    assert!(
        f.run(Side::Worker, json!({"op":"claim","id":A,"worker":device()}))
            .is_err()
    );
    advance(&mut f, A, "start");
    let answer =
        json!({"op":"finish","worker":device(),"id":A,"status":"done","answer":"Y".repeat(72)});
    f.run(Side::Worker, answer.clone()).unwrap();
    f.run(Side::Worker, answer.clone()).unwrap();
    let mut changed = answer.clone();
    changed["answer"] = json!("Z".repeat(72));
    assert!(f.run(Side::Worker, changed).is_err());
    let last = f.run(Side::Sender, sync(cursor)).unwrap();
    let item = &last["items"][0];
    assert_eq!(item["answer"], answer["answer"]);
    assert_eq!(item["receipt"]["status"], "done");
    assert!(item["cursor"].as_i64().unwrap() > cursor);
    assert!(item.get("text").is_none());
    assert_eq!(f.run(Side::Sender, observe()).unwrap()["previous"], A);
    let get = json!({"op":"letter","stream":STREAM,"id":A});
    assert_eq!(f.run(Side::Sender, get.clone()).unwrap()["item"], *item);
    assert!(f.run(Side::Worker, get.clone()).is_err());
    f.grant = digest("reissued");
    f.live = None;
    f.run(Side::Worker, pulse()).unwrap();
    assert!(f.run(Side::Sender, get).is_err());
    assert!(f.run(Side::Sender, a).is_err());
    assert!(
        f.run(Side::Sender, sync(0)).unwrap()["items"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn concurrent_or_stale_predecessors_do_not_fork_and_uncertainty_blocks_continuation() {
    let mut f = create();
    let a = post(&mut f, A);
    let b = post(&mut f, B);
    f.run(Side::Sender, a.clone()).unwrap();
    assert!(f.run(Side::Sender, b.clone()).is_err());
    assert!(f.run(Side::Sender, json!({"op":"get","id":B})).is_err());
    advance(&mut f, A, "claim");
    advance(&mut f, A, "start");
    f.run(
        Side::Worker,
        json!({"op":"finish","worker":device(),"id":A,"status":"done"}),
    )
    .unwrap();
    assert!(f.run(Side::Sender, b).is_err());
    let current = post(&mut f, B);
    f.run(Side::Sender, current).unwrap();
    assert_eq!(advance(&mut f, B, "claim")["message"]["previous"], A);
    advance(&mut f, B, "start");
    f.run(
        Side::Worker,
        json!({"op":"finish","worker":device(),"id":B,"status":"unknown"}),
    )
    .unwrap();
    let blocked = post(&mut f, C);
    assert!(f.run(Side::Sender, blocked).is_err());
    assert_eq!(
        f.run(Side::Sender, observe()).unwrap()["hold"]["status"],
        "unknown"
    );
}

#[test]
fn bounded_pages_keep_cancellations_expiry_and_late_receipts_discoverable() {
    let mut f = create();
    for index in 1..=14 {
        let id = format!("{index:032x}");
        let turn = post(&mut f, &id);
        f.run(Side::Sender, turn).unwrap();
        if index < 14 {
            f.run(Side::Sender, json!({"op":"cancel","id":id})).unwrap();
        }
    }
    let first = f.run(Side::Sender, sync(0)).unwrap();
    assert_eq!(first["more"], true);
    assert_eq!(first["items"].as_array().unwrap().len(), 12);
    let second = f
        .run(
            Side::Sender,
            sync(first["items"][11]["cursor"].as_i64().unwrap()),
        )
        .unwrap();
    assert_eq!(second["more"], false);
    assert_eq!(second["items"].as_array().unwrap().len(), 2);
    assert_eq!(second["items"][0]["receipt"]["status"], "cancelled");
    f.when += 600_000;
    let last = f
        .run(
            Side::Sender,
            sync(second["items"][1]["cursor"].as_i64().unwrap()),
        )
        .unwrap();
    assert_eq!(last["items"][0]["receipt"]["status"], "expired");
    for bad in [-1, i64::MAX] {
        assert!(f.run(Side::Sender, sync(bad)).is_err());
    }
}

#[test]
fn malformed_envelopes_cannot_modify_the_ordinary_queue_or_bypass_privacy() {
    let mut f = create();
    let mut request = post(&mut f, A);
    for (key, value) in [
        ("copy", "not a sealed message".into()),
        ("copy", "A".repeat(12289)),
        ("text", "a\0b".into()),
        ("epoch", "a".repeat(64)),
        ("previous", "native-id".into()),
    ] {
        let mut changed = request.clone();
        changed[key] = json!(value);
        assert!(f.run(Side::Sender, changed).is_err());
    }
    request["copy"] = json!("A".repeat(128));
    let offer = request["offer"].clone();
    f.run(Side::Sender, submit(A, &offer)).unwrap();
    assert!(f.run(Side::Sender, request).is_err());
    assert!(advance(&mut f, A, "claim").get("message").is_none());
    assert!(
        f.run(
            Side::Worker,
            json!({"op":"start","worker":device(),"id":A,"text":"public question"})
        )
        .is_err()
    );
    f.run(Side::Worker, json!({"op":"start","worker":device(),"id":A}))
        .unwrap();
    let reply =
        json!({"op":"finish","worker":device(),"id":A,"status":"done","answer":"A".repeat(64)});
    assert!(f.run(Side::Worker, reply).is_err());
    f.run(
        Side::Worker,
        json!({"op":"finish","worker":device(),"id":A,"status":"done"}),
    )
    .unwrap();
    assert!(
        f.run(Side::Sender, sync(0)).unwrap()["items"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}
