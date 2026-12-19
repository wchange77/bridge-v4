use super::*;

const R: &str = "11111111111111111111111111111111";
const T: &str = "22222222222222222222222222222222";
const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

fn ticket() -> Value {
    json!({"run":R,"task":T,"role":"review","head":HEAD})
}
fn proof() -> Value {
    json!({"head":HEAD,"decision":"pass","session":digest("session"),"actor":digest("scope"),"digest":digest("output")})
}
fn get(id: &str) -> Value {
    json!({"op":"get","id":id})
}

impl Fixture {
    fn flow(&mut self, side: Side, action: Value, ticket: Value, proof: Value) -> Result<Value> {
        self.with_lead(side, action, ticket, proof, "lead")
    }
    fn with_lead(
        &mut self,
        side: Side,
        action: Value,
        ticket: Value,
        proof: Value,
        lead: &str,
    ) -> Result<Value> {
        let grant = Grant {
            side,
            stamp: self.grant.clone(),
            lead: digest(lead),
            stream: None,
        };
        let tx = self.db.transaction().unwrap();
        let mut pending = self.live.clone();
        let result = workflow::apply(
            &tx,
            &grant,
            serde_json::from_value(action).unwrap(),
            serde_json::from_value(ticket).map_err(|_| Error::Invalid)?,
            serde_json::from_value(proof).map_err(|_| Error::Invalid)?,
            self.when,
            |action| {
                queue::apply(
                    &tx,
                    &grant,
                    &mut pending,
                    action,
                    &Privacy::default(),
                    self.clock,
                    self.when,
                )
            },
        )?;
        tx.commit().unwrap();
        self.live = pending;
        Ok(result)
    }
    fn send(&mut self, op: Value) -> Result<Value> {
        self.flow(Side::Sender, op, Value::Null, Value::Null)
    }
    fn receive(&mut self, op: Value) -> Result<Value> {
        self.flow(Side::Worker, op, Value::Null, Value::Null)
    }
    fn assign(&mut self, id: &str, offer: &Value, ticket: Value) -> Result<Value> {
        self.flow(Side::Sender, submit(id, offer), ticket, Value::Null)
    }
    fn complete(&mut self, id: &str, proof: Value) -> Result<Value> {
        self.flow(Side::Worker, finish(id, "done"), Value::Null, proof)
    }
    fn ready(&mut self) -> Value {
        self.receive(json!({"op":"pulse","worker":worker(),"ready":true}))
            .unwrap()["offer"]
            .clone()
    }
    fn started(&mut self) -> Value {
        let offer = self.ready();
        self.assign(A, &offer, ticket()).unwrap();
        self.receive(work("claim", A)).unwrap();
        self.receive(work("start", A)).unwrap();
        offer
    }
}

#[test]
fn single_claim_and_redelivery_are_bound_to_full_assignment() {
    let mut f = Fixture::new();
    let offer = f.ready();
    assert_eq!(f.assign(A, &offer, ticket()).unwrap()["duplicate"], false);
    assert_eq!(f.assign(A, &offer, ticket()).unwrap()["duplicate"], true);
    for (key, value) in [
        ("run", C),
        ("task", C),
        ("role", "verify"),
        ("head", &"f".repeat(40)),
    ] {
        let mut changed = ticket();
        changed[key] = json!(value);
        assert!(f.assign(A, &offer, changed).is_err())
    }
    assert!(f.assign(B, &offer, ticket()).is_err());
    assert!(f.send(get(B)).is_err()); // secondary insert rolled back the entire submission
    let delivered = f.receive(work("claim", A)).unwrap();
    assert_eq!(delivered["ticket"], ticket());
    assert_eq!(delivered["text"], "synthetic prompt");
    assert!(f.receive(work("claim", A)).is_err());
    let public = f.send(get(A)).unwrap();
    assert_eq!(public["started"], false);
    assert!(public.get("text").is_none());
    assert!(!public.to_string().contains("synthetic"));
}

#[test]
fn run_identity_and_goal_survive_parallel_branches_and_reroutes() {
    let mut f = Fixture::new();
    let offer = f.ready();
    f.assign(A, &offer, ticket()).unwrap();
    let mut sibling = ticket();
    sibling["task"] = json!(C);
    sibling["role"] = json!("verify");
    let mut altered = submit(B, &offer);
    altered["text"] = json!("another goal");
    assert!(
        f.flow(Side::Sender, altered.clone(), sibling.clone(), Value::Null)
            .is_err()
    );
    assert!(
        f.with_lead(
            Side::Sender,
            submit(B, &offer),
            sibling.clone(),
            Value::Null,
            "another"
        )
        .is_err()
    );
    let mut drift = sibling.clone();
    drift["head"] = json!(digest("unrelated"));
    assert!(f.assign(B, &offer, drift).is_err());
    assert!(f.send(get(B)).is_err());
    f.send(json!({"op":"cancel","id":A})).unwrap();
    let mut retry = ticket();
    retry["previous"] = json!(A);
    assert!(f.flow(Side::Sender, altered, retry, Value::Null).is_err());
    assert_eq!(f.assign(B, &offer, sibling).unwrap()["duplicate"], false);
}

