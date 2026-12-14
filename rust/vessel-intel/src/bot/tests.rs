const MODEL_TEST_VALUE: &str = "placeholder_for_fixture";

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use axum::{
    Json, Router,
    body::Body,
    http::{HeaderMap, Request},
    routing::post,
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::{AccessConfig, App, Database, Outbound, digest, router};

const USER: &str = concat!("bm_", "fixture_example_model_tests_00001");

async fn send(router: &Router, path: &str, payload: Option<Value>) -> (u16, Value) {
    let request = Request::builder()
        .method(if payload.is_some() { "POST" } else { "GET" })
        .uri(path)
        .header("authorization", format!("Bearer {USER}"))
        .header("content-type", "application/json")
        .header("x-bridge", "1")
        .body(payload.map_or_else(Body::empty, |body| Body::from(body.to_string())))
        .unwrap();
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&body).unwrap_or_default())
}

fn app(outbound: Outbound) -> App {
    app_on(Database::memory().unwrap(), outbound)
}

fn app_on(db: Database, outbound: Outbound) -> App {
    let cfg: AccessConfig = serde_json::from_value(json!({
        "projects":{"alpha":{"public_engineering":true,"repos":["example/alpha"],"allow_deepseek":true},
                    "other":{"public_engineering":true}},
        "grants":{"alice":{"alpha":"write","other":"write"}},
        "tokens":[{"kind":"member","member":"alice","sha256":digest(USER)}]
    })).unwrap();
    App::new(db, cfg, outbound).unwrap()
}

#[tokio::test]
async fn repeated_context_reorders_equal_repository_names_canonically() {
    let app = app(Outbound::default());
    let mut repos = vec![
        json!({"repo":"example/alpha","paths":["src/z"],"docs":[],"commits":[]}),
        json!({"repo":"example/alpha","paths":["src/a"],"docs":[],"commits":[]}),
    ];
    let mut expected = None;
    for _ in 0..12 {
        let context = serde_json::from_value(json!({"repos":repos})).unwrap();
        app.import_project_context("alpha", &context).unwrap();
        let model = app.model_context("alpha", "architecture overview").await.unwrap();
        let prefix = crate::models::stable_prefix(&model);
        assert!(!prefix.is_empty());
        assert_eq!(&prefix, expected.get_or_insert_with(|| prefix.clone()));
        repos.reverse();
    }
}

