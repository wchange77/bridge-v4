use std::sync::Arc;

use axum::{Router, body::Body, http::Request};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;
use vessel_intel::{
    AccessConfig, App, Database, Error, Outbound, Proof, ProofScope, ProofVerifier, digest, router,
};

const ALICE: &str = concat!("bvl_", "fixture_only_alice_0123456789abcd");
const BOB: &str = concat!("bm_", "fixture_only_bob_0123456789abcdef");
const BOB_LINK: &str = concat!("bvl_", "fixture_link_bob_0123456789abcdef");
const CAROL: &str = concat!("bm_", "fixture_only_carol_0123456789abcd");
const DAVE: &str = concat!("bm_", "fixture_only_dave_0123456789abcde");

struct TrustedExample;
impl ProofVerifier for TrustedExample {
    fn verify(&self, scope: &ProofScope<'_>, proof: &Proof) -> vessel_intel::Result<()> {
        if scope.project_id == "alpha"
            && scope.to_member == "bob"
            && proof.head_sha == "b".repeat(40)
        {
            Ok(())
        } else {
            Err(Error::Forbidden)
        }
    }
}

fn fixture() -> Router {
    let acl: AccessConfig = serde_json::from_value(json!({
        "projects":{"alpha":{"public_engineering":true,"repos":["example/beacon"]},"beta":{"public_engineering":true}},
        "grants":{"alice":{"alpha":"write"},"bob":{"alpha":"write"},"carol":{"beta":"write"},"dave":{"alpha":"read"}},
        "tokens":[{"kind":"link","sha256":digest(ALICE),"member":"alice"},
                  {"kind":"member","sha256":digest(BOB),"member":"bob"},
                  {"kind":"link","sha256":digest(BOB_LINK),"member":"bob"},
                  {"kind":"member","sha256":digest(CAROL),"member":"carol"},
                  {"kind":"member","sha256":digest(DAVE),"member":"dave"}],
        "private_fingerprints":[digest("restricted-fixture")]
    })).unwrap();
    let app = App::new(Database::memory().unwrap(), acl, Outbound::default())
        .unwrap()
        .with_proof_verifier(Arc::new(TrustedExample))
        .unwrap();
    router(app)
}

