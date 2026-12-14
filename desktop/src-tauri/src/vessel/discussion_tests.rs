use super::super::{CleanLink, VesselClient};
use super::*;
use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::get,
};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

const WORK: &str = "wk-20261213-0800-abcd";
const TEXT: &str = "请核对这轮验收的范围。";
const GOAL: &str = "公开目标";
const SCOPE: &str = "fixture-binding";

fn source() -> Value {
    json!({"kind":"goal","work_id":WORK,"at":1700000000,"source_id":"a".repeat(64),
        "summary":GOAL,"sha256":sha(GOAL)})
}

fn page() -> Value {
    json!({"project_id":"alpha","work_id":WORK,"thread_id":13,"member_id":"owner",
        "next_offset":null,"sources":[source()]})
}

fn ask() -> Value {
    json!({"op":"ask","target_id":"a".repeat(64),"target_sha256":sha(GOAL),"request_id":"1".repeat(32),
        "thread_id":13,"text":TEXT,"offset":0})
}

#[test]
fn member_fleet_summary_can_reference_public_commits_without_local_fields() {
    let note = format!("成员附记 · v0.4.4 的四台桌面已核对安装与运行版本，均已复测项目清单。\n任务提交 {}\n构建提交 {}\n核验批次 {} · 2026-12-13T00:00:00.000Z",
        &sha("sample head")[..40], sha("sample build"), &sha("sample batch")[..32]);
    assert!(shareable(&note));
    let local_path = ["", "home", "fixture", "private"].join("/");
    assert!(!shareable(&format!("{note}\n{local_path}")));
}

#[test]
fn unrelated_or_stale_sources_and_unknown_fields_are_never_shared() {
    let read = |mut data: Value| {
        let mut body: Page = serde_json::from_value(data.take()).ok()?;
        body.validate("alpha", WORK, "owner", Some(13), 0).ok()?;
        Some(body.sources.len())
    };
    assert_eq!(read(page()), Some(1));
    let mut old = page();
    old.as_object_mut().unwrap().remove("next_offset");
    assert_eq!(read(old), None);
    let mut old = page();
    old["sources"][0]["kind"] = json!("receipt");
    old["sources"][0].as_object_mut().unwrap().remove("at");
    assert_eq!(read(old), None);
    for (key, bad) in [
        ("thread_id", json!(14)),
        ("member_id", json!("other")),
        ("work_id", json!("other")),
        ("project_id", json!("beta")),
        ("next_offset", json!(300)),
        ("raw_messages", json!(["guest"])),
    ] {
        let mut data = page();
        data[key] = bad;
        assert_eq!(read(data), None, "{key}");
    }
    for (key, bad) in [
        ("kind", json!("session")),
        ("work_id", json!("other")),
        ("at", json!(0)),
        ("source_id", json!("bad")),
        ("summary", json!("其他内容")),
        ("target_id", json!("b".repeat(64))),
        ("raw", json!("不要转发")),
    ] {
        let mut data = page();
        data["sources"][0][key] = bad;
        assert_eq!(read(data), None, "{key}");
    }
    let mut data = page();
    data["sources"][0]["summary"] = json!("terminal_history");
    data["sources"][0]["sha256"] = json!(sha("terminal_history"));
    assert_eq!(read(data), Some(0));
    let mut older = page();
    older["sources"][0]["kind"] = json!("receipt");
    older["sources"][0]["at"] = Value::Null;
    assert_eq!(read(older), Some(1));
}

#[derive(Clone, Default)]
struct Fixture {
    posts: Arc<AtomicUsize>,
    page: Arc<parking_lot::Mutex<Value>>,
    second: Arc<parking_lot::Mutex<Value>>,
    revoke_on_read: Arc<AtomicBool>,
    revoke_on_post: Arc<AtomicBool>,
    pause: Arc<AtomicBool>,
    reading: Arc<tokio::sync::Notify>,
    resume: Arc<tokio::sync::Notify>,
    revoked: Arc<AtomicBool>,
    stale_ack: Arc<AtomicBool>,
}