#[tokio::test]
async fn deepseek_mock_checks_scoped_context_deduplication_and_draft_buttons() {
    let calls = Arc::new(AtomicUsize::new(0));
    let sent = calls.clone();
    let mock = Router::new().route("/chat/completions", post(move |headers: HeaderMap, Json(body): Json<Value>| {
        let sent = sent.clone();
        async move {
            assert_eq!(headers["authorization"], format!("Bearer {MODEL_TEST_VALUE}"));
            assert_eq!(body["model"], "fixture-model");
            assert!(body.get("tools").is_none());
            let context = body["messages"][1]["content"].as_str().unwrap();
            for expected in ["src/a.rs", "docs/a.md", "Keep the interface", "Scoped KB only"] { assert!(context.contains(expected)); }
            assert!(!context.contains("Forbidden second project"));
            sent.fetch_add(1, Ordering::SeqCst);
            Json(json!({"choices":[{"finish_reason":"stop","message":{"content":"Keep the module boundary and test source A."}}]}))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local = format!("http://{}/chat/completions", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let mut outbound = Outbound::default()
        .with_deepseek("fixture-model".into(), MODEL_TEST_VALUE.into())
        .unwrap();
    outbound.deepseek.as_mut().unwrap().set_url(url::Url::parse(&local).unwrap());
    let app = app(outbound);
    app.import_project_context("alpha", &serde_json::from_value(json!({"repos":[{"repo":"example/alpha","paths":["src/a.rs"],
        "docs":[{"path":"docs/a.md","text":"Explain the plan"}],"commits":[{"sha":"c".repeat(40),"subject":"Keep the interface"}]}]})).unwrap()).unwrap();
    app.index_markdown(
        "alpha",
        "docs/knowledge/beacon.md",
        "# Beacon\nScoped KB only",
        &[],
    )
    .unwrap();
    app.index_markdown(
        "other",
        "docs/knowledge/beacon.md",
        "# Beacon\nForbidden second project",
        &[],
    )
    .unwrap();
    let api = router(app);
    let root = "/v1/projects/alpha/threads";
    assert_eq!(
        send(
            &api,
            root,
            Some(json!({"title":"Beacon","request_id":"new-thread"}))
        )
        .await
        .0,
        201
    );
    let msg = send(
        &api,
        &format!("{root}/1/messages"),
        Some(json!({"text":"@bot Beacon, how should this fit?","request_id":"new-msg"})),
    )
    .await
    .1;
    let ask = json!({"provider":"deepseek","message_id":msg["id"]});
    assert_eq!(
        send(&api, "/v1/projects/other/threads/1/bot", Some(ask.clone()))
            .await
            .0,
        403
    );
    let response = send(&api, &format!("{root}/1/bot"), Some(ask.clone())).await;
    assert_eq!(response.0, 200);
    assert_eq!(response.1["kind"], "bot");
    assert_eq!(
        send(&api, &format!("{root}/1/bot"), Some(ask)).await,
        response
    );
    let artifact = format!("{root}/1/artifacts");
    for (kind, title) in [("adr", "Beacon ADR"), ("task", "Beacon task")] {
        let saved = send(
            &api,
            &artifact,
            Some(json!({"kind":kind,"title":title,"message_id":response.1["id"]})),
        )
        .await;
        assert_eq!(saved.0, 201);
        assert_eq!(saved.1["status"], "draft");
        assert!(
            saved.1["body"]
                .as_str()
                .unwrap()
                .contains("module boundary")
        );
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    server.abort();
}

#[tokio::test]
async fn karpo_mock_uses_systemone_choice_protocol() {
    let mock = Router::new().route(
        "/v1/systemone",
        post(|headers: HeaderMap, Json(body): Json<Value>| async move {
            assert!(!headers.contains_key("authorization"));
            assert_eq!(body["model"], "example/decision:v2");
            assert_eq!(body["questions"]["recommendation"]["type"], "choice");
            assert_eq!(body["state"]["project_id"], "alpha");
            Json(json!({"answers":{"recommendation":{"choice":"interfaces"}}}))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1/systemone", listener.local_addr().unwrap());
    let outbound = Outbound::default()
        .with_local_llm(&url, "example/decision:v2")
        .unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let api = router(app(outbound));
    send(
        &api,
        "/v1/projects/alpha/threads",
        Some(json!({"title":"Beacon","request_id":"t"})),
    )
    .await;
    let msg = send(
        &api,
        "/v1/projects/alpha/threads/1/messages",
        Some(json!({"text":"请 @bot 给个建议","request_id":"m"})),
    )
    .await
    .1;
    let result = send(
        &api,
        "/v1/projects/alpha/threads/1/bot",
        Some(json!({"provider":"karpo","message_id":msg["id"]})),
    )
    .await;
    assert_eq!(result.0, 200);
    assert!(result.1["text"].as_str().unwrap().contains("模块边界"));
    server.abort();
}

#[tokio::test]
async fn received_paid_call_is_not_replayed_after_reopen_or_legacy_upgrade() {
    use super::{Claim, Run, begin_paid_call, claim};
    use std::{fs, path::{Path, PathBuf}, time::{SystemTime, UNIX_EPOCH}};

    struct Temp(PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
    }
    let data = Path::new("/nonexistent-bridge-tmp");
    let base = if data.is_dir() { data.to_path_buf() } else { std::env::temp_dir() };
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let dir = Temp(base.join(format!("vessel-paid-{}-{stamp}", std::process::id())));
    fs::create_dir(&dir.0).unwrap();
    let path = dir.0.join("vessel.db");
    let count = Arc::new(AtomicUsize::new(0));
    let (received, billed_db) = (count.clone(), path.clone());
    let mock = Router::new().route("/chat/completions", post(move || {
        let (received, billed_db) = (received.clone(), billed_db.clone());
        async move {
            let db = rusqlite::Connection::open(billed_db).unwrap();
            let state: String = db.query_row("SELECT delivery FROM bot_runs", [], |row| row.get(0)).unwrap();
            assert_eq!(state, "in_flight");
            received.fetch_add(1, Ordering::SeqCst);
            Json(json!({"choices":[{"finish_reason":"stop","message":{"content":"Check the fixture."}}]}))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = url::Url::parse(&format!("http://{}/chat/completions", listener.local_addr().unwrap())).unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
    let open = || {
        let mut outbound = Outbound::default().with_deepseek("fixture-model".into(), MODEL_TEST_VALUE.into()).unwrap();
        outbound.deepseek.as_mut().unwrap().set_url(url.clone());
        app_on(Database::open(&path).unwrap(), outbound)
    };
    let first = open();
    let api = router(first.clone());
    let root = "/v1/projects/alpha/threads";
    assert_eq!(send(&api, root, Some(json!({"title":"Fixture","request_id":"one"}))).await.0, 201);
    let msg = send(&api, &format!("{root}/1/messages"),
        Some(json!({"text":"@bot Check the fixture.","request_id":"paid"}))).await.1;
    let payload = json!({"provider":"deepseek","message_id":msg["id"]});
    let run: Run = serde_json::from_value(payload.clone()).unwrap();
    let Claim::Perform { attempt, .. } = claim(&first, "alpha", 1, "alice", &run).unwrap() else {
        panic!("new paid run must be claimed");
    };
    begin_paid_call(&first, "alpha", 1, &run, attempt).unwrap();
    first.0.outbound.answer(run.provider, json!({"question":"Check the fixture."})).await.unwrap();
    // Simulate process loss after the provider received it, before finish can commit.
    first.0.database.lock().unwrap().execute("UPDATE bot_runs SET updated=0", []).unwrap();
    drop(api);
    drop(first);
    let api = router(open());
    let endpoint = format!("{root}/1/bot");
    assert_eq!(send(&api, &endpoint, Some(payload.clone())).await.0, 409);
    drop(api);

    let old = rusqlite::Connection::open(&path).unwrap();
    old.execute_batch("ALTER TABLE bot_runs DROP COLUMN delivery;").unwrap();
    drop(old);
    let migrated = open();
    let delivery: String = migrated.0.database.lock().unwrap()
        .query_row("SELECT delivery FROM bot_runs", [], |row| row.get(0)).unwrap();
    assert_eq!(delivery, "uncertain");
    assert_eq!(send(&router(migrated), &endpoint, Some(payload)).await.0, 409);
    assert_eq!(count.load(Ordering::SeqCst), 1);
    server.abort();
}

#[tokio::test]
async fn prefix_stability_across_adjacent_turns_and_large_context_autospill() {
    use crate::models::{build_deepseek_payload, stable_prefix};

    let app_a = app(Outbound::default());
    let app_b = app(Outbound::default());
    let big_doc = "Architecture boundary specification detail. ".repeat(65);
    assert!(big_doc.len() > crate::recall::DEFAULT_SPILL_THRESHOLD);

    // Import identical context in two different orders to prove deterministic canonicalization.
    let ctx_unsorted = json!({
        "repos": [{
            "repo": "example/alpha",
            "paths": ["src/z.rs", "src/a.rs", "src/m.rs"],
            "docs": [
                {"path": "docs/z.md", "text": "Short note Z"},
                {"path": "docs/a.md", "text": big_doc}
            ],
            "commits": [
                {"sha": "b".repeat(40), "subject": "Second"},
                {"sha": "a".repeat(40), "subject": "First"}
            ]
        }]
    });
    let ctx_sorted = json!({
        "repos": [{
            "repo": "example/alpha",
            "paths": ["src/a.rs", "src/m.rs", "src/z.rs"],
            "docs": [
                {"path": "docs/a.md", "text": big_doc},
                {"path": "docs/z.md", "text": "Short note Z"}
            ],
            "commits": [
                {"sha": "a".repeat(40), "subject": "First"},
                {"sha": "b".repeat(40), "subject": "Second"}
            ]
        }]
    });
    app_a.import_project_context("alpha", &serde_json::from_value(ctx_unsorted).unwrap()).unwrap();
    app_b.import_project_context("alpha", &serde_json::from_value(ctx_sorted).unwrap()).unwrap();

    let big_kb = format!("# Beacon\n{}", "Detailed Beacon protocol rule. ".repeat(90));
    assert!(big_kb.len() > crate::recall::DEFAULT_SPILL_THRESHOLD);
    app_a.index_markdown("alpha", "docs/knowledge/beacon.md", &big_kb, &[]).unwrap();
    app_a.index_markdown("alpha", "docs/knowledge/queue.md", "# Queue\nSimple queue policy.", &[]).unwrap();
    app_b.index_markdown("alpha", "docs/knowledge/beacon.md", &big_kb, &[]).unwrap();

    let turn1 = app_a.model_context("alpha", "Explain the Beacon protocol").await.unwrap();
    let turn2 = app_a.model_context("alpha", "Explain the Queue policy").await.unwrap();
    let turn_sorted = app_b.model_context("alpha", "Another unrelated question").await.unwrap();

    // Oversized doc excerpt must have been auto-spilled to recall_blobs before entering context.
    let doc_a = &turn1["approved_context"]["repos"][0]["docs"][0];
    assert_eq!(doc_a["path"], "docs/a.md");
    assert_eq!(doc_a["spilled"], true);
    let doc_recall_id = doc_a["recall_id"].as_str().unwrap();
    let recalled_doc = app_a.read_recall("alpha", doc_recall_id, 0, 16_384).unwrap();
    assert_eq!(recalled_doc.content, big_doc);

    // Oversized KB section must also have been auto-spilled with recall_id.
    let kb_hit = &turn1["knowledge"]["hits"][0];
    assert_eq!(kb_hit["spilled"], true);
    let kb_recall_id = kb_hit["recall_id"].as_str().unwrap();
    let recalled_kb = app_a.read_recall("alpha", kb_recall_id, 0, 16_384).unwrap();
    assert!(recalled_kb.content.contains("Detailed Beacon protocol rule."));
    assert_eq!(recalled_kb.byte_len, "Detailed Beacon protocol rule. ".repeat(90).trim().len());

    // Prefix stability: system prompt + static prefix bytes are identical across adjacent turns and import orderings.
    let p1 = build_deepseek_payload("fixture-model", &turn1);
    let p2 = build_deepseek_payload("fixture-model", &turn2);
    let p_sorted = build_deepseek_payload("fixture-model", &turn_sorted);
    assert_eq!(p1["messages"][0], p2["messages"][0]);
    let prefix = stable_prefix(&turn1);
    assert!(!prefix.is_empty());
    assert_eq!(prefix, stable_prefix(&turn2));
    assert_eq!(prefix, stable_prefix(&turn_sorted));
    let u1 = p1["messages"][1]["content"].as_str().unwrap();
    let u2 = p2["messages"][1]["content"].as_str().unwrap();
    let us = p_sorted["messages"][1]["content"].as_str().unwrap();
    assert!(u1.starts_with(&prefix));
    assert!(u2.starts_with(&prefix));
    assert!(us.starts_with(&prefix));
    assert_eq!(&u1.as_bytes()[..prefix.len()], &u2.as_bytes()[..prefix.len()]);
    assert_ne!(u1, u2);
}

#[tokio::test]
async fn disabled_knowledge_skips_kb_search_refresh_and_recall_spill() {
    use std::sync::atomic::AtomicUsize;

    struct CountingKbSource(Arc<AtomicUsize>);
    impl crate::KnowledgeSource for CountingKbSource {
        fn knowledge_tree(&self, _project: &str) -> Option<(String, Option<String>)> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Some(("example/alpha".into(), Some("a".repeat(40))))
        }
        fn knowledge_documents(&self, _project: &str, _tree: &str) -> crate::Result<Vec<(String, String)>> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(vec![("secret.md".into(), "# Secret\nShould not be read".into())])
        }
    }

    let reads = Arc::new(AtomicUsize::new(0));
    let app = app(Outbound::default())
        .with_knowledge_source(Arc::new(CountingKbSource(reads.clone())))
        .unwrap()
        .with_disabled_components(&[crate::ComponentId::Knowledge])
        .unwrap();

    let big_doc = "Approved context note without recall spill. ".repeat(60);
    assert!(big_doc.len() > crate::recall::DEFAULT_SPILL_THRESHOLD);
    let ctx_json = json!({
        "repos": [{
            "repo": "example/alpha",
            "paths": ["docs/a.md"],
            "docs": [{"path": "docs/a.md", "text": big_doc}],
            "commits": []
        }]
    });
    app.import_project_context("alpha", &serde_json::from_value(ctx_json.clone()).unwrap()).unwrap();
    app.index_markdown("alpha", "docs/knowledge/guide-kb.md", "# GuideKB\nMust not be queried when disabled.", &[]).unwrap();

    let ctx = app.model_context("alpha", "GuideKB").await.unwrap();
    assert_eq!(ctx["knowledge"]["mode"], "disabled");
    assert_eq!(ctx["knowledge"]["hits"], json!([]));
    assert_eq!(reads.load(Ordering::SeqCst), 0, "hard-disabled knowledge must not trigger repository KB refresh");

    let doc_a = &ctx["approved_context"]["repos"][0]["docs"][0];
    assert_eq!(doc_a["truncated"], true);
    assert!(doc_a.get("recall_id").is_none());
    assert!(doc_a["text"].as_str().unwrap().len() <= crate::recall::DEFAULT_SPILL_THRESHOLD);

    let recall_count: i64 = app
        .0
        .database
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM recall_blobs", [], |row| row.get(0))
        .unwrap();
    assert_eq!(recall_count, 0, "hard-disabled knowledge must not persist recall_blobs");

    // Runtime-toggled disabled Knowledge must behave identically.
    let rt_reads = Arc::new(AtomicUsize::new(0));
    let rt_app = self::app(Outbound::default())
        .with_knowledge_source(Arc::new(CountingKbSource(rt_reads.clone())))
        .unwrap();
    rt_app.import_project_context("alpha", &serde_json::from_value(ctx_json).unwrap()).unwrap();
    rt_app.index_markdown("alpha", "docs/knowledge/guide-kb.md", "# GuideKB\nMust not be queried.", &[]).unwrap();
    rt_app.set_component_enabled(crate::ComponentId::Knowledge, false, "alice").unwrap();
    let rt_ctx = rt_app.model_context("alpha", "GuideKB").await.unwrap();
    assert_eq!(rt_ctx["knowledge"]["mode"], "disabled");
    assert_eq!(rt_ctx["knowledge"]["hits"], json!([]));
    assert_eq!(rt_reads.load(Ordering::SeqCst), 0);
    let rt_recall: i64 = rt_app
        .0
        .database
        .lock()
        .unwrap()
        .query_row("SELECT COUNT(*) FROM recall_blobs", [], |row| row.get(0))
        .unwrap();
    assert_eq!(rt_recall, 0);

    // Truncation-boundary privacy re-check: full doc embeds foreign label "other" inside longer identifier
    // "otherwordtail" (passing import), while truncating at byte 2048 cuts right after "other" -> MUST fail closed!
    let boundary_doc = format!(
        "{} otherwordtail",
        "x".repeat(crate::recall::DEFAULT_SPILL_THRESHOLD - " other".len())
    );
    assert_eq!(&boundary_doc[..crate::recall::DEFAULT_SPILL_THRESHOLD].ends_with(" other"), &true);
    let boundary_ctx = json!({
        "repos": [{
            "repo": "example/alpha",
            "paths": ["docs/b.md"],
            "docs": [{"path": "docs/b.md", "text": boundary_doc}],
            "commits": []
        }]
    });
    app.import_project_context("alpha", &serde_json::from_value(boundary_ctx).unwrap()).unwrap();
    assert!(matches!(
        app.model_context("alpha", "boundary check").await,
        Err(crate::Error::Forbidden)
    ));
}