async fn http(app: &Router, token: &str, path: &str, payload: Option<Value>) -> (u16, Value) {
    let method = if payload.is_some() { "POST" } else { "GET" };
    let req = Request::builder()
        .uri(path)
        .method(method)
        .header("Authorization", format!("Bearer {token}"))
        .header("X-Bridge", "1")
        .header("Content-Type", "application/json")
        .body(payload.map_or_else(Body::empty, |value| Body::from(value.to_string())))
        .unwrap();
    let reply = app.clone().oneshot(req).await.unwrap();
    let status = reply.status().as_u16();
    let body = reply.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

#[tokio::test]
async fn reply_stays_with_the_member_who_opened_the_discussion() {
    let app = fixture();
    let thread = "/v1/projects/alpha/threads";
    let create = json!({"title":"核对草稿","request_id":"draft-discussion"});
    assert_eq!(http(&app, BOB, thread, Some(create)).await.0, 201);
    let path = "/v1/projects/alpha/threads/1/messages";
    let draft = json!({"expected_member":"bob","text":"按第二种方案做","request_id":"reply-004"});
    for (token, expected) in [
        (ALICE, json!("bob")),
        (BOB, json!("alice")),
        (BOB, json!("Bob")),
        (BOB, Value::Null),
        (CAROL, json!("carol")),
        (DAVE, json!("dave")),
    ] {
        let mut input = draft.clone();
        input["expected_member"] = expected;
        assert_eq!(http(&app, token, path, Some(input)).await.0, 403);
    }
    assert_eq!(http(&app, BOB, path, None).await.1, json!([]));
    let sent = http(&app, BOB, path, Some(draft.clone())).await;
    assert_eq!(sent.0, 201);
    assert_eq!(sent.1["author"], "bob");
    assert_eq!(http(&app, ALICE, path, Some(draft.clone())).await.0, 403);
    assert_eq!(http(&app, BOB, path, Some(draft)).await, sent);
    assert_eq!(http(&app, BOB, path, None).await.1, json!([sent.1]));
}

#[tokio::test]
async fn chat_isolated_per_project_thread_and_member_write_grant() {
    let app = fixture();
    let alpha = "/v1/projects/alpha/threads";
    let create = json!({"title":"Beacon plans","request_id":"new-discussion"});
    assert_eq!(http(&app, CAROL, alpha, None).await.0, 403);
    assert_eq!(http(&app, DAVE, alpha, Some(create.clone())).await.0, 403);
    let created = http(&app, ALICE, alpha, Some(create.clone())).await;
    assert_eq!(created.0, 201);
    assert_eq!(created.1["id"], 1);
    assert_eq!(http(&app, ALICE, alpha, Some(create)).await, created);
    let messages = "/v1/projects/alpha/threads/1/messages";
    assert_eq!(http(&app, CAROL, messages, None).await.0, 403);
    assert_eq!(
        http(
            &app,
            ALICE,
            messages,
            Some(json!({"text":"restricted-fixture","request_id":"msg-one"}))
        )
        .await
        .0,
        403
    );
    assert_eq!(
        http(
            &app,
            ALICE,
            messages,
            Some(json!({"text":"use beta","request_id":"msg-one"}))
        )
        .await
        .0,
        403
    );
    assert_eq!(
        http(
            &app,
            ALICE,
            messages,
            Some(json!({"text":"Test the beacon","request_id":"msg-one"}))
        )
        .await
        .0,
        201
    );
    assert_eq!(
        http(&app, BOB, messages, None).await.1[0]["text"],
        "Test the beacon"
    );
    assert_eq!(
        http(&app, ALICE, "/v1/projects/alpha/threads/2/messages", None)
            .await
            .0,
        404
    );
    assert_eq!(
        http(
            &app,
            CAROL,
            "/v1/projects/beta/threads",
            Some(json!({"title":"Other work","request_id":"other-thread"}))
        )
        .await
        .1["id"],
        1
    );
}

#[tokio::test]
async fn gold_card_delivers_to_assignee_and_posts_one_verified_receipt() {
    let app = fixture();
    let root = "/v1/projects/alpha";
    http(
        &app,
        ALICE,
        &format!("{root}/threads"),
        Some(json!({"title":"Coordination","request_id":"create"})),
    )
    .await;
    let card_path = format!("{root}/threads/1/help");
    let create = json!({"work_id":"wk-20261201-1200-cafe","repo":"example/beacon","branch":"fix/beacon",
                  "goal":"Repair beacon","prompt":"Inspect the backup","criteria":["Test recovery"],"to_member":"bob"});
    for (key, value) in [
        ("to_member", "carol"),
        ("prompt", "/home/someone/.env"),
        ("branch", "main"),
    ] {
        let mut invalid = create.clone();
        invalid[key] = json!(value);
        assert!(http(&app, ALICE, &card_path, Some(invalid)).await.0 >= 400);
    }
    let created = http(&app, ALICE, &card_path, Some(create)).await;
    assert_eq!(created.0, 201);
    assert_eq!(created.1["card_type"], "vessel-help");
    assert_eq!(
        http(&app, DAVE, &format!("{root}/help"), None).await.1,
        json!([])
    );
    assert!(
        http(&app, BOB, &format!("{root}/link"), None)
            .await
            .1
            .to_string()
            .contains("help-offered")
    );
    let path = format!("{root}/help/wk-20261201-1200-cafe");
    let launch = format!("{path}/launch");
    let first_key = json!({"launch_key":"host-attempt-1"});
    let second_key = json!({"launch_key":"host-attempt-2"});
    assert_eq!(http(&app, BOB_LINK, &launch, Some(first_key.clone())).await.0, 409);
    assert_eq!(
        http(&app, ALICE, &format!("{path}/accept"), Some(json!({})))
            .await
            .0,
        403
    );
    let proof = json!({"base_sha":"a".repeat(40),"head_sha":"b".repeat(40),"test_exit_code":0,
        "diff_stat":[{"path":"src/beacon.rs","insertions":4,"deletions":1}],"review":"pass","summary":"Recovery confirmed"});
    assert_eq!(
        http(&app, BOB, &format!("{path}/return"), Some(proof.clone()))
            .await
            .0,
        409
    );
    let accept = format!("{path}/accept");
    let (left, right) = tokio::join!(
        http(&app, BOB, &accept, Some(json!({}))),
        http(&app, BOB, &accept, Some(json!({})))
    );
    assert_eq!(left.1["status"], "accepted");
    assert_eq!(right.1["status"], "accepted");
    assert_eq!(http(&app, ALICE, &launch, Some(first_key.clone())).await.0, 403);
    assert_eq!(http(&app, BOB, &launch, Some(first_key.clone())).await.0, 403);
    assert_eq!(http(&app, BOB_LINK, &launch, Some(json!({}))).await.0, 400);
    let (left, right) = tokio::join!(
        http(&app, BOB_LINK, &launch, Some(first_key.clone())),
        http(&app, BOB_LINK, &launch, Some(second_key.clone()))
    );
    let mut codes = [left.0, right.0];
    codes.sort();
    assert_eq!(codes, [200, 409]);
    let (key, response, other_key) = if left.0 == 200 {
        (first_key, left, second_key)
    } else {
        (second_key, right, first_key)
    };
    assert_eq!(http(&app, BOB_LINK, &launch, Some(key.clone())).await, response);
    assert_eq!(http(&app, BOB_LINK, &launch, Some(other_key)).await.0, 409);
    let mut untrusted = proof.clone();
    untrusted["head_sha"] = json!("c".repeat(40));
    let handback = format!("{path}/return");
    assert_eq!(http(&app, BOB, &handback, Some(untrusted)).await.0, 403);
    for _ in 0..2 {
        let result = http(&app, BOB, &handback, Some(proof.clone())).await;
        assert_eq!((result.0, &result.1["status"]), (200, &json!("returned")));
    }
    assert_eq!(http(&app, BOB_LINK, &launch, Some(key)).await.0, 409);
    let msg = http(&app, ALICE, &format!("{root}/threads/1/messages"), None)
        .await
        .1;
    assert_eq!(msg.as_array().unwrap().len(), 1);
    assert_eq!(msg[0]["kind"], "receipt");
    assert_eq!(msg[0]["text"], "wk-20261201-1200-cafe · 验收通过");
    let assigned = http(&app, BOB, &format!("{root}/help"), None).await.1;
    assert_eq!(assigned[0]["proof"]["head_sha"], "b".repeat(40));
}
