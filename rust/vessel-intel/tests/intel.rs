use axum::{Router, body::Body, http::Request};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;
use vessel_intel::{AccessConfig, App, Database, Outbound, Privacy, digest, router};

const ALICE: &str = "bvl_test_alice_fixture_only_aaaaaaaaa";
const BOB: &str = "bm_test_bob_fixture_only_bbbbbbbbbbb";
const FEED: &str = "brf_test_feed_fixture_only_cccccccccc";

#[cfg(unix)]
#[test]
fn cli_rejects_non_utf8_arguments() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt, process::Command};
    let output = Command::new(env!("CARGO_BIN_EXE_vessel-intel"))
        .env_clear()
        .arg(OsStr::from_bytes(b"\xff"))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stderr.starts_with(b"vessel-intel: Invalid\n"));
}

fn setup() -> (App, Router) {
    setup_with(Outbound::default())
}

fn setup_with(outbound: Outbound) -> (App, Router) {
    let policy: AccessConfig = serde_json::from_value(json!({
        "projects": { "alpha": {"public_engineering":true,"repos":["demo/alpha"]},
                      "beta": {"public_engineering":true,"repos":["demo/beta"]} },
        "grants": {"alice":{"alpha":"write"},"bob":{"beta":"write"}},
        "tokens": [
            {"kind":"link","sha256":digest(ALICE),"member":"alice"},
            {"kind":"member","sha256":digest(BOB),"member":"bob"},
            {"kind":"radar","sha256":digest(FEED)}
        ],
        "private_fingerprints":[digest("restricted-fixture")]
    }))
    .unwrap();
    let app = App::new(Database::memory().unwrap(), policy, outbound).unwrap();
    (app.clone(), router(app))
}

async fn request(router: &Router, path: &str, token: &str, payload: Option<Value>) -> (u16, Value) {
    let req = Request::builder()
        .uri(path)
        .method(if payload.is_some() { "POST" } else { "GET" })
        .header("authorization", format!("Bearer {token}"))
        .header("x-bridge", "1")
        .header("content-type", "application/json")
        .body(payload.map_or_else(Body::empty, |p| Body::from(p.to_string())))
        .unwrap();
    let response = router.clone().oneshot(req).await.unwrap();
    let status = response.status().as_u16();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

async fn rpc(router: &Router, token: &str, method: &str, params: Value) -> (u16, Value) {
    request(
        router,
        "/mcp",
        token,
        Some(json!({
            "jsonrpc":"2.0","id":1,"method":method,"params":params
        })),
    )
    .await
}

#[tokio::test]
async fn approved_local_embeddings_supply_semantic_hits_and_degrade_on_disconnect() {
    use axum::{Json, routing::post};
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1/embeddings", tcp.local_addr().unwrap());
    let mock = Router::new().route(
        "/v1/embeddings",
        post(|Json(body): Json<Value>| async move {
            assert_eq!(body["model"], "bge-m3");
            Json(json!({"data":[{"index":0,"embedding":[1.0,0.0]}]}))
        }),
    );
    let server = tokio::spawn(async move { axum::serve(tcp, mock).await.unwrap() });
    let (app, ui) = setup_with(
        Outbound::default()
            .with_embeddings(&endpoint, "bge-m3")
            .unwrap(),
    );
    app.index_with_embeddings(
        "alpha",
        "docs/knowledge/a.md",
        "# Resurfacing\nFleet protocol",
    )
    .await
    .unwrap();
    let ask = || {
        rpc(
            &ui,
            ALICE,
            "tools/call",
            json!({"name":"search_kb","arguments":{"project_id":"alpha","query":"autonomy"}}),
        )
    };
    let (_, result) = ask().await;
    assert_eq!(result["result"]["structuredContent"]["mode"], "hybrid");
    assert_eq!(
        result["result"]["structuredContent"]["hits"][0]["trail"],
        json!(["Resurfacing"])
    );
    server.abort();
    let _ = server.await;
    let (_, result) = ask().await;
    assert_eq!(result["result"]["structuredContent"]["mode"], "fts5");
    assert_eq!(result["result"]["structuredContent"]["hits"], json!([]));
    assert!(
        Outbound::default()
            .with_embeddings("http://192.0.2.5/v1/embeddings", "bge-m3")
            .is_err()
    );
}

#[tokio::test]
async fn reverse_link_replays_scoped_events_over_hyper_and_sse() {
    let (app, ui) = setup();
    app.announce_knowledge("beta").unwrap();
    app.announce_knowledge("alpha").unwrap();
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/", tcp.local_addr().unwrap());
    let service = ui.clone();
    let server = tokio::spawn(async move { axum::serve(tcp, service).await.unwrap() });
    let link = vessel_intel::LinkClient::new(&base, ALICE.into()).unwrap();
    let events = link.poll("alpha", 0).await.unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!((events[0].seq, events[0].reference.as_str()), (1, "kb"));
    assert_eq!(
        link.poll("beta", 0).await.unwrap_err(),
        vessel_intel::Error::Forbidden
    );
    app.announce_knowledge("alpha").unwrap();
    let stream = Request::builder()
        .uri("/v1/projects/alpha/link/events?after=0")
        .header("last-event-id", "1")
        .header("authorization", format!("Bearer {ALICE}"))
        .body(Body::empty())
        .unwrap();
    let response = ui.oneshot(stream).await.unwrap();
    assert_eq!(response.headers()["content-type"], "text/event-stream");
    let frame = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        response.into_body().frame(),
    )
    .await
    .unwrap()
    .unwrap()
    .unwrap();
    let data = frame.into_data().unwrap();
    let event = std::str::from_utf8(&data).unwrap();
    assert!(
        event.contains("id: 2") && event.contains("knowledge-updated") && !event.contains("id: 1")
    );
    server.abort();
}