async fn discussion(State(f): State<Fixture>, headers: HeaderMap, uri: axum::http::Uri) -> Json<Value> {
    assert!(headers["authorization"].to_str().unwrap().starts_with("Bearer bm_"));
    if f.pause.load(Ordering::Relaxed) {
        f.reading.notify_one();
        f.resume.notified().await;
    }
    if f.revoke_on_read.load(Ordering::Relaxed) {
        f.revoked.store(true, Ordering::Relaxed);
    }
    if uri.query() == Some("offset=100") {
        return Json(f.second.lock().clone());
    }
    Json(f.page.lock().clone())
}

async fn post(State(f): State<Fixture>, headers: HeaderMap, Json(body): Json<Value>) -> (StatusCode, Json<Value>) {
    assert!(headers["authorization"].to_str().unwrap().starts_with("Bearer bm_"));
    assert!(!headers.contains_key("X-Bridge-Confirm"));
    assert_eq!(body["expected_member"], "owner");
    let expected = ask();
    for key in ["thread_id", "target_id", "target_sha256", "request_id", "text"] {
        assert_eq!(body[key], expected[key]);
    }
    assert_eq!(body.as_object().unwrap().len(), 6);
    let id = sha(&json!([
        "alpha",
        WORK,
        "followup",
        [13, 17, "owner", null, body["target_id"], body["target_sha256"]],
        1700000100,
        sha(TEXT)
    ])
    .to_string());
    if f.posts.fetch_add(1, Ordering::Relaxed) == 0 {
        f.page.lock()["sources"].as_array_mut().unwrap().push(json!({"source_id":id,
            "kind":"followup","at":1700000100,"work_id":WORK,"summary":TEXT,"sha256":sha(TEXT),
            "target_id":body["target_id"]}));
    }
    if f.revoke_on_post.load(Ordering::Relaxed) {
        f.revoked.store(true, Ordering::Relaxed);
    }
    let number = if f.stale_ack.load(Ordering::Relaxed) { 18 } else { 17 };
    (StatusCode::CREATED, Json(json!({"ok":true,"message_id":number,"source_id":id})))
}

async fn fixture(member: bool) -> (Vessel, Fixture, tokio::task::JoinHandle<()>, tempfile::TempDir) {
    let f = Fixture::default();
    *f.page.lock() = page();
    let tcp = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let address = format!("http://{}", tcp.local_addr().unwrap());
    let app = Router::new()
        .route(
            "/api/vessel/link/whoami",
            get(|| async { Json(json!({"ok":true,"who":"node","member":"owner","device":"desk"})) }),
        )
        .route(
            "/api/vessel/join-info",
            get(|State(f): State<Fixture>| async move {
                if f.revoked.load(Ordering::Relaxed) {
                    Json(json!({"projects":[]}))
                } else {
                    Json(json!({"projects":[{"project_id":"alpha","repo":"alpha"}]}))
                }
            }),
        )
        .route(&format!("/v1/projects/alpha/cards/{WORK}/discussion"), get(discussion).post(post))
        .with_state(f.clone());
    let task = tokio::spawn(async move { axum::serve(tcp, app).await.unwrap() });
    let client = VesselClient::with_intel(
        &address,
        None,
        format!("bvl_{}", "A".repeat(40)),
        member.then(|| format!("bm_{}", "B".repeat(40))),
    )
    .unwrap();
    let session = Session {
        endpoint: address,
        member: "owner".into(),
        launch_binding: SCOPE.into(),
        clean: CleanLink::new(client.clone(), client.whoami().await.unwrap(), None).unwrap(),
        client,
        projects: Default::default(),
        inbox: Default::default(),
        team_now: Default::default(),
        clean_ops: Default::default(),
        health: Default::default(),
        health_request: Default::default(),
        auth_expired_tx: tokio::sync::watch::channel(false).0,
    };
    let home = tempfile::tempdir().unwrap();
    let vessel = Vessel::open_isolated(home.path());
    *vessel.runtime.lock() = Some((Arc::new(session), tokio::spawn(async {})));
    (vessel, f, task, home)
}

