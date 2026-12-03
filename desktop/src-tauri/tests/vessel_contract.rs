use axum::{Json, Router, extract::Request, http::StatusCode, response::IntoResponse};
use bridge_v4_desktop::{
    health::HealthSummary,
    vessel_client::{
        CallAuditReport, Catalog, DecisionKind, HandoverAnnotation, HandoverCreate,
        HandoverDecision, HandoverOp, Help, PodEvidence, PodMerge, PodReviewer, PodTask,
        VesselClient,
    },
};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

const DEVICE: &str = "bvl_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
const MEMBER: &str = "bm_fixture_only_0123456789abcdef";

#[tokio::test]
async fn authenticated_kernel_and_intel_wire_contracts() {
    let fake = Router::new().fallback(|req: Request| async move {
        let (parts, body) = req.into_parts();
        let member = parts.uri.path().starts_with("/api/vessel/pod");
        let token = if member { MEMBER } else { DEVICE };
        assert_eq!(parts.headers["authorization"], format!("Bearer {token}"));
        assert_eq!(parts.headers["x-bridge"], "1");
        match (parts.method.as_str(), parts.uri.path()) {
            ("GET", "/api/vessel/link/whoami") => {
                Json(json!({"ok":true,"who":"node","member":"alice","device":"desk"})).into_response()
            }
            ("GET", "/api/vessel/pod") => {
                if parts.uri.query() == Some("project=outside") {
                    return StatusCode::FORBIDDEN.into_response();
                }
                Json(json!({"ok":true,"project":{"project_id":"alpha"}})).into_response()
            }
            ("GET", "/v1/projects/alpha/link") => {
                assert_eq!(parts.uri.query(), Some("after=7&wait=25"));
                Json(json!([{"seq":8,"kind":"help-offered","reference":"wk-20261201-2100-abcd"}])).into_response()
            }
            ("GET", "/v1/projects/alpha/link/events") => {
                assert_eq!(parts.headers["last-event-id"], "8");
                ([("content-type","text/event-stream")], "event: vessel-link\nid: 9\ndata: [{\"seq\":9,\"kind\":\"help-returned\",\"reference\":\"wk-20261201-2100-abcd\"}]\n\n").into_response()
            }
            ("GET", "/v1/projects/outside/help") => StatusCode::FORBIDDEN.into_response(),
            ("GET", "/v1/projects/alpha/help") => {
                Json(json!([{"card_type":"vessel-help","work_id":"wk-20261201-2100-abcd",
                    "project_id":"outside","repo":"public-repo","branch":"main",
                    "goal":"Read docs","prompt":"Check docs","criteria":["pass"],"to_member":"alice","status":"offered"}])).into_response()
            }
            ("POST", path) if path.starts_with("/api/vessel/pod/") => {
                assert_eq!(parts.uri.query(), Some("project=alpha"));
                let body = axum::body::to_bytes(body, 8192).await.unwrap();
                let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
                match path {
                    "/api/vessel/pod/task" => assert_eq!(value["reviewers"][1],
                        json!({"member":"review-b","provider":"anthropic"})),
                    "/api/vessel/pod/evidence" => assert_eq!(value, json!({"type":"test", "work_id":"fixture",
                        "head_sha":"head", "command_sha256":"command", "output_sha256":"output", "exit_code":0})),
                    "/api/vessel/pod/merge" => assert_eq!(value, json!({"work_id":"fixture","head_sha":"head"})),
                    _ => panic!("unknown pod path"),
                }
                Json(json!({"ok":true})).into_response()
            }
            ("POST", "/api/vessel/fleet/report") => {
                let body = axum::body::to_bytes(body, 8192).await.unwrap();
                let object: serde_json::Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(object.as_object().unwrap().len(), 2);
                assert_eq!(object["status"], "online");
                let disks = object["disks"].as_array().unwrap();
                assert_eq!(disks.len(), 1);
                let disk = disks[0].as_object().unwrap();
                assert_eq!(disk.len(), 4);
                for key in ["used_pct", "used", "total", "free"] {
                    assert!(disk[key].is_number() || disk[key].is_null());
                }
                Json(json!({"ok":true})).into_response()
            }
            ("POST", "/mcp") => {
                let body = axum::body::to_bytes(body, 8192).await.unwrap();
                let value: Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(value["jsonrpc"], "2.0");
                let result = match value["method"].as_str().unwrap() {
                    "resources/list" => json!({"resources":[{"uri":"vessel://kb/alpha"},{"uri":"vessel://kb/outside"}]}),
                    "resources/read" => {
                        if value["params"]["uri"] != "vessel://kb/alpha" {
                            return StatusCode::FORBIDDEN.into_response();
                        }
                        json!({"contents":[{"uri":"vessel://kb/alpha","text":"{}"}]})
                    }
                    "tools/call" => {
                        if value["params"]["arguments"]["project_id"] != "alpha" {
                            return StatusCode::FORBIDDEN.into_response();
                        }
                        assert!(matches!(value["params"]["name"].as_str(), Some("search_kb" | "read_kb_tree")));
                        assert_eq!(value["params"]["arguments"], json!({"project_id":"alpha","query":"deploy","limit":8}));
                        json!({"structuredContent":{"hits":[]}})
                    }
                    other => panic!("MCP attempted a non-read operation: {other}"),
                };
                Json(json!({"jsonrpc":"2.0","id":value["id"],"result":result})).into_response()
            }
            _ => panic!("unknown fixture route {}", parts.uri),
        }
    });
    let addr = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", addr.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(addr, fake).await.unwrap() });
    assert!(VesselClient::with_intel(&origin, None, MEMBER.into(), Some(DEVICE.into())).is_err());
    assert!(VesselClient::with_intel(&origin, None, DEVICE.into(), Some(DEVICE.into())).is_err());
    assert!(
        VesselClient::new(&origin, DEVICE.into())
            .unwrap()
            .pod(Some("alpha"))
            .await
            .is_err()
    );
    let client =
        VesselClient::with_intel(&origin, None, DEVICE.into(), Some(MEMBER.into())).unwrap();
    assert_eq!(client.whoami().await.unwrap().device, "desk");
    assert_eq!(
        client.pod(Some("alpha")).await.unwrap()["project"]["project_id"],
        "alpha"
    );
    assert!(
        client
            .pod(Some("outside"))
            .await
            .unwrap_err()
            .contains("403")
    );
    assert!(
        client
            .pod(Some("replaced"))
            .await
            .unwrap_err()
            .contains("标识不匹配")
    );
    assert!(client.help("outside").await.err().unwrap().contains("403"));
    assert!(client.help("alpha").await.unwrap().is_empty());
    assert_eq!(client.poll("alpha", 7, 25).await.unwrap()[0].seq, 8);
    let mut id = 0;
    client
        .stream("alpha", 8, |batch| {
            id = batch[0].seq;
            false
        })
        .await
        .unwrap();
    assert_eq!(id, 9);
    assert_eq!(
        client.search("alpha", "deploy", false).await.unwrap(),
        json!({"hits":[]})
    );
    assert_eq!(
        client.search("alpha", "deploy", true).await.unwrap(),
        json!({"hits":[]})
    );
    assert!(
        client
            .search("outside", "deploy", false)
            .await
            .unwrap_err()
            .contains("403")
    );
    assert_eq!(
        client
            .catalog(Catalog::Resources, "alpha", "")
            .await
            .unwrap(),
        json!({"resources":[{"uri":"vessel://kb/alpha"}]})
    );
    assert_eq!(
        client.catalog(Catalog::Tree, "alpha", "").await.unwrap(),
        json!({})
    );
    assert!(
        client
            .catalog(Catalog::Tree, "outside", "")
            .await
            .unwrap_err()
            .contains("403")
    );
    let task = PodTask {
        title: "fixture".into(),
        worker: "alice".into(),
        tester: "bob".into(),
        command: vec!["check".into()],
        paths: vec!["test.txt".into()],
        max_files: 1,
        reviewers: [
            PodReviewer {
                member: "review-a".into(),
                provider: "openai".into(),
            },
            PodReviewer {
                member: "review-b".into(),
                provider: "anthropic".into(),
            },
        ],
    };
    client.pod_task("alpha", &task).await.unwrap();
    client
        .pod_evidence(
            "alpha",
            &PodEvidence::Test {
                work_id: "fixture".into(),
                head_sha: "head".into(),
                command_sha256: "command".into(),
                output_sha256: "output".into(),
                exit_code: 0,
            },
        )
        .await
        .unwrap();
    client
        .pod_merge(
            "alpha",
            &PodMerge {
                work_id: "fixture".into(),
                head_sha: "head".into(),
            },
        )
        .await
        .unwrap();
    client
        .report_health(&HealthSummary::collect())
        .await
        .unwrap();
    server.abort();
}