#[tokio::test]
async fn closing_link_subscriptions_wakes_sse_and_long_poll_only() {
    let (app, ui) = setup();
    let req = Request::builder()
        .uri("/v1/projects/alpha/link/events")
        .header("authorization", format!("Bearer {ALICE}"))
        .body(Body::empty())
        .unwrap();
    let response = ui.clone().oneshot(req).await.unwrap();
    assert_eq!(response.status(), 200);
    let mut body = response.into_body();
    let frame = body.frame();
    let poll = request(&ui, "/v1/projects/alpha/link?wait=25", ALICE, None);
    tokio::pin!(frame, poll);
    assert!(futures_util::poll!(frame.as_mut()).is_pending());
    assert!(futures_util::poll!(poll.as_mut()).is_pending());

    app.close_link_subscriptions();
    app.close_link_subscriptions();
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        assert!(frame.await.is_none());
        assert_eq!(poll.await.0, 503);
        let closed = request(&ui, "/v1/projects/alpha/link/events", ALICE, None).await;
        let denied = request(&ui, "/v1/projects/beta/link/events", ALICE, None).await;
        assert_eq!((closed.0, denied.0), (503, 403));
    })
    .await
    .expect("pending link reads should stop before the next keepalive");
    app.announce_knowledge("alpha").unwrap();
}

