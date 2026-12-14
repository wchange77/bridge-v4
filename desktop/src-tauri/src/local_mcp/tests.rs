use super::*;
use crate::{
    local_clean::Cleaner,
    loopback::Loopback,
    terminal::Terminals,
    vessel::{Connect, Project},
};
use axum::routing::get;
use std::{net::Ipv4Addr, path::Path, process::Command as StdCommand, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn init_test_repo(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    let run = |args: &[&str]| {
        let out = StdCommand::new("git")
            .current_dir(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {:?} failed: {:?}", args, out);
    };
    run(&["init", "-b", "main"]);
    run(&["config", "user.email", "fixture@example.test"]);
    run(&["config", "user.name", "Fixture"]);
    std::fs::write(dir.join("README.md"), "hello\n").unwrap();
    std::fs::write(
        dir.join("package.json"),
        r#"{"name":"fixture","scripts":{"test":"true"}}"#,
    )
    .unwrap();
    run(&["add", "."]);
    run(&["commit", "-m", "init"]);
}

async fn send_raw(
    address: &str,
    method: &str,
    path: &str,
    host: &str,
    content_type: &str,
    extra_headers: &str,
    body: &str,
) -> (u16, String) {
    let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n{extra_headers}\r\n{body}",
        body.len()
    );
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut bytes = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut bytes))
        .await
        .unwrap();
    let raw = String::from_utf8(bytes).unwrap();
    // 超限请求只看请求头就返回。macOS 可在完整 413 后因请求体未读完而重置连接。
    if let Err(error) = read {
        assert_eq!(error.kind(), std::io::ErrorKind::ConnectionReset);
        assert!(body.len() > MAX_MCP_REQUEST_BYTES && raw.starts_with("HTTP/1.1 413 "));
        let (headers, response) = raw.split_once("\r\n\r\n").unwrap();
        assert!(headers.lines().any(|h| h.eq_ignore_ascii_case("content-length: 0")));
        assert!(response.is_empty());
    }
    let status = raw
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);
    let body = raw
        .split_once("\r\n\r\n")
        .map(|(_, b)| b.to_owned())
        .unwrap_or_default();
    (status, body)
}

async fn send_http(
    address: &str,
    host: &str,
    extra_headers: &str,
    body: &str,
) -> (u16, String) {
    send_raw(address, "POST", "/mcp", host, "application/json", extra_headers, body).await
}