fn help() -> Help {
    serde_json::from_value(
        json!({"project_id":"alpha","work_id":"wk-20261201-2100-abcd",
        "repo":"public-repo","branch":"main","goal":"Read docs","prompt":"Check docs",
        "criteria":["pass"],"to_member":"alice"}),
    )
    .unwrap()
}

#[tokio::test]
async fn launch_uses_device_scope_write_header_and_identical_key_for_replay() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listen_addr(&listener));
    let card = help();
    let reply = {
        let mut value = serde_json::to_value(&card).unwrap();
        value["status"] = "accepted".into();
        value["card_type"] = "vessel-help".into();
        value
    };
    let launched = Arc::new(parking_lot::Mutex::new(None::<String>));
    let saved = launched.clone();
    let fake = Router::new().route(
        "/v1/projects/alpha/help/wk-20261201-2100-abcd/launch",
        axum::routing::post(
            move |headers: axum::http::HeaderMap, Json(body): Json<Value>| {
                let stored = launched.clone();
                let reply = reply.clone();
                async move {
                    assert_eq!(headers["x-bridge"], "1");
                    assert_eq!(headers["authorization"], format!("Bearer {DEVICE}"));
                    let key = body["launch_key"].as_str().unwrap();
                    assert_eq!(body, json!({"launch_key":key}));
                    let mut stored = stored.lock();
                    if stored.as_ref().is_some_and(|previous| previous != key) {
                        return StatusCode::CONFLICT.into_response();
                    }
                    stored.get_or_insert_with(|| key.to_owned());
                    Json(reply).into_response()
                }
            },
        ),
    );
    let task = tokio::spawn(async move { axum::serve(listener, fake).await.unwrap() });
    let client =
        VesselClient::with_intel(&origin, None, DEVICE.into(), Some(MEMBER.into())).unwrap();
    let key = "12".repeat(16);
    client.launch(&card, &key).await.unwrap();
    client.launch(&card, &key).await.unwrap();
    assert!(
        client
            .launch(&card, &"34".repeat(16))
            .await
            .unwrap_err()
            .contains("409")
    );
    assert_eq!(saved.lock().as_deref(), Some(key.as_str()));
    task.abort();
}