#[test]
fn verify_cannot_pass_using_only_a_native_report() {
    let mut f = Fixture::new();
    let mut spec = ticket();
    spec["role"] = json!("verify");
    let offer = f.ready();
    f.assign(A, &offer, spec).unwrap();
    f.receive(work("claim", A)).unwrap();
    f.receive(work("start", A)).unwrap();
    assert!(f.complete(A, proof()).is_err());
    let row = f.send(get(A)).unwrap();
    assert_eq!(row["receipt"]["status"], "running");
    assert_eq!(row["proof"], Value::Null);
    let mut blocked = proof();
    blocked["decision"] = json!("blocked");
    assert_eq!(f.complete(A, blocked).unwrap()["status"], "done");
}

fn test_receipt(e: Value) -> Value {
    let mut p = proof();
    p["digest"] = json!(digest(
        &json!([
            "crush-workflow-test-v1",
            e["run"],
            e["task"],
            e["attempt"],
            e["head"],
            p["actor"],
            p["session"],
            p["decision"],
            e["command"],
            e["suite"],
            e["started"],
            e["finished"],
            e["exitCode"],
            e["passed"],
            e["artifact"],
            e["report"]
        ])
        .to_string()
    ));
    p["execution"] = e;
    p
}

#[test]
fn verify_proof_is_bound_to_the_started_task_command_and_fresh_passing_tests() {
    let mut f = Fixture::new();
    let mut spec = ticket();
    spec["role"] = json!("verify");
    let offer = f.ready();
    f.assign(A, &offer, spec).unwrap();
    f.receive(work("claim", A)).unwrap();
    f.receive(work("start", A)).unwrap();
    let e = json!({"run":R,"task":T,"attempt":A,"head":HEAD,"command":"node:test-v1",
        "started":f.when,"finished":f.when+10,"exitCode":0,"passed":1,
        "artifact":digest("artifact"),"suite":digest("suite"),"report":digest("report")});
    let ok = test_receipt(e.clone());
    assert!(f.complete(A, proof()).is_err());
    for (field, value) in [
        ("run", json!(T)),
        ("task", json!(R)),
        ("attempt", json!(B)),
        ("head", json!(digest("other"))),
        ("command", json!("shell")),
        ("started", json!(f.when - 60_001)),
        ("finished", json!(f.when - 1)),
        ("finished", json!(f.when + 30_001)),
        ("exitCode", json!(1)),
        ("passed", json!(0)),
        ("suite", json!("0".repeat(64))),
        ("artifact", json!("")),
        ("report", Value::Null),
        ("logs", json!("never forward output")),
    ] {
        let mut changed = e.clone();
        changed[field] = value;
        assert!(f.complete(A, test_receipt(changed)).is_err(), "{field}");
        assert_eq!(f.send(get(A)).unwrap()["receipt"]["status"], "running");
    }
    let mut tampered = ok.clone();
    tampered["execution"]["passed"] = json!(2);
    assert!(f.complete(A, tampered).is_err());
    f.when += 600_011;
    assert!(f.complete(A, ok).is_err());
    let mut late = e;
    late["started"] = json!(f.when - 10);
    late["finished"] = json!(f.when);
    let valid = test_receipt(late);
    f.complete(A, valid.clone()).unwrap();
    f.when += 600_020;
    assert_eq!(f.send(get(A)).unwrap()["proof"], valid);
    assert_eq!(f.complete(A, valid).unwrap()["status"], "done");
}

#[test]
fn analysis_cannot_claim_a_test_certificate() {
    let mut f = Fixture::new();
    f.started();
    let e = json!({"run":R,"task":T,"attempt":A,"head":HEAD,"command":"node:test-v1",
        "started":f.when,"finished":f.when+10,"exitCode":0,"passed":1,
        "artifact":digest("artifact"),"suite":digest("suite"),"report":digest("report")});
    assert!(f.complete(A, test_receipt(e)).is_err());
    f.complete(A, proof()).unwrap();
}