#[tokio::test]
async fn local_mcp_enforces_loopback_auth_origin_size_and_serves_safe_tools() {
    let tmp = tempfile::tempdir().unwrap();
    let workspace = tmp.path().join("workspace");
    let authorized_repo = workspace.join("sample-app");
    let sibling_repo = workspace.join("sibling-other");
    let private_repo = workspace.join("private-secret").join("nested-app");
    init_test_repo(&authorized_repo);
    init_test_repo(&sibling_repo);
    init_test_repo(&private_repo);
    std::fs::write(authorized_repo.join("README.md"), "hello\nworld\n").unwrap();
    std::fs::write(sibling_repo.join("README.md"), "hello\nsibling\n").unwrap();

    // Minimal fake Vessel server so `vessel.connect` registers `authorized_repo` as a Vessel-authorized project.
    let vessel_listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let vessel_origin = format!("http://{}", vessel_listener.local_addr().unwrap());
    let vessel_app = Router::new()
        .route(
            "/api/vessel/link/whoami",
            get(|| async {
                Json(json!({
                    "ok": true,
                    "who": "node",
                    "member": "fixture",
                    "device": "desk"
                }))
            }),
        )
        .route("/api/vessel/join-info", get(|| async {
            Json(json!({"projects":[{"project_id":"new-project","repo":"source"}]}))
        }))
        .fallback(get(|| async { Json(json!([])) }));
    let vessel_server = tokio::spawn(async move {
        let _ = axum::serve(vessel_listener, vessel_app).await;
    });

    let server = Loopback::bind().unwrap();
    let info = server.info.clone();
    assert!(info.address.starts_with(&format!("{}:", Ipv4Addr::LOCALHOST)));

    let terminals = Arc::new(Terminals::new(|_| {}));
    let desk = Arc::new(
        Desk::open(
            tmp.path().join("state"),
            &tmp.path().join("prison"),
            terminals.clone(),
            info.address.clone(),
            |_| {},
        )
        .unwrap(),
    );
    let vessel = Arc::new(Vessel::open(&tmp.path().join("state")));
    let cleaner = Arc::new(Cleaner::open(tmp.path().join("state")).unwrap());
    vessel
        .connect(
            Connect {
                endpoint: vessel_origin,
                intel_endpoint: None,
                fallback: None,
                token: format!("bvl_{}", "A".repeat(43)),
                member_token: None,
                clean_signing_key: None,
                projects: vec![Project {
                    project_id: "sample".into(),
                    repo: "org/sample-app".into(),
                    path: Some(authorized_repo.clone()),
                }],
                local_llm_url: None,
                local_llm_model: None,
            },
            cleaner,
            |_| {},
        )
        .await
        .unwrap();

    let guard = Arc::new(LocalGuard::open(&tmp.path().join("state")).unwrap());
    let mcp = router(LocalMcpState {
        info: info.clone(),
        desk,
        vessel: vessel.clone(),
        guard: guard.clone(),
        extra_roots: vec![workspace.clone()],
        on_dirty: Arc::new(|| {}),
    });
    let task = tokio::spawn(server.serve_with(terminals, mcp, |_| {}));

    let auth = format!("Authorization: Bearer {}\r\n", info.token);
    let init_body =
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}"#;

    // 1. Auth happens BEFORE JSON/Content-Type parsing, plus Host/Origin/32 KiB gates
    let (status, _) = send_raw(
        &info.address,
        "POST",
        "/mcp",
        &info.address,
        "text/plain",
        "",
        "not-json{",
    )
    .await;
    assert_eq!(status, 401, "unauthenticated malformed body must return 401 before JSON parse");
    let (status, _) = send_http(&info.address, &info.address, "", init_body).await;
    assert_eq!(status, 401);
    let (status, _) = send_http(
        &info.address,
        &info.address,
        "Authorization: Bearer wrong\r\n",
        init_body,
    )
    .await;
    assert_eq!(status, 401);
    let (status, _) = send_http(&info.address, "evil.example", &auth, init_body).await;
    assert_eq!(status, 403);
    let (status, _) = send_http(
        &info.address,
        &info.address,
        &format!("Origin: http://evil.example\r\n{auth}"),
        init_body,
    )
    .await;
    assert_eq!(status, 403);
    let huge = format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"ping","params":{{"pad":"{}"}}}}"#,
        "x".repeat(MAX_MCP_REQUEST_BYTES + 16)
    );
    let (status, _) = send_http(&info.address, &info.address, &auth, &huge).await;
    assert_eq!(status, 413);

    // 2. initialize + ping + tools/list
    let (status, body) = send_http(&info.address, &info.address, &auth, init_body).await;
    assert_eq!(status, 200, "{body}");
    let init_json: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(init_json["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(init_json["result"]["serverInfo"]["name"], "bridge-desktop-local");

    let (status, body) = send_http(
        &info.address,
        &info.address,
        &auth,
        r#"{"jsonrpc":"2.0","id":2,"method":"ping","params":{}}"#,
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["result"], json!({}));

    let (status, body) = send_http(
        &info.address,
        &info.address,
        &auth,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/list","params":{}}"#,
    )
    .await;
    assert_eq!(status, 200);
    let tools_json: Value = serde_json::from_str(&body).unwrap();
    let names: Vec<&str> = tools_json["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    let mut expected = vec![
            "desktop_status",
            "list_local_repos",
            "get_local_diff",
            "explain_local_diff",
            "run_local_verify",
            "list_pending_cards",
            "start_orca_worktree",
        ];
    if !cfg!(target_os = "macos") {
        expected.push("list_vessel_projects");
        let mut bad = info.clone();
        bad.token.clear();
        assert!(super::query_projects(&bad).await.is_err());
        bad = info.clone();
        bad.address = format!("{}:1", Ipv4Addr::UNSPECIFIED);
        assert!(super::query_projects(&bad).await.is_err());
        assert_eq!(super::query_projects(&info).await.unwrap(),
            json!({"projects":[{"project_id":"new-project","repo":"source"}]}));
        let invalid = r#"{"jsonrpc":"2.0","id":41,"method":"tools/call","params":{"name":"list_vessel_projects","arguments":{"project":"other"}}}"#;
        let (_, body) = send_http(&info.address, &info.address, &auth, invalid).await;
        assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["error"]["code"], -32602);
    }
    assert_eq!(names, expected);

    // 3. list_local_repos MUST reject caller-supplied extra_roots and hide private-* ancestors
    let extra_roots_req = json!({
        "jsonrpc": "2.0",
        "id": 40,
        "method": "tools/call",
        "params": { "name": "list_local_repos", "arguments": { "extra_roots": [private_repo.to_string_lossy()] } }
    })
    .to_string();
    let (status, body) = send_http(&info.address, &info.address, &auth, &extra_roots_req).await;
    assert_eq!(status, 200);
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["error"]["code"], -32602);

    let (status, body) = send_http(
        &info.address,
        &info.address,
        &auth,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"list_local_repos","arguments":{}}}"#,
    )
    .await;
    assert_eq!(status, 200);
    let repos_val: Value = serde_json::from_str(&body).unwrap();
    let discovered = repos_val["result"]["structuredContent"]["repos"]
        .as_array()
        .unwrap();
    assert!(discovered
        .iter()
        .any(|r| r["name"] == "sample-app" && r["branch"] == "main" && r["suite"] == "npm"));
    assert!(
        !discovered.iter().any(|r| r["name"] == "nested-app"),
        "private-secret ancestor must be filtered out"
    );

    // 4. Vessel-authorized repo succeeds on read-only diff/explain
    let auth_repo_str = authorized_repo
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let diff_req = json!({
        "jsonrpc": "2.0",
        "id": 5,
        "method": "tools/call",
        "params": { "name": "get_local_diff", "arguments": { "repo": auth_repo_str, "max_lines": 50 } }
    })
    .to_string();
    let (status, body) = send_http(&info.address, &info.address, &auth, &diff_req).await;
    assert_eq!(status, 200, "{body}");
    let diff_val: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(diff_val["result"]["isError"], false);
    assert_eq!(diff_val["result"]["structuredContent"]["summary"]["files"], 1);

    let explain_req = json!({
        "jsonrpc": "2.0",
        "id": 6,
        "method": "tools/call",
        "params": { "name": "explain_local_diff", "arguments": { "repo": auth_repo_str } }
    })
    .to_string();
    let (status, body) = send_http(&info.address, &info.address, &auth, &explain_req).await;
    assert_eq!(status, 200, "{body}");
    let explain_val: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(explain_val["result"]["isError"], false);
    assert_eq!(explain_val["result"]["structuredContent"]["files"], 1);

    let (status, body) = send_http(
        &info.address,
        &info.address,
        &auth,
        r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"list_pending_cards","arguments":{}}}"#,
    )
    .await;
    assert_eq!(status, 200);
    let cards_val: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(cards_val["result"]["structuredContent"]["requires_human_confirm"], true);

    // 5. Cross-project sibling repo & private-* paths MUST be blocked (403 for diff/explain/private, 409 -32009 for verify/worktree)
    let sibling_str = sibling_repo
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let private_str = private_repo
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .into_owned();

    for (tool, target) in [
        ("get_local_diff", sibling_str.as_str()),
        ("explain_local_diff", sibling_str.as_str()),
        ("get_local_diff", private_str.as_str()),
        ("get_local_diff", "/etc"),
        ("run_local_verify", private_str.as_str()),
        ("start_orca_worktree", private_str.as_str()),
    ] {
        let req = json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "tools/call",
            "params": { "name": tool, "arguments": { "repo": target } }
        })
        .to_string();
        let (status, body) = send_http(&info.address, &info.address, &auth, &req).await;
        assert_eq!(status, 403, "{tool}({target}): {body}");
        assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["error"]["code"], -32003);
    }

    // Unisolated bare repo verify (even authorized) and cross-project worktree start MUST return 409 -32009 needs_confirm
    for (tool, target) in [
        ("run_local_verify", sibling_str.as_str()),
        ("run_local_verify", auth_repo_str.as_str()),
        ("start_orca_worktree", sibling_str.as_str()),
    ] {
        let req = json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "tools/call",
            "params": { "name": tool, "arguments": { "repo": target } }
        })
        .to_string();
        let (status, body) = send_http(&info.address, &info.address, &auth, &req).await;
        assert_eq!(status, 409, "{tool}({target}): {body}");
        let err_val: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(err_val["error"]["code"], -32009);
        assert_eq!(err_val["error"]["data"]["needs_confirm"], true);
    }

    // 6. High-risk / destructive tools MUST NEVER execute and MUST return 409 -32009 + needs_confirm: true
    for dangerous in [
        "clean_execute",
        "approve_gold_card",
        "hand_back",
        "handover_create",
        "handover_annotate",
        "handover_decide",
        "handover_finalize",
        "pod_merge",
        "git_push",
        "write_file",
        "delete_files",
        "accept_help",
    ] {
        let req = json!({
            "jsonrpc": "2.0",
            "id": 99,
            "method": "tools/call",
            "params": { "name": dangerous, "arguments": {} }
        })
        .to_string();
        let (status, body) = send_http(&info.address, &info.address, &auth, &req).await;
        assert_eq!(status, 409, "{dangerous}: {body}");
        let err_val: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(err_val["error"]["code"], -32009, "{dangerous}");
        assert_eq!(err_val["error"]["data"]["needs_confirm"], true, "{dangerous}");
    }

    // Overlong high-risk tool name is safely truncated in audit & error payload
    let long_danger = format!("delete_{}", "z".repeat(200));
    let long_req = json!({
        "jsonrpc": "2.0",
        "id": 100,
        "method": "tools/call",
        "params": { "name": long_danger, "arguments": {} }
    })
    .to_string();
    let (status, body) = send_http(&info.address, &info.address, &auth, &long_req).await;
    assert_eq!(status, 409);
    let long_val: Value = serde_json::from_str(&body).unwrap();
    assert!(long_val["error"]["data"]["tool"].as_str().unwrap().len() <= MAX_AUDIT_TOOL_CHARS);

    // /api/health stays served on its own permit pool independently of /mcp
    let (health_status, _) = send_raw(
        &info.address,
        "GET",
        "/api/health",
        &info.address,
        "application/json",
        &auth,
        "",
    )
    .await;
    assert_eq!(health_status, 200);

    // Audit trail recorded blocked attempts without ever containing the Bearer token
    let timeline = guard.timeline(None, 80);
    assert!(timeline
        .iter()
        .any(|ev| ev.surface == "local_mcp" && ev.verdict == "confirm" && ev.action == "clean_execute"));
    assert!(timeline
        .iter()
        .all(|ev| !ev.detail.contains(&info.token) && !ev.action.contains(&info.token)));

    vessel.disconnect();
    vessel_server.abort();
    task.abort();
}