#[tokio::test]
async fn no_credentials_reach_a_redirected_origin_for_device_member_or_intel() {
    let sink = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let sink_url = format!("http://{}/tripwire", listen_addr(&sink));
    let hits = Arc::new(AtomicUsize::new(0));
    let tripwire = hits.clone();
    let catcher = tokio::spawn(async move {
        axum::serve(
            sink,
            Router::new().fallback(move || {
                let tripwire = tripwire.clone();
                async move {
                    tripwire.fetch_add(1, Ordering::SeqCst);
                    StatusCode::NO_CONTENT
                }
            }),
        )
        .await
        .unwrap()
    });
    let probe = bridge_v4_desktop::brain::local_client(std::time::Duration::from_secs(2)).unwrap();
    assert_eq!(probe.get(&sink_url).send().await.unwrap().status(), 204);
    let source = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listen_addr(&source));
    let redirector = tokio::spawn(async move {
        axum::serve(
            source,
            Router::new().fallback(move |req: Request| {
                let target = sink_url.clone();
                async move {
                    let token = if req.uri().path() == "/api/vessel/pod" {
                        MEMBER
                    } else {
                        DEVICE
                    };
                    assert_eq!(req.headers()["authorization"], format!("Bearer {token}"));
                    (StatusCode::TEMPORARY_REDIRECT, [("location", target)]).into_response()
                }
            }),
        )
        .await
        .unwrap()
    });
    let client =
        VesselClient::with_intel(&origin, None, DEVICE.into(), Some(MEMBER.into())).unwrap();
    assert!(client.whoami().await.err().unwrap().contains("307"));
    assert!(client.pod(Some("alpha")).await.unwrap_err().contains("307"));
    assert!(
        client
            .search("alpha", "docs", false)
            .await
            .unwrap_err()
            .contains("307")
    );
    assert!(
        client
            .launch(&help(), &"ab".repeat(16))
            .await
            .unwrap_err()
            .contains("307")
    );
    assert_eq!(
        hits.load(Ordering::SeqCst),
        1,
        "only the tripwire setup probe can reach it"
    );
    redirector.abort();
    catcher.abort();
}