#[tokio::test]
async fn mcp_protocol_is_read_only_and_rejects_other_origins() {
    let (_, ui) = setup();
    let (_, init) = rpc(
        &ui,
        ALICE,
        "initialize",
        json!({"protocolVersion":"2025-11-25"}),
    )
    .await;
    assert_eq!(init["result"]["protocolVersion"], "2025-11-25");
    let (_, result) = rpc(&ui, ALICE, "resources/write", json!({})).await;
    assert_eq!(result["error"]["code"], -32601);
    let request = Request::builder()
        .uri("/v1/projects/alpha/link")
        .header("origin", "https://foreign.example")
        .header("authorization", format!("Bearer {ALICE}"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(ui.oneshot(request).await.unwrap().status(), 403);
}

#[tokio::test]
async fn mcp_acl_is_enforced_on_listing_reading_and_search() {
    let (app, ui) = setup();
    app.index_markdown(
        "alpha",
        "docs/knowledge/alpha.md",
        "# Plan\nRepair the beacon",
        &[],
    )
    .unwrap();
    app.index_markdown(
        "beta",
        "docs/knowledge/beta.md",
        "# Plan\nSecret submarine number",
        &[],
    )
    .unwrap();
    let (_, list) = rpc(&ui, ALICE, "resources/list", json!({})).await;
    assert!(list.to_string().contains("vessel://kb/alpha"));
    assert!(!list.to_string().contains("beta"));
    assert_eq!(
        rpc(
            &ui,
            ALICE,
            "resources/read",
            json!({"uri":"vessel://kb/beta"})
        )
        .await
        .0,
        403
    );
    assert_eq!(
        rpc(
            &ui,
            BOB,
            "tools/call",
            json!({"name":"search_kb","arguments":{"project_id":"alpha","query":"beacon"}})
        )
        .await
        .0,
        403
    );
    assert_eq!(rpc(&ui, FEED, "resources/list", json!({})).await.0, 403);
    assert_eq!(
        request(&ui, "/v1/projects/beta/link", ALICE, None).await.0,
        403
    );
}

#[tokio::test]
async fn offline_fts_and_page_tree_return_ranked_project_sections() {
    let (app, ui) = setup();
    app.index_markdown("alpha", "docs/knowledge/manual.md", "# 舰艇手册\nStart here\n## 备份恢复\nRead the DATA volume\n```md\n### Fake heading\n```\n## 网络\nLocal LAN", &[]).unwrap();
    let (_, found) = rpc(
        &ui,
        ALICE,
        "tools/call",
        json!({"name":"search_kb","arguments":{"project_id":"alpha","query":"如何恢复备份"}}),
    )
    .await;
    assert_eq!(found["result"]["structuredContent"]["mode"], "fts5");
    assert_eq!(
        found["result"]["structuredContent"]["hits"][0]["trail"],
        json!(["舰艇手册", "备份恢复"])
    );
    let (_, tree) = rpc(
        &ui,
        ALICE,
        "tools/call",
        json!({"name":"read_kb_tree","arguments":{"project_id":"alpha","query":"网络"}}),
    )
    .await;
    assert!(tree.to_string().contains("Local LAN"));
    assert!(!tree.to_string().contains("Fake heading"));
}

#[test]
fn six_private_classes_fail_closed() {
    let guard = Privacy::new(vec![digest("restricted-fixture")]);
    for text in [
        "/home/alex/private.txt",
        "Authorization: Bearer sample",
        "repo Restricted-Fixture",
        "personal_session transcript",
        "private logs",
        "demo/beta",
    ] {
        assert!(
            guard.check(text, &["demo/beta".into()]).is_err(),
            "class passed: {text}"
        );
    }
    assert!(
        guard
            .check("docs/knowledge/process.md explains the build", &[])
            .is_ok()
    );
}

#[tokio::test]
async fn public_skills_and_radar_inbox_have_separate_write_authority() {
    let (app, ui) = setup();
    app.publish_skill("markdown-notes", "1.2.0", "MIT", "# Markdown notes")
        .unwrap();
    assert!(
        app.publish_skill("security-research", "1.0", "MIT", "# Course")
            .is_err()
    );
    let (_, skills) = rpc(
        &ui,
        ALICE,
        "resources/read",
        json!({"uri":"vessel://skills/alpha/skills.lock"}),
    )
    .await;
    assert!(skills.to_string().contains("markdown-notes"));
    let item = json!({"items":[{"source":"trendradar","id":"story-1","title":"A public headline","summary":"Public release","url":"https://example.org/news","published_at":"2026-12-01T12:00:00Z"}]});
    assert_eq!(
        request(&ui, "/v1/radar/inbox", ALICE, Some(item.clone()))
            .await
            .0,
        403
    );
    for _ in 0..2 {
        assert_eq!(
            request(&ui, "/v1/radar/inbox", FEED, Some(item.clone()))
                .await
                .0,
            202
        );
    }
    let (_, radar) = request(&ui, "/v1/projects/alpha/radar", ALICE, None).await;
    assert_eq!(
        radar["upstream"]["ubuntu"]["feed_items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        radar["upstream"]["ubuntu"]["feed_items"][0]["title"],
        "A public headline"
    );
}

#[tokio::test]
async fn radar_drops_the_whole_entry_when_it_belongs_to_another_project() {
    let (app, ui) = setup();
    app.import_radar_snapshot(
        "alpha",
        &json!({
            "pioneers":{"dispatches":[{"project_id":"alpha","visibility":"public","repo":"demo/beta","title":"Arbitrary hidden excerpt"}]},
            "upstream":{"ubuntu":{"recent_commits":[
                {"project_id":"alpha","visibility":"public","repo":"demo/alpha","subject":"Safe subject","sha":"abc"},
                {"project_id":"beta","visibility":"public","repo":"demo/beta","subject":"Unlabeled commit details","sha":"def"}
            ],"repos":[{"project_id":"alpha","visibility":"public","name":"demo/alpha","state":"waiting-karpo","why":"Check release"}]}}
        }),
    )
    .unwrap();
    let (status, radar) = request(&ui, "/v1/projects/alpha/radar", ALICE, None).await;
    assert_eq!(status, 200);
    assert_eq!(radar["pioneers"]["dispatches"], json!([]));
    assert_eq!(
        radar["upstream"]["ubuntu"]["recent_commits"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        radar["upstream"]["ubuntu"]["repos"][0]["state"],
        "waiting-karpo"
    );
    assert!(!radar.to_string().contains("Unlabeled commit details"));
}

#[tokio::test]
async fn radar_rejected_links_and_untrusted_labels_leave_no_partial_rows() {
    let (app, ui) = setup();
    let refused = json!([
        {"project_id":"alpha","visibility":"public","title":"sentinel url","url":"http://example.com/story"},
        {"project_id":"alpha","visibility":"public","title":"sentinel link","link":false},
        {"project_id":"alpha","title":"sentinel visibility","url":"https://example.com/story"},
        {"visibility":"public","title":"sentinel project","url":"https://example.com/story"},
        {"project_id":"alpha","visibility":"private","title":"sentinel privacy"},
        {"project_id":"beta","visibility":"public","title":"sentinel foreign"}
    ]);
    app.import_radar_snapshot("alpha", &json!({
        "pioneers":{"pioneers":[{"project_id":"alpha","visibility":"public","id":"visible",
            "next_ideas":["sentinel text",{"title":"sentinel nested"},
                {"project_id":"alpha","visibility":"public","title":"sentinel nested link","link":"http://example.com/story"}]}],
            "dispatches":refused},
        "upstream":{"feed_items":refused},"ideas":refused
    })).unwrap();
    let (status, radar) = request(&ui, "/v1/projects/alpha/radar", ALICE, None).await;
    assert_eq!(status, 200);
    for rows in [&radar["pioneers"]["dispatches"], &radar["upstream"]["ubuntu"]["feed_items"], &radar["ideas"],
                 &radar["pioneers"]["pioneers"][0]["next_ideas"]] {
        assert_eq!(*rows, json!([]));
    }
    assert!(!radar.to_string().contains("sentinel"));
}