#[tokio::test]
async fn mcp_concurrency_limit_never_starves_emergency_terminate() {
    use tokio::sync::{Barrier, Notify};

    let server = Loopback::bind().unwrap();
    let info = server.info.clone();
    let terminals = Arc::new(Terminals::new(|_| {}));

    let entered = Arc::new(Barrier::new(loopback::MAX_MCP_IN_FLIGHT + 1));
    let release = Arc::new(Notify::new());
    let entered_route = entered.clone();
    let release_route = release.clone();
    let slow_mcp = Router::new().route(
        "/mcp",
        post(move || {
            let entered = entered_route.clone();
            let release = release_route.clone();
            async move {
                entered.wait().await;
                release.notified().await;
                StatusCode::OK
            }
        }),
    );

    let stopped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stopped_flag = stopped.clone();
    let task = tokio::spawn(server.serve_with(terminals, slow_mcp, move |_| {
        stopped_flag.store(true, std::sync::atomic::Ordering::SeqCst);
    }));

    let auth = format!("Authorization: Bearer {}\r\n", info.token);
    let mut holders = Vec::new();
    for _ in 0..loopback::MAX_MCP_IN_FLIGHT {
        let addr = info.address.clone();
        let auth_clone = auth.clone();
        holders.push(tokio::spawn(async move {
            send_http(&addr, &addr, &auth_clone, "{}").await
        }));
    }
    // Wait until all MAX_MCP_IN_FLIGHT /mcp slots are occupied
    tokio::time::timeout(Duration::from_secs(5), entered.wait())
        .await
        .unwrap();

    // 5th /mcp request MUST hit 429 on the MCP pool
    let (mcp_overflow, _) = send_http(&info.address, &info.address, &auth, "{}").await;
    assert_eq!(mcp_overflow, 429);

    // Emergency /api/terminate MUST STILL succeed on its independent pool!
    let (term_status, _) = send_raw(
        &info.address,
        "POST",
        "/api/terminate",
        &info.address,
        "application/json",
        &auth,
        "{}",
    )
    .await;
    assert_eq!(term_status, 204);
    assert!(stopped.load(std::sync::atomic::Ordering::SeqCst));

    release.notify_waiters();
    for handle in holders {
        let (code, _) = handle.await.unwrap();
        assert_eq!(code, 200);
    }
    task.abort();
}