#[test]
fn verified_completion_is_immutable_and_rejects_false_proofs() {
    let mut f = Fixture::new();
    f.started();
    assert!(f.receive(finish(A, "done")).is_err());
    for (key, value) in [
        ("head", "a".repeat(40)),
        ("decision", "approve".into()),
        ("digest", "not-a-digest".into()),
        ("actor", digest("other")),
        ("session", "0".repeat(64)),
    ] {
        let mut forged = proof();
        forged[key] = json!(value);
        assert!(f.complete(A, forged).is_err());
        let row = f.send(get(A)).unwrap();
        assert_eq!(row["receipt"]["status"], "running");
        assert_eq!(row["started"], true);
        assert_eq!(row["proof"], Value::Null);
    }
    assert!(
        f.flow(Side::Sender, finish(A, "done"), Value::Null, proof())
            .is_err()
    );
    assert_eq!(f.complete(A, proof()).unwrap()["status"], "done");
    assert_eq!(f.complete(A, proof()).unwrap()["status"], "done");
    let mut changed = proof();
    changed["decision"] = json!("blocked");
    assert!(f.complete(A, changed).is_err());
    assert_eq!(f.send(get(A)).unwrap()["proof"], proof());
    f.grant = digest("replaced");
    assert!(f.send(get(A)).is_err());
}

#[test]
fn reassign_only_the_last_proven_unstarted_dispatch_of_the_same_lead() {
    let mut f = Fixture::new();
    let offer = f.ready();
    f.assign(A, &offer, ticket()).unwrap();
    f.receive(work("claim", A)).unwrap();
    let mut next = ticket();
    next["previous"] = json!(A);
    assert!(f.assign(B, &offer, next.clone()).is_err());
    assert_eq!(
        f.send(json!({"op":"cancel","id":A})).unwrap()["status"],
        "cancelled"
    );
    assert!(f.receive(work("start", A)).is_err());
    assert!(f.assign(B, &offer, ticket()).is_err());
    assert!(
        f.with_lead(
            Side::Sender,
            submit(B, &offer),
            next.clone(),
            Value::Null,
            "changed"
        )
        .is_err()
    );
    let mut other = next.clone();
    other["role"] = json!("verify");
    assert!(f.assign(B, &offer, other).is_err());
    f.grant = digest("destination B");
    f.live = None;
    let different = f.ready();
    assert_eq!(
        f.assign(B, &different, next.clone()).unwrap()["duplicate"],
        false
    );
    assert!(f.assign(C, &different, next).is_err());
    f.receive(work("claim", B)).unwrap();
    f.receive(work("start", B)).unwrap();
    let mut report = proof();
    report["decision"] = json!("changes");
    f.complete(B, report.clone()).unwrap();
    assert_eq!(f.send(get(B)).unwrap()["proof"], report);
}

#[test]
fn no_retry_on_post_start_cancellation_rejection_or_ambiguity() {
    for status in ["cancelled", "unknown", "rejected", "done"] {
        let mut f = Fixture::new();
        let offer = f.started();
        if status == "done" {
            f.complete(A, proof()).unwrap();
        } else {
            f.receive(finish(A, status)).unwrap();
        }
        let mut again = ticket();
        again["previous"] = json!(A);
        assert!(f.assign(B, &offer, again).is_err());
        assert_eq!(f.send(get(A)).unwrap()["started"], true)
    }
}

#[test]
fn finishing_before_authorized_start_and_reusing_another_session_are_blocked() {
    let mut f = Fixture::new();
    let offer = f.ready();
    f.assign(A, &offer, ticket()).unwrap();
    f.receive(work("claim", A)).unwrap();
    assert!(f.complete(A, proof()).is_err());
    f.receive(work("start", A)).unwrap();
    f.complete(A, proof()).unwrap();
    let mut other = ticket();
    other["task"] = json!(C);
    f.assign(B, &offer, other).unwrap();
    f.receive(work("claim", B)).unwrap();
    f.receive(work("start", B)).unwrap();
    assert!(f.complete(B, proof()).is_err());
    let mut second = proof();
    second["session"] = json!(digest("independent"));
    assert!(f.complete(B, second).is_ok());
}

#[test]
fn workflow_never_accepts_a_letter_partial_commit_or_unbound_request() {
    let mut f = Fixture::new();
    let offer = f.ready();
    let n = Value::Null;
    for invalid in [
        json!({"op":"recent"}),
        submit(A, &offer),
        json!({"op":"stream","stream":B}),
    ] {
        assert!(f.send(invalid).is_err());
    }
    let mut other = worker();
    other["stream"] = json!(C);
    assert!(
        f.receive(json!({"op":"pulse","worker":other,"ready":true}))
            .is_err()
    );
    for bad in [
        "01234567",
        "HEAD",
        "0000000000000000000000000000000000000000",
    ] {
        let mut invalid = ticket();
        invalid["head"] = json!(bad);
        assert!(f.assign(A, &offer, invalid).is_err());
    }
    let mut invalid = ticket();
    invalid["path"] = json!("other");
    assert!(f.assign(A, &offer, invalid).is_err());
    assert!(
        f.flow(Side::Sender, submit(A, &offer), ticket(), proof())
            .is_err()
    );
    assert!(
        f.flow(Side::Worker, submit(A, &offer), ticket(), n)
            .is_err()
    );
    assert!(f.send(get(A)).is_err());
}