#[tokio::test]
async fn member_only_and_recheck_before_releasing_any_data() {
    let (vessel, f, task, _dir) = fixture(false).await;
    assert!(vessel.card_discussion(SCOPE, "alpha", WORK, ask()).await.is_err());
    assert_eq!(f.posts.load(Ordering::Relaxed), 0);
    task.abort();
    let (vessel, f, task, _dir) = fixture(true).await;
    for (scope, project, work) in [("old", "alpha", WORK), (SCOPE, "beta", WORK), (SCOPE, "alpha", "../other")] {
        assert!(vessel.card_discussion(scope, project, work, ask()).await.is_err());
    }
    for (key, value) in [
        ("expected_member", json!("new")),
        ("thread_id", json!(2)),
        ("target_id", json!("b".repeat(64))),
        ("target_sha256", json!("e".repeat(64))),
        ("text", json!("terminal_history")),
        ("text", json!("字".repeat(3000))),
        ("text", json!(" ")),
        ("request_id", json!("../bad")),
        ("offset", json!(2)),
    ] {
        let mut body = ask();
        body[key] = value;
        assert!(vessel.card_discussion(SCOPE, "alpha", WORK, body).await.is_err(), "{key}");
    }
    f.revoke_on_read.store(true, Ordering::Relaxed);
    assert!(vessel.card_discussion(SCOPE, "alpha", WORK, ask()).await.is_err());
    assert_eq!(f.posts.load(Ordering::Relaxed), 0);
    task.abort();
}

#[tokio::test]
async fn sent_message_must_be_confirmed_by_its_original_shared_source() {
    let (vessel, f, task, _dir) = fixture(true).await;
    let get = json!({"op":"read","offset":0});
    let first = vessel.card_discussion(SCOPE, "alpha", WORK, get.clone()).await.unwrap();
    assert_eq!(first["sources"], page()["sources"]);
    assert_eq!(f.posts.load(Ordering::Relaxed), 0);
    f.stale_ack.store(true, Ordering::Relaxed);
    assert!(vessel.card_discussion(SCOPE, "alpha", WORK, ask()).await.is_err());
    f.stale_ack.store(false, Ordering::Relaxed);
    let result = vessel.card_discussion(SCOPE, "alpha", WORK, ask()).await.unwrap();
    assert_eq!(result["confirmed"]["message_id"], 17);
    assert_eq!(result["confirmed"]["request_id"], ask()["request_id"]);
    assert_eq!(result["sources"].as_array().unwrap().len(), 2);
    f.revoke_on_read.store(true, Ordering::Relaxed);
    assert!(vessel.card_discussion(SCOPE, "alpha", WORK, get).await.is_err());
    task.abort();
}

#[tokio::test]
async fn follow_exact_links_across_pages_never_fall_back_to_matching_text() {
    let (vessel, f, task, _dir) = fixture(true).await;
    f.page.lock()["next_offset"] = json!(100);
    let mut older = page();
    older["sources"][0]["kind"] = json!("summary");
    older["sources"][0]["source_id"] = json!("b".repeat(64));
    *f.second.lock() = older;
    let read = json!({"op":"read","offset":0,"thread_id":13,"source_id":"b".repeat(64)});
    let result = vessel.card_discussion(SCOPE, "alpha", WORK, read.clone()).await.unwrap();
    assert_eq!(result["offset"], 100);
    assert_eq!(result["sources"][0]["kind"], "summary");
    f.second.lock()["sources"][0]["source_id"] = json!("c".repeat(64));
    assert_eq!(vessel.card_discussion(SCOPE, "alpha", WORK, read.clone()).await.unwrap_err(), CHANGED);
    f.second.lock()["member_id"] = json!("other");
    assert!(vessel.card_discussion(SCOPE, "alpha", WORK, read).await.is_err());
    assert_eq!(f.posts.load(Ordering::Relaxed), 0);
    task.abort();
}

#[tokio::test]
async fn connection_change_before_a_write_and_revocation_after_commit_both_discard_the_result() {
    let (vessel, f, task, _dir) = fixture(true).await;
    f.pause.store(true, Ordering::Relaxed);
    let change = async {
        f.reading.notified().await;
        vessel.runtime.lock().take();
        f.resume.notify_one();
    };
    let (result, _) = tokio::join!(vessel.card_discussion(SCOPE, "alpha", WORK, ask()), change);
    assert_eq!(result.unwrap_err(), DENIED);
    assert_eq!(f.posts.load(Ordering::Relaxed), 0);
    task.abort();
    let (vessel, f, task, _dir) = fixture(true).await;
    f.revoke_on_post.store(true, Ordering::Relaxed);
    let result = vessel.card_discussion(SCOPE, "alpha", WORK, ask()).await;
    assert_eq!(result.unwrap_err(), DENIED);
    assert_eq!(f.posts.load(Ordering::Relaxed), 1);
    task.abort();
}