fn listen_addr(socket: &tokio::net::TcpListener) -> std::net::SocketAddr {
    socket.local_addr().unwrap()
}

#[tokio::test]
async fn recall_handover_and_call_audit_wire_contracts() {
    let fake = Router::new().fallback(|req: Request| async move {
        let (parts, body) = req.into_parts();
        assert_eq!(parts.headers["x-bridge"], "1");
        let auth = parts.headers["authorization"].to_str().unwrap().to_owned();
        let work_id = "wk-20261202-1500-abcd";
        match (parts.method.as_str(), parts.uri.path()) {
            ("GET", "/v1/projects/alpha/recall/rc-0123456789abcdef") => {
                assert_eq!(auth, format!("Bearer {DEVICE}"));
                assert_eq!(parts.uri.query(), Some("offset=0&limit=16384"));
                Json(json!({
                    "id": "rc-0123456789abcdef",
                    "project_id": "alpha",
                    "kind": "kb",
                    "summary": "recalled body",
                    "content": "recalled body",
                    "offset": 0,
                    "limit": 16384,
                    "byte_len": 13,
                    "returned_bytes": 13,
                    "truncated": false,
                    "sha256": "a".repeat(64),
                    "created_at": 1700000000
                }))
                .into_response()
            }
            ("GET", "/v1/projects/outside/recall/rc-0123456789abcdef") => {
                StatusCode::FORBIDDEN.into_response()
            }
            ("GET", "/v1/projects/alpha/handovers") => {
                assert_eq!(auth, format!("Bearer {MEMBER}"));
                Json(json!({"handovers": [{"work_id": work_id, "status": "draft"}]})).into_response()
            }
            ("POST", "/v1/projects/alpha/handovers") => {
                assert!(auth == format!("Bearer {MEMBER}") || auth == format!("Bearer {DEVICE}"));
                let body = axum::body::to_bytes(body, 8192).await.unwrap();
                let value: Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(value["work_id"], work_id);
                assert_eq!(value["title"], "Review handover");
                assert_eq!(value["recall_ids"], json!(["rc-0123456789abcdef"]));
                (
                    StatusCode::CREATED,
                    Json(json!({"work_id": work_id, "status": "draft", "annotations": []})),
                )
                    .into_response()
            }
            ("GET", path) if path == format!("/v1/projects/alpha/handovers/{work_id}") => {
                Json(json!({"work_id": work_id, "status": "draft", "annotations": []}))
                    .into_response()
            }
            ("POST", path)
                if path == format!("/v1/projects/alpha/handovers/{work_id}/annotate") =>
            {
                assert_eq!(auth, format!("Bearer {MEMBER}"));
                let body = axum::body::to_bytes(body, 8192).await.unwrap();
                let value: Value = serde_json::from_slice(&body).unwrap();
                let op = value["op"].as_str().unwrap();
                assert!(matches!(op, "strike" | "comment" | "insert"));
                if op == "insert" {
                    assert_eq!(value["line_start"], value["line_end"]);
                } else {
                    assert_eq!(value["line_start"], 2);
                    assert_eq!(value["line_end"], 3);
                }
                (
                    StatusCode::CREATED,
                    Json(json!({"work_id": work_id, "status": "in_review", "annotations": [{"id": "ann-1", "op": op}]})),
                )
                    .into_response()
            }
            ("POST", path) if path == format!("/v1/projects/alpha/handovers/{work_id}/decide") => {
                assert_eq!(auth, format!("Bearer {MEMBER}"));
                let body = axum::body::to_bytes(body, 8192).await.unwrap();
                let value: Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(
                    value["decisions"],
                    json!([{"id": "ann-1", "decision": "accepted"}])
                );
                Json(json!({"work_id": work_id, "status": "in_review"})).into_response()
            }
            ("POST", path)
                if path == format!("/v1/projects/alpha/handovers/{work_id}/finalize") =>
            {
                assert_eq!(auth, format!("Bearer {MEMBER}"));
                let body = axum::body::to_bytes(body, 8192).await.unwrap();
                let value: Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(value, json!({}));
                Json(json!({"work_id": work_id, "status": "finalized", "final_sha256": "a".repeat(64)}))
                    .into_response()
            }
            ("GET", "/v1/projects/alpha/audit/calls") => {
                assert_eq!(auth, format!("Bearer {DEVICE}"));
                assert_eq!(
                    parts.uri.query(),
                    Some("limit=50&work_id=wk-20261202-1500-abcd")
                );
                Json(json!({"project_id": "alpha", "work_id": work_id, "calls": [{"action": "clean_execute", "verdict": "allow"}]}))
                    .into_response()
            }
            ("POST", "/v1/projects/alpha/audit/calls") => {
                assert_eq!(auth, format!("Bearer {DEVICE}"));
                let body = axum::body::to_bytes(body, 8192).await.unwrap();
                let value: Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(value["surface"], "clean");
                assert_eq!(value["verdict"], "allow");
                (
                    StatusCode::CREATED,
                    Json(json!({
                        "id": 1,
                        "ts": 1700000000,
                        "work_id": work_id,
                        "project_id": "alpha",
                        "actor": "alice",
                        "surface": "clean",
                        "action": "clean_execute",
                        "target": "offer:card-01",
                        "risk_flags": ["user_confirmed"],
                        "verdict": "allow",
                        "detail": "moved 11 files"
                    })),
                )
                    .into_response()
            }
            _ => panic!("unexpected route {} {}", parts.method, parts.uri),
        }
    });

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listen_addr(&listener));
    let server = tokio::spawn(async move { axum::serve(listener, fake).await.unwrap() });

    let device_only = VesselClient::new(&origin, DEVICE.into()).unwrap();
    let client =
        VesselClient::with_intel(&origin, None, DEVICE.into(), Some(MEMBER.into())).unwrap();
    let work_id = "wk-20261202-1500-abcd";

    // Recall contract & client-side path traversal defense
    let recalled = client
        .recall("alpha", "rc-0123456789abcdef", 0, 16_384)
        .await
        .unwrap();
    assert_eq!(recalled["content"], "recalled body");
    assert!(
        client
            .recall("outside", "rc-0123456789abcdef", 0, 1024)
            .await
            .unwrap_err()
            .contains("403")
    );
    assert!(client.recall("alpha", "../etc", 0, 1024).await.is_err());

    // Batonbox 3-action handover contract
    assert!(
        serde_json::from_value::<HandoverAnnotation>(json!({
            "op": "rewrite",
            "line_start": 1,
            "line_end": 2,
            "text": "nope"
        }))
        .is_err()
    );
    let created = client
        .handover_create(
            "alpha",
            &HandoverCreate {
                work_id: work_id.into(),
                title: "Review handover".into(),
                source_markdown: "line 1\nline 2\nline 3".into(),
                recall_ids: Some(vec!["rc-0123456789abcdef".into()]),
            },
        )
        .await
        .unwrap();
    assert_eq!(created["status"], "draft");
    assert_eq!(
        client.handover_list("alpha").await.unwrap()["handovers"][0]["work_id"],
        work_id
    );
    assert_eq!(
        client.handover_get("alpha", work_id).await.unwrap()["work_id"],
        work_id
    );
    // Write actions require bm_ member token
    assert!(
        device_only
            .handover_annotate(
                "alpha",
                work_id,
                &HandoverAnnotation {
                    op: HandoverOp::Comment,
                    line_start: 2,
                    line_end: 3,
                    text: Some("检查边界".into()),
                }
            )
            .await
            .is_err()
    );
    for (op, start, end, text) in [
        (HandoverOp::Strike, 2, 3, None),
        (HandoverOp::Comment, 2, 3, Some("检查边界".into())),
        (HandoverOp::Insert, 0, 0, Some("顶部补充说明".into())),
        (HandoverOp::Insert, 2, 2, Some("补充回归测试".into())),
    ] {
        let annotated = client
            .handover_annotate(
                "alpha",
                work_id,
                &HandoverAnnotation {
                    op,
                    line_start: start,
                    line_end: end,
                    text,
                },
            )
            .await
            .unwrap();
        assert_eq!(annotated["work_id"], work_id);
    }
    let decided = client
        .handover_decide(
            "alpha",
            work_id,
            &[HandoverDecision {
                id: "ann-1".into(),
                decision: DecisionKind::Accepted,
            }],
        )
        .await
        .unwrap();
    assert_eq!(decided["work_id"], work_id);
    let finalized = client.handover_finalize("alpha", work_id).await.unwrap();
    assert_eq!(finalized["status"], "finalized");

    // Calls timeline & call audit report
    let timeline = client
        .calls_timeline("alpha", Some(work_id), Some(50))
        .await
        .unwrap();
    assert_eq!(timeline["calls"][0]["action"], "clean_execute");
    let reported = client
        .report_call_audit(
            "alpha",
            &CallAuditReport {
                work_id: Some(work_id.into()),
                surface: "clean".into(),
                action: "clean_execute".into(),
                target: "offer:card-01".into(),
                risk_flags: vec!["user_confirmed".into()],
                verdict: "allow".into(),
                detail: "moved 11 files".into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(reported["surface"], "clean");
    // Rejects secret markers and forged server surfaces in audit report
    assert!(
        client
            .report_call_audit(
                "alpha",
                &CallAuditReport {
                    work_id: None,
                    surface: "git_gate".into(),
                    action: "git_push".into(),
                    target: "refs/heads/main".into(),
                    risk_flags: vec![],
                    verdict: "allow".into(),
                    detail: "forged".into(),
                },
            )
            .await
            .is_err()
    );
    assert!(
        client
            .report_call_audit(
                "alpha",
                &CallAuditReport {
                    work_id: None,
                    surface: "clean".into(),
                    action: "clean_execute".into(),
                    target: "/home/me/.ssh/id_ed25519".into(),
                    risk_flags: vec![],
                    verdict: "block".into(),
                    detail: "blocked".into(),
                },
            )
            .await
            .is_err()
    );

    server.abort();
}
