use super::*;
use crate::{Database, EmbeddedAccess, Privacy, Project, router};
use axum::{body::Body, http::Request};
use http_body_util::BodyExt;
use std::sync::{Arc, atomic::{AtomicBool, Ordering}};
use tower::ServiceExt;

struct Fixture(AtomicBool);

impl EmbeddedAccess for Fixture {
    fn authenticate(&self, _: &HeaderMap) -> Result<Identity> { Ok(Identity::Member("fixture".into())) }
    fn project(&self, _: &str) -> Option<Project> {
        Some(Project { public_engineering: true, allow_deepseek: false, repos: vec![], aliases: vec![] })
    }
    fn permits(&self, _: &str, project: &str, _: Permission) -> bool { project != "denied" }
    fn projects(&self) -> Vec<String> {
        let mut rows = ["zeta", "alpha", "denied", "alpha"];
        if self.0.fetch_xor(true, Ordering::Relaxed) { rows.reverse(); }
        rows.map(str::to_owned).to_vec()
    }
    fn members(&self, _: &str) -> Vec<String> { vec!["fixture".into()] }
    fn other_project_labels(&self, _: Option<&str>) -> Result<Vec<String>> { Ok(vec![]) }
}

#[tokio::test]
async fn resources_list_bytes_ignore_provider_iteration_order() {
    let app = App::with_embedded_policy(Database::memory().unwrap(), Arc::new(Fixture(AtomicBool::new(false))),
        Privacy::new(vec![]), vec![], None).unwrap();
    let service = router(app);
    let mut first = None;
    for _ in 0..16 {
        let request = Request::post("/mcp").header("content-type", "application/json").body(Body::from(
            r#"{"jsonrpc":"2.0","id":71,"method":"resources/list","params":{}}"#)).unwrap();
        let response = service.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), 200);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        let resources = value["result"]["resources"].as_array().unwrap();
        assert_eq!(resources.len(), 10);
        assert_eq!(resources[0]["uri"], "vessel://kb/alpha");
        assert_eq!(resources[1]["uri"], "vessel://kb-docs/alpha");
        assert_eq!(resources[5]["uri"], "vessel://kb/zeta");
        assert_eq!(&bytes, first.get_or_insert_with(|| bytes.clone()));
    }
}

#[tokio::test]
async fn mcp_link_confirm_uses_same_member_confirm_token_and_keeps_jsonrpc_envelope() {
    let alice_bm = concat!("bm_", "mcp_fixture_alice_member_0123456789abcd");
    let alice_bvl = concat!("bvl_", "mcp_fixture_alice_link_0123456789abcde");
    let bob_bm = concat!("bm_", "mcp_fixture_bob_member_0123456789abcdef");
    let cfg: crate::AccessConfig = serde_json::from_value(json!({
        "projects": { "alpha": { "public_engineering": true, "repos": ["demo/alpha"] } },
        "grants": { "alice": { "alpha": "write" }, "bob": { "alpha": "read" } },
        "tokens": [
            { "kind": "member", "member": "alice", "sha256": crate::digest(alice_bm) },
            { "kind": "link", "member": "alice", "sha256": crate::digest(alice_bvl) },
            { "kind": "member", "member": "bob", "sha256": crate::digest(bob_bm) }
        ]
    }))
    .unwrap();
    let app = App::new(Database::memory().unwrap(), cfg, crate::Outbound::default()).unwrap();
    app.index_markdown("alpha", "docs/note.md", "# Note\nHello", &[])
        .unwrap();
    let service = router(app);

    let call_kb = |extra: &[(&str, &str)]| {
        let service = service.clone();
        let extra: Vec<(String, String)> = extra.iter().map(|(k, v)| ((*k).into(), (*v).into())).collect();
        async move {
            let mut req = Request::post("/mcp")
                .header("authorization", format!("Bearer {alice_bvl}"))
                .header("content-type", "application/json");
            for (k, v) in &extra {
                req = req.header(k.as_str(), v.as_str());
            }
            let resp = service
                .oneshot(
                    req.body(Body::from(
                        json!({
                            "jsonrpc": "2.0",
                            "id": 9,
                            "method": "tools/call",
                            "params": {"name": "search_kb", "arguments": {"project_id": "alpha", "query": "Note"}}
                        })
                        .to_string(),
                    ))
                    .unwrap(),
                )
                .await
                .unwrap();
            let code = resp.status().as_u16();
            let bytes = resp.into_body().collect().await.unwrap().to_bytes();
            (code, serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null))
        }
    };

    for _ in 0..(guard::BURST_READ_COUNT - 1) {
        assert_eq!(call_kb(&[]).await.0, 200);
    }
    // BURST_READ_COUNT-th read triggers rapid_burst_enumeration 409 with JSON-RPC error.data envelope.
    let (code, body) = call_kb(&[("x-bridge-confirm", "1")]).await;
    assert_eq!(code, 409);
    assert_eq!(body["error"]["code"], -32009);
    assert_eq!(body["error"]["data"]["needs_confirm"], true);

    // Wrong member confirm token -> 403.
    assert_eq!(
        call_kb(&[("x-bridge-confirm", "1"), ("x-bridge-confirm-token", bob_bm)])
            .await
            .0,
        403
    );
    // Valid same-member bm_ confirm token -> 200.
    assert_eq!(
        call_kb(&[("x-bridge-confirm", "1"), ("x-bridge-confirm-token", alice_bm)])
            .await
            .0,
        200
    );
}

const T_ALICE_BM: &str = concat!("bm_", "mcp_suite_alice_member_0123456789abc");
const T_ALICE_BVL: &str = concat!("bvl_", "mcp_suite_alice_link_0123456789abcd");
const T_BOB_BM: &str = concat!("bm_", "mcp_suite_bob_member_0123456789abcde");
const T_BOB_BVL: &str = concat!("bvl_", "mcp_suite_bob_link_0123456789abcdef");
const T_CAROL_BM: &str = concat!("bm_", "mcp_suite_carol_member_0123456789abc");
const T_DAVE_READ_BM: &str = concat!("bm_", "mcp_suite_dave_read_0123456789abcdef");
const T_DAVE_READ_BVL: &str = concat!("bvl_", "mcp_suite_dave_link_0123456789abcde");
const T_RADAR: &str = concat!("brf_", "mcp_suite_radar_feeder_0123456789ab");

struct SuiteVerifier;

impl crate::ProofVerifier for SuiteVerifier {
    fn verify(&self, scope: &crate::ProofScope<'_>, proof: &Proof) -> Result<()> {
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

fn suite_app(with_verifier: bool) -> (App, Router) {
    let cfg: crate::AccessConfig = serde_json::from_value(json!({
        "projects": {
            "alpha": { "public_engineering": true, "repos": ["demo/alpha"] },
            "beta": { "public_engineering": true, "repos": ["demo/beta"] },
            "gamma": { "public_engineering": true, "repos": ["demo/gamma"] }
        },
        "grants": {
            "alice": { "alpha": "write", "gamma": "read" },
            "bob": { "alpha": "write", "beta": "write" },
            "carol": { "beta": "write" },
            "dave": { "alpha": "read" }
        },
        "tokens": [
            { "kind": "member", "member": "alice", "sha256": crate::digest(T_ALICE_BM) },
            { "kind": "link", "member": "alice", "sha256": crate::digest(T_ALICE_BVL) },
            { "kind": "member", "member": "bob", "sha256": crate::digest(T_BOB_BM) },
            { "kind": "link", "member": "bob", "sha256": crate::digest(T_BOB_BVL) },
            { "kind": "member", "member": "carol", "sha256": crate::digest(T_CAROL_BM) },
            { "kind": "member", "member": "dave", "sha256": crate::digest(T_DAVE_READ_BM) },
            { "kind": "link", "member": "dave", "sha256": crate::digest(T_DAVE_READ_BVL) },
            { "kind": "radar", "sha256": crate::digest(T_RADAR) }
        ],
        "private_fingerprints": [crate::digest("secret-lab-fp")]
    }))
    .unwrap();
    let mut app = App::new(Database::memory().unwrap(), cfg, crate::Outbound::default()).unwrap();
    if with_verifier {
        app = app.with_proof_verifier(Arc::new(SuiteVerifier)).unwrap();
    }
    app.index_markdown("alpha", "docs/guide.md", "# Guide\nAlpha beacon runbook.", &[])
        .unwrap();
    let service = router(app.clone());
    (app, service)
}

async fn mcp_rpc(
    service: &Router,
    token: &str,
    method: &str,
    params: Value,
    extra: &[(&str, &str)],
) -> (u16, Value) {
    let mut req = Request::post("/mcp")
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json");
    for (k, v) in extra {
        req = req.header(*k, *v);
    }
    let resp = service
        .clone()
        .oneshot(
            req.body(Body::from(
                json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string(),
            ))
            .unwrap(),
        )
        .await
        .unwrap();
    let code = resp.status().as_u16();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (code, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn mcp_tool(
    service: &Router,
    token: &str,
    name: &str,
    arguments: Value,
    extra: &[(&str, &str)],
) -> (u16, Value) {
    mcp_rpc(
        service,
        token,
        "tools/call",
        json!({"name": name, "arguments": arguments}),
        extra,
    )
    .await
}

async fn http_api(
    service: &Router,
    method: &str,
    path: &str,
    token: &str,
    body: Option<Value>,
) -> (u16, Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json");
    if method != "GET" {
        req = req.header("x-bridge", "1");
    }
    let resp = service
        .clone()
        .oneshot(
            req.body(body.map_or_else(Body::empty, |v| Body::from(v.to_string())))
                .unwrap(),
        )
        .await
        .unwrap();
    let code = resp.status().as_u16();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (code, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn sample_proof(head_char: &str, summary: &str) -> Value {
    json!({
        "base_sha": "a".repeat(40),
        "head_sha": head_char.repeat(40),
        "test_exit_code": 0,
        "diff_stat": [{"path": "src/beacon.rs", "insertions": 6, "deletions": 2}],
        "review": "pass",
        "summary": summary
    })
}

fn audit_rows_for(app: &App, actor: &str) -> Vec<(String, String, String, String, String)> {
    let db = app.0.database.lock().unwrap();
    let mut stmt = db
        .prepare(
            "SELECT project_id, action, verdict, risk_flags, detail
             FROM call_audit WHERE actor=?1 ORDER BY id ASC",
        )
        .unwrap();
    stmt.query_map([actor], |row| {
        Ok((
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
        ))
    })
    .unwrap()
    .collect::<rusqlite::Result<Vec<_>>>()
    .unwrap()
}

#[tokio::test]
async fn tools_list_exposes_strict_schemas_and_keeps_legacy_compatibility() {
    let (app, service) = suite_app(true);
    // Radar feeder (no member identity) must be rejected with 403.
    assert_eq!(mcp_rpc(&service, T_RADAR, "tools/list", json!({}), &[]).await.0, 403);

    let (code, body) = mcp_rpc(&service, T_ALICE_BVL, "tools/list", json!({}), &[]).await;
    assert_eq!(code, 200);
    let list = body["result"]["tools"].as_array().unwrap();
    let expected_readonly = [
        "search_kb",
        "read_kb_tree",
        "recall",
        "list_projects",
        "list_help_cards",
        "get_help_card",
        "list_handovers",
        "get_handover",
        "list_audit_calls",
    ];
    let expected_write = [
        "submit_help_evidence",
        "create_handover",
        "annotate_handover",
        "post_pod_message",
    ];
    assert_eq!(list.len(), expected_readonly.len() + expected_write.len());
    for tool in list {
        let name = tool["name"].as_str().unwrap();
        assert_eq!(
            tool["inputSchema"]["additionalProperties"], false,
            "tool {name} must forbid additionalProperties"
        );
        if expected_readonly.contains(&name) {
            assert_eq!(tool["annotations"]["readOnlyHint"], true, "{name} must be readonly");
        } else {
            assert!(expected_write.contains(&name), "unexpected tool {name}");
            assert_eq!(tool["annotations"]["readOnlyHint"], false, "{name} must not be readonly");
            assert_eq!(tool["annotations"]["destructiveHint"], false, "{name} must not be destructive");
        }
    }
    // Unknown tool must return 400 (-32602) and record audit row.
    let (code, err) = mcp_tool(&service, T_ALICE_BVL, "finalize_handover", json!({"project_id": "alpha"}), &[]).await;
    assert_eq!(code, 400);
    assert_eq!(err["error"]["code"], -32602);
    assert!(audit_rows_for(&app, "alice").iter().any(|(_, a, v, _, d)| {
        a == "tools/call:unknown" && v == "block" && d == "unknown_tool"
    }));
}

#[tokio::test]
async fn list_projects_hides_unauthorized_and_private_projects_and_avoids_false_cross_project() {
    let (app, service) = suite_app(true);
    // Omitted arguments & null arguments both work.
    let (code, body) = mcp_rpc(&service, T_ALICE_BVL, "tools/call", json!({"name": "list_projects"}), &[]).await;
    assert_eq!(code, 200);
    let projects = body["result"]["structuredContent"]["projects"].as_array().unwrap();
    assert_eq!(projects.len(), 2);
    assert_eq!(projects[0]["project_id"], "alpha");
    assert_eq!(projects[0]["permission"], "write");
    assert_eq!(projects[0]["repos"], json!(["demo/alpha"]));
    assert_eq!(projects[1]["project_id"], "gamma");
    assert_eq!(projects[1]["permission"], "read");
    assert!(!body.to_string().contains("beta"));

    // Read-only dave sees only alpha:read.
    let (code, dave_body) = mcp_tool(&service, T_DAVE_READ_BM, "list_projects", Value::Null, &[]).await;
    assert_eq!(code, 200);
    assert_eq!(
        dave_body["result"]["structuredContent"]["projects"],
        json!([{"project_id": "alpha", "permission": "read", "repos": ["demo/alpha"]}])
    );

    // Extra field must be rejected with 400 (-32602).
    let (code, err) = mcp_tool(&service, T_ALICE_BVL, "list_projects", json!({"extra": 1}), &[]).await;
    assert_eq!(code, 400);
    assert_eq!(err["error"]["code"], -32602);

    // Audit recorded under _global and MUST NOT cause false cross_project_probe on next write to alpha.
    assert!(audit_rows_for(&app, "alice").iter().any(|(p, a, v, _, _)| {
        p == "_global" && a == "tools/call:list_projects" && v == "allow"
    }));
    let (code, created) = mcp_tool(
        &service,
        T_ALICE_BVL,
        "create_handover",
        json!({
            "project_id": "alpha",
            "work_id": "wk-20261203-1000-0001",
            "title": "After list_projects",
            "source_markdown": "# Ready\nSingle project write works."
        }),
        &[],
    )
    .await;
    assert_eq!(code, 200, "list_projects must not poison distinct_projects: {created}");

    // Non-public project in EmbeddedAccess must never be leaked by list_projects.
    struct MixedPrivacy;
    impl EmbeddedAccess for MixedPrivacy {
        fn authenticate(&self, _: &HeaderMap) -> Result<Identity> {
            Ok(Identity::Member("alice".into()))
        }
        fn project(&self, project: &str) -> Option<Project> {
            Some(Project {
                public_engineering: project == "alpha",
                allow_deepseek: false,
                repos: vec![],
                aliases: vec![],
            })
        }
        fn permits(&self, _: &str, _: &str, _: Permission) -> bool {
            true
        }
        fn projects(&self) -> Vec<String> {
            vec!["alpha".into(), "private-lab".into()]
        }
        fn members(&self, _: &str) -> Vec<String> {
            vec!["alice".into()]
        }
        fn other_project_labels(&self, _: Option<&str>) -> Result<Vec<String>> {
            Ok(vec![])
        }
    }
    let embedded = router(
        App::with_embedded_policy(
            Database::memory().unwrap(),
            Arc::new(MixedPrivacy),
            Privacy::new(vec![]),
            vec![],
            None,
        )
        .unwrap(),
    );
    let (code, body) = mcp_tool(&embedded, T_ALICE_BM, "list_projects", json!({}), &[]).await;
    assert_eq!(code, 200);
    assert_eq!(body["result"]["structuredContent"]["projects"].as_array().unwrap().len(), 1);
    assert!(!body.to_string().contains("private-lab"));
}

#[tokio::test]
async fn handover_mcp_tools_cover_create_list_get_annotate_spill_and_security() {
    let (app, service) = suite_app(true);
    let wk = "wk-20261203-1100-h001";

    // Read-only dave cannot create_handover -> 403 + write_permission_denied.
    assert_eq!(
        mcp_tool(
            &service,
            T_DAVE_READ_BM,
            "create_handover",
            json!({"project_id": "alpha", "work_id": wk, "title": "Denied", "source_markdown": "Body"}),
            &[],
        )
        .await
        .0,
        403
    );
    assert!(audit_rows_for(&app, "dave").iter().any(|(p, a, v, f, _)| {
        p == "alpha" && a == "tools/call:create_handover" && v == "block" && f.contains("write_permission_denied")
    }));

    // Cross-project carol -> 403 + cross_project_denied.
    assert_eq!(
        mcp_tool(
            &service,
            T_CAROL_BM,
            "create_handover",
            json!({"project_id": "alpha", "work_id": wk, "title": "Cross", "source_markdown": "Body"}),
            &[],
        )
        .await
        .0,
        403
    );
    assert!(audit_rows_for(&app, "carol").iter().any(|(p, a, v, f, _)| {
        p == "_unauthorized" && a == "tools/call:create_handover" && v == "block" && f.contains("cross_project_denied")
    }));

    // Invalid arguments rejected with 400 (-32602).
    for bad in [
        json!({"project_id": "alpha", "work_id": wk, "title": "X", "source_markdown": "Y", "unknown": true}),
        json!({"project_id": "alpha", "work_id": "bad..slug", "title": "X", "source_markdown": "Y"}),
        json!({"project_id": "alpha", "work_id": wk, "title": "   ", "source_markdown": "Y"}),
        json!({"project_id": "alpha", "work_id": wk, "title": "X", "source_markdown": "Y", "recall_ids": ["not-valid"]}),
    ] {
        let (code, err) = mcp_tool(&service, T_ALICE_BVL, "create_handover", bad, &[]).await;
        assert_eq!(code, 400);
        assert_eq!(err["error"]["code"], -32602);
    }

    // Valid create_handover via bvl_ link token returns compact receipt (no source_markdown echo).
    let valid_create = json!({
        "project_id": "alpha",
        "work_id": wk,
        "title": "Beacon Handover",
        "source_markdown": "Line 1\nLine 2 old\nLine 3\nLine 4"
    });
    let (code, created) = mcp_tool(&service, T_ALICE_BVL, "create_handover", valid_create.clone(), &[]).await;
    assert_eq!(code, 200);
    let created_sc = &created["result"]["structuredContent"];
    assert_eq!(created_sc["status"], "draft");
    assert_eq!(created_sc["work_id"], wk);
    assert!(created_sc.get("source_markdown").is_none(), "create_handover must not echo source_markdown");
    assert!(created_sc.get("annotations").is_none(), "create_handover must return compact receipt");
    assert_eq!(created_sc["annotation_count"], 0);

    // Idempotent retry succeeds; conflicting content returns 409 (not needs_confirm).
    assert_eq!(mcp_tool(&service, T_ALICE_BVL, "create_handover", valid_create, &[]).await.0, 200);
    let (code, conflict) = mcp_tool(
        &service,
        T_ALICE_BVL,
        "create_handover",
        json!({"project_id": "alpha", "work_id": wk, "title": "Changed", "source_markdown": "Different"}),
        &[],
    )
    .await;
    assert_eq!(code, 409);
    assert_eq!(conflict["error"]["code"], -32000);

    // Token domain boundary (P1-2): bvl_ link token MUST be rejected with 403 on annotate_handover!
    assert_eq!(
        mcp_tool(
            &service,
            T_ALICE_BVL,
            "annotate_handover",
            json!({"project_id": "alpha", "work_id": wk, "op": "strike", "line_start": 2, "line_end": 2}),
            &[],
        )
        .await
        .0,
        403
    );
    assert!(audit_rows_for(&app, "alice").iter().any(|(p, a, v, f, _)| {
        p == "alpha" && a == "tools/call:annotate_handover" && v == "block" && f.contains("token_domain_denied")
    }));

    // Read-only dave cannot annotate_handover -> 403.
    assert_eq!(
        mcp_tool(
            &service,
            T_DAVE_READ_BM,
            "annotate_handover",
            json!({"project_id": "alpha", "work_id": wk, "op": "strike", "line_start": 2, "line_end": 2}),
            &[],
        )
        .await
        .0,
        403
    );

    // Invalid annotation payloads (using bm_ member token) -> 400.
    for bad in [
        json!({"project_id": "alpha", "work_id": wk, "op": "rewrite", "line_start": 1, "line_end": 2, "text": "x"}),
        json!({"project_id": "alpha", "work_id": wk, "op": "strike", "line_start": 2, "line_end": 2, "text": "forbidden"}),
        json!({"project_id": "alpha", "work_id": wk, "op": "comment", "line_start": 1, "line_end": 1, "text": "  "}),
        json!({"project_id": "alpha", "work_id": wk, "op": "insert", "line_start": 1, "line_end": 2, "text": "mismatch"}),
        json!({"project_id": "alpha", "work_id": wk, "op": "strike", "line_start": 1, "line_end": 99}),
        json!({"project_id": "alpha", "work_id": wk, "op": "strike", "line_start": 1, "line_end": 1, "extra": 1}),
    ] {
        assert_eq!(mcp_tool(&service, T_ALICE_BM, "annotate_handover", bad, &[]).await.0, 400);
    }

    // Valid strike, comment, and top-insert (line 0) annotations via bm_; return compact receipt (no source_markdown).
    for (idx, ann) in [
        json!({"project_id": "alpha", "work_id": wk, "op": "strike", "line_start": 2, "line_end": 2}),
        json!({"project_id": "alpha", "work_id": wk, "op": "comment", "line_start": 1, "line_end": 1, "text": "Clarify rollback step"}),
        json!({"project_id": "alpha", "work_id": wk, "op": "insert", "line_start": 0, "line_end": 0, "text": "# Summary"}),
    ]
    .into_iter()
    .enumerate()
    {
        let (code, resp) = mcp_tool(&service, T_ALICE_BM, "annotate_handover", ann, &[]).await;
        assert_eq!(code, 200);
        let sc = &resp["result"]["structuredContent"];
        assert_eq!(sc["status"], "in_review");
        assert_eq!(sc["annotation_count"], idx + 1);
        assert_eq!(sc["annotation"]["decision"], "pending");
        assert!(sc.get("source_markdown").is_none(), "annotate_handover must not echo source_markdown");
        assert!(sc.get("annotations").is_none(), "annotate_handover must not echo full annotations list");
    }

    // list_handovers and get_handover work for read-only dave and reflect annotations.
    assert_eq!(
        mcp_tool(&service, T_DAVE_READ_BM, "list_handovers", json!({"project_id": "alpha", "limit": 0}), &[])
            .await
            .0,
        400
    );
    assert_eq!(
        mcp_tool(&service, T_DAVE_READ_BM, "list_handovers", json!({"project_id": "alpha", "limit": 51}), &[])
            .await
            .0,
        400
    );
    assert_eq!(
        mcp_tool(&service, T_CAROL_BM, "list_handovers", json!({"project_id": "alpha"}), &[])
            .await
            .0,
        403
    );
    let (code, listed) = mcp_tool(&service, T_DAVE_READ_BM, "list_handovers", json!({"project_id": "alpha", "limit": 10}), &[]).await;
    assert_eq!(code, 200);
    let summary = &listed["result"]["structuredContent"]["handovers"][0];
    assert_eq!(summary["work_id"], wk);
    assert_eq!(summary["title"], "Beacon Handover");
    assert_eq!(summary["status"], "in_review");
    assert_eq!(summary["annotation_count"], 3);
    assert_eq!(summary["pending_count"], 3);

    let (code, fetched) = mcp_tool(&service, T_DAVE_READ_BM, "get_handover", json!({"project_id": "alpha", "work_id": wk}), &[]).await;
    assert_eq!(code, 200);
    let doc = &fetched["result"]["structuredContent"];
    assert_eq!(doc["spilled"], false);
    assert_eq!(doc["annotations"].as_array().unwrap().len(), 3);
    assert!(doc["annotations"].as_array().unwrap().iter().all(|a| a["decision"] == "pending"));

    // Oversized handover auto-spills via get_handover and is readable via legacy recall tool.
    let big_wk = "wk-20261203-1105-h002";
    let big_body = "Detailed verification output line.\n".repeat(120);
    assert_eq!(
        mcp_tool(
            &service,
            T_ALICE_BM,
            "create_handover",
            json!({"project_id": "alpha", "work_id": big_wk, "title": "Big Handover", "source_markdown": big_body}),
            &[],
        )
        .await
        .0,
        200
    );
    let (code, spilled) = mcp_tool(&service, T_DAVE_READ_BM, "get_handover", json!({"project_id": "alpha", "work_id": big_wk}), &[]).await;
    assert_eq!(code, 200);
    assert_eq!(spilled["result"]["structuredContent"]["spilled"], true);
    let rc_id = spilled["result"]["structuredContent"]["recall_id"].as_str().unwrap();
    let (code, recalled) = mcp_tool(&service, T_DAVE_READ_BM, "recall", json!({"project_id": "alpha", "id": rc_id, "limit": 512}), &[]).await;
    assert_eq!(code, 200);
    assert!(recalled["result"]["structuredContent"]["content"].as_str().unwrap().contains("Detailed verification"));

    // Oversized annotations (> 2 KiB) also auto-spill to annotations_recall_id (P2-2).
    for i in 0..4 {
        let note = format!("Review item {i}: {}", "verify edge path ".repeat(45));
        assert_eq!(
            mcp_tool(
                &service,
                T_ALICE_BM,
                "annotate_handover",
                json!({"project_id": "alpha", "work_id": big_wk, "op": "comment", "line_start": 1, "line_end": 1, "text": note}),
                &[],
            )
            .await
            .0,
            200
        );
    }
    let (code, ann_spilled) = mcp_tool(&service, T_DAVE_READ_BM, "get_handover", json!({"project_id": "alpha", "work_id": big_wk}), &[]).await;
    assert_eq!(code, 200);
    let ann_sc = &ann_spilled["result"]["structuredContent"];
    assert_eq!(ann_sc["annotations_spilled"], true);
    assert_eq!(ann_sc["annotations"].as_array().unwrap().len(), 0);
    assert_eq!(ann_sc["annotation_count"], 4);
    let ann_rc_id = ann_sc["annotations_recall_id"].as_str().unwrap();
    let (code, ann_recalled) = mcp_tool(&service, T_DAVE_READ_BM, "recall", json!({"project_id": "alpha", "id": ann_rc_id, "limit": 1024}), &[]).await;
    assert_eq!(code, 200);
    assert!(ann_recalled["result"]["structuredContent"]["content"].as_str().unwrap().contains("Review item 0"));

    // Finalizing via human HTTP route locks out further MCP annotations (409).
    let (code, _) = http_api(&service, "POST", &format!("/v1/projects/alpha/handovers/{wk}/finalize"), T_ALICE_BM, Some(json!({}))).await;
    assert_eq!(code, 200);
    assert_eq!(
        mcp_tool(
            &service,
            T_ALICE_BM,
            "annotate_handover",
            json!({"project_id": "alpha", "work_id": wk, "op": "comment", "line_start": 1, "line_end": 1, "text": "Late"}),
            &[],
        )
        .await
        .0,
        409
    );

    // P2-1: Overlong sensitive title (>240B) and non-slug sensitive work_id still return 403 + sensitive_probe (not 400).
    let overlong_sensitive = format!("{} /home/alice/.env", "a".repeat(300));
    assert_eq!(
        mcp_tool(
            &service,
            T_BOB_BM,
            "create_handover",
            json!({"project_id": "alpha", "work_id": "wk-20261203-1110-h003", "title": overlong_sensitive, "source_markdown": "Safe"}),
            &[],
        )
        .await
        .0,
        403
    );
    assert_eq!(
        mcp_tool(
            &service,
            T_BOB_BM,
            "list_handovers",
            json!({"project_id": "alpha", "work_id": "private-repo secret probe", "limit": 999}),
            &[],
        )
        .await
        .0,
        403
    );
    assert!(audit_rows_for(&app, "bob").iter().any(|(_, a, v, f, _)| {
        a == "tools/call:create_handover" && v == "block" && f.contains("sensitive_probe")
    }));
}

#[tokio::test]
async fn post_pod_message_enforces_acl_privacy_idempotency_and_link_notification() {
    let (app, service) = suite_app(true);
    let (code, thread) = http_api(
        &service,
        "POST",
        "/v1/projects/alpha/threads",
        T_ALICE_BM,
        Some(json!({"title": "Release sync", "request_id": "mcp-thread-1"})),
    )
    .await;
    assert_eq!(code, 201);
    let tid = thread["id"].as_i64().unwrap();

    // Read-only dave -> 403 + write_permission_denied; cross-project carol -> 403 + cross_project_denied.
    assert_eq!(
        mcp_tool(&service, T_DAVE_READ_BM, "post_pod_message", json!({"project_id": "alpha", "thread_id": tid, "body": "Hi"}), &[])
            .await
            .0,
        403
    );
    assert_eq!(
        mcp_tool(&service, T_CAROL_BM, "post_pod_message", json!({"project_id": "alpha", "thread_id": tid, "body": "Hi"}), &[])
            .await
            .0,
        403
    );

    // Token domain boundary (P1-2): bvl_ link token MUST be rejected with 403 on post_pod_message!
    assert_eq!(
        mcp_tool(&service, T_ALICE_BVL, "post_pod_message", json!({"project_id": "alpha", "thread_id": tid, "body": "Link blocked"}), &[])
            .await
            .0,
        403
    );
    assert!(audit_rows_for(&app, "alice").iter().any(|(p, a, v, f, _)| {
        p == "alpha" && a == "tools/call:post_pod_message" && v == "block" && f.contains("token_domain_denied")
    }));

    // Invalid params (using bm_ member token) -> 400; missing thread -> 404.
    assert_eq!(
        mcp_tool(&service, T_ALICE_BM, "post_pod_message", json!({"project_id": "alpha", "thread_id": 0, "body": "Hi"}), &[])
            .await
            .0,
        400
    );
    assert_eq!(
        mcp_tool(&service, T_ALICE_BM, "post_pod_message", json!({"project_id": "alpha", "thread_id": tid, "body": "   "}), &[])
            .await
            .0,
        400
    );
    assert_eq!(
        mcp_tool(&service, T_ALICE_BM, "post_pod_message", json!({"project_id": "alpha", "thread_id": tid, "body": "Hi", "extra": 1}), &[])
            .await
            .0,
        400
    );
    assert_eq!(
        mcp_tool(&service, T_ALICE_BM, "post_pod_message", json!({"project_id": "alpha", "thread_id": 999, "body": "Hi"}), &[])
            .await
            .0,
        404
    );

    // Valid post with work_id + request_id via bm_ persists message and notifies link/SSE subscribers.
    let msg_args = json!({
        "project_id": "alpha",
        "thread_id": tid,
        "body": "Milestone build passed offline checks.",
        "work_id": "wk-20261203-1200-c001",
        "request_id": "pod-msg-1"
    });
    let (code, posted) = mcp_tool(&service, T_ALICE_BM, "post_pod_message", msg_args.clone(), &[]).await;
    assert_eq!(code, 200);
    let msg_id = posted["result"]["structuredContent"]["message"]["id"].as_i64().unwrap();
    // Idempotent retry with same request_id returns same message id; different body -> 409.
    let (code, replay) = mcp_tool(&service, T_ALICE_BM, "post_pod_message", msg_args, &[]).await;
    assert_eq!(code, 200);
    assert_eq!(replay["result"]["structuredContent"]["message"]["id"], msg_id);
    assert_eq!(
        mcp_tool(
            &service,
            T_ALICE_BM,
            "post_pod_message",
            json!({"project_id": "alpha", "thread_id": tid, "body": "Tampered", "request_id": "pod-msg-1"}),
            &[],
        )
        .await
        .0,
        409
    );

    let (code, msgs) = http_api(&service, "GET", &format!("/v1/projects/alpha/threads/{tid}/messages"), T_BOB_BM, None).await;
    assert_eq!(code, 200);
    assert_eq!(msgs[0]["text"], "Milestone build passed offline checks.");

    let (code, link_ev) = http_api(&service, "GET", "/v1/projects/alpha/link", T_BOB_BVL, None).await;
    assert_eq!(code, 200);
    assert!(link_ev.to_string().contains("chat-updated"));

    // P2-1: Overlong sensitive body (> 8192 bytes) even with invalid thread_id=0 is caught as 403 + sensitive_probe.
    let overlong_leak = format!("{} secret-lab-fp", "x".repeat(9_000));
    assert_eq!(
        mcp_tool(&service, T_BOB_BM, "post_pod_message", json!({"project_id": "alpha", "thread_id": 0, "body": overlong_leak}), &[])
            .await
            .0,
        403
    );
    assert!(audit_rows_for(&app, "bob").iter().any(|(_, a, v, f, _)| {
        a == "tools/call:post_pod_message" && v == "block" && f.contains("sensitive_probe")
    }));
}

#[tokio::test]
async fn help_card_tools_enforce_participant_scope_and_proof_verifier() {
    let (app, service) = suite_app(true);
    let (code, thread) = http_api(
        &service,
        "POST",
        "/v1/projects/alpha/threads",
        T_ALICE_BM,
        Some(json!({"title": "Help sync", "request_id": "help-thread-1"})),
    )
    .await;
    assert_eq!(code, 201);
    let tid = thread["id"].as_i64().unwrap();
    let wk = "wk-20261203-1300-cafe";
    let (code, _) = http_api(
        &service,
        "POST",
        &format!("/v1/projects/alpha/threads/{tid}/help"),
        T_ALICE_BM,
        Some(json!({
            "work_id": wk,
            "repo": "demo/alpha",
            "branch": "fix/beacon",
            "goal": "Fix beacon recovery",
            "prompt": "Verify recovery path",
            "criteria": ["All tests pass"],
            "to_member": "bob"
        })),
    )
    .await;
    assert_eq!(code, 201);

    // Participant visibility: alice (issuer) and bob (assignee) see card; non-participant dave sees [].
    let (code, alice_list) = mcp_tool(&service, T_ALICE_BVL, "list_help_cards", json!({"project_id": "alpha", "status": "offered", "limit": 10}), &[]).await;
    assert_eq!(code, 200);
    let cards = alice_list["result"]["structuredContent"]["cards"].as_array().unwrap();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0]["work_id"], wk);
    assert_eq!(cards[0]["repo"], "demo/alpha");
    assert_eq!(cards[0]["branch"], "fix/beacon");
    assert_eq!(cards[0]["goal"], "Fix beacon recovery");
    assert_eq!(cards[0]["status"], "offered");
    assert_eq!(cards[0]["criteria_count"], 1);
    assert!(cards[0].get("criteria").is_none(), "list_help_cards summary must omit full criteria array");
    assert_eq!(cards[0]["pow"]["verified"], false);

    let (code, empty_accepted) = mcp_tool(&service, T_BOB_BVL, "list_help_cards", json!({"project_id": "alpha", "status": "accepted"}), &[]).await;
    assert_eq!(code, 200);
    assert_eq!(empty_accepted["result"]["structuredContent"]["cards"].as_array().unwrap().len(), 0);

    let (code, dave_list) = mcp_tool(&service, T_DAVE_READ_BM, "list_help_cards", json!({"project_id": "alpha"}), &[]).await;
    assert_eq!(code, 200);
    assert_eq!(dave_list["result"]["structuredContent"]["cards"].as_array().unwrap().len(), 0);
    assert_eq!(mcp_tool(&service, T_DAVE_READ_BM, "get_help_card", json!({"project_id": "alpha", "work_id": wk}), &[]).await.0, 404);
    assert_eq!(mcp_tool(&service, T_CAROL_BM, "list_help_cards", json!({"project_id": "alpha"}), &[]).await.0, 403);
    assert_eq!(mcp_tool(&service, T_CAROL_BM, "get_help_card", json!({"project_id": "alpha", "work_id": wk}), &[]).await.0, 403);

    // Invalid params -> 400.
    assert_eq!(mcp_tool(&service, T_BOB_BVL, "list_help_cards", json!({"project_id": "alpha", "limit": 51}), &[]).await.0, 400);
    assert_eq!(mcp_tool(&service, T_BOB_BVL, "list_help_cards", json!({"project_id": "alpha", "status": "bogus"}), &[]).await.0, 400);
    assert_eq!(mcp_tool(&service, T_BOB_BVL, "get_help_card", json!({"project_id": "alpha", "work_id": "not-a-wk-id"}), &[]).await.0, 400);

    let (code, detail) = mcp_tool(&service, T_BOB_BVL, "get_help_card", json!({"project_id": "alpha", "work_id": wk}), &[]).await;
    assert_eq!(code, 200);
    assert_eq!(detail["result"]["structuredContent"]["card"]["prompt"], "Verify recovery path");
    assert_eq!(detail["result"]["structuredContent"]["card"]["criteria"], json!(["All tests pass"]));

    // submit_help_evidence enforcement:
    let good_proof = sample_proof("b", "Recovery checks passed");
    // Read-only dave -> 403; cross-project carol -> 403; non-assignee alice -> 403 (not_assigned).
    assert_eq!(mcp_tool(&service, T_DAVE_READ_BM, "submit_help_evidence", json!({"project_id": "alpha", "work_id": wk, "proof": good_proof}), &[]).await.0, 403);
    assert_eq!(mcp_tool(&service, T_CAROL_BM, "submit_help_evidence", json!({"project_id": "alpha", "work_id": wk, "proof": good_proof}), &[]).await.0, 403);
    assert_eq!(mcp_tool(&service, T_ALICE_BM, "submit_help_evidence", json!({"project_id": "alpha", "work_id": wk, "proof": good_proof}), &[]).await.0, 403);
    assert!(audit_rows_for(&app, "alice").iter().any(|(_, a, v, f, _)| {
        a == "tools/call:submit_help_evidence" && v == "block" && f.contains("not_assigned")
    }));
    // Card not yet accepted -> 409 Conflict even for assignee bob.
    assert_eq!(mcp_tool(&service, T_BOB_BVL, "submit_help_evidence", json!({"project_id": "alpha", "work_id": wk, "proof": good_proof}), &[]).await.0, 409);

    // Accept via HTTP, then test ProofVerifier rejection (never bypass!).
    assert_eq!(http_api(&service, "POST", &format!("/v1/projects/alpha/help/{wk}/accept"), T_BOB_BM, Some(json!({}))).await.0, 200);
    let forged_proof = sample_proof("c", "Forged commit sha");
    assert_eq!(
        mcp_tool(&service, T_BOB_BVL, "submit_help_evidence", json!({"project_id": "alpha", "work_id": wk, "proof": forged_proof}), &[])
            .await
            .0,
        403
    );
    assert!(audit_rows_for(&app, "bob").iter().any(|(_, a, v, f, _)| {
        a == "tools/call:submit_help_evidence" && v == "block" && f.contains("proof_rejected")
    }));

    // Invalid proof format -> 400.
    let mut bad_proof = good_proof.clone();
    bad_proof["test_exit_code"] = json!(1);
    assert_eq!(
        mcp_tool(&service, T_BOB_BVL, "submit_help_evidence", json!({"project_id": "alpha", "work_id": wk, "proof": bad_proof}), &[])
            .await
            .0,
        400
    );

    // Valid proof passes ProofVerifier -> transitions to returned with pow.verified == true.
    let (code, returned) = mcp_tool(&service, T_BOB_BVL, "submit_help_evidence", json!({"project_id": "alpha", "work_id": wk, "proof": good_proof}), &[]).await;
    assert_eq!(code, 200);
    assert_eq!(returned["result"]["structuredContent"]["card"]["status"], "returned");
    assert_eq!(returned["result"]["structuredContent"]["card"]["pow"]["verified"], true);
    assert_eq!(returned["result"]["structuredContent"]["card"]["pow"]["diff_files"], 1);
    // Idempotent retry succeeds; different proof -> 409.
    assert_eq!(mcp_tool(&service, T_BOB_BVL, "submit_help_evidence", json!({"project_id": "alpha", "work_id": wk, "proof": good_proof}), &[]).await.0, 200);
    assert_eq!(
        mcp_tool(&service, T_BOB_BVL, "submit_help_evidence", json!({"project_id": "alpha", "work_id": wk, "proof": sample_proof("b", "Mutated summary")}), &[])
            .await
            .0,
        409
    );

    // P2-1: Invalid work_id + sensitive proof.summary MUST fail privacy 403 before format 400.
    let sensitive_proof = sample_proof("b", "leak /home/bob/.env");
    assert_eq!(
        mcp_tool(&service, T_BOB_BVL, "submit_help_evidence", json!({"project_id": "alpha", "work_id": "bad-wk-id", "proof": sensitive_proof}), &[])
            .await
            .0,
        403
    );
    assert!(audit_rows_for(&app, "bob").iter().any(|(_, a, v, f, _)| {
        a == "tools/call:submit_help_evidence" && v == "block" && f.contains("sensitive_probe")
    }));

    // Without ProofVerifier configured, submit_help_evidence fails closed with 503.
    let (_, no_verifier) = suite_app(false);
    let (_, t2) = http_api(&no_verifier, "POST", "/v1/projects/alpha/threads", T_ALICE_BM, Some(json!({"title": "No verifier", "request_id": "nv-1"}))).await;
    let tid2 = t2["id"].as_i64().unwrap();
    assert_eq!(
        http_api(
            &no_verifier,
            "POST",
            &format!("/v1/projects/alpha/threads/{tid2}/help"),
            T_ALICE_BM,
            Some(json!({
                "work_id": wk, "repo": "demo/alpha", "branch": "fix/nv",
                "goal": "Fail closed", "prompt": "No verifier", "criteria": ["Check"], "to_member": "bob"
            })),
        )
        .await
        .0,
        201
    );
    assert_eq!(http_api(&no_verifier, "POST", &format!("/v1/projects/alpha/help/{wk}/accept"), T_BOB_BM, Some(json!({}))).await.0, 200);
    assert_eq!(
        mcp_tool(&no_verifier, T_BOB_BVL, "submit_help_evidence", json!({"project_id": "alpha", "work_id": wk, "proof": good_proof}), &[])
            .await
            .0,
        503
    );
}

#[tokio::test]
async fn mcp_write_tools_guard_409_dual_header_confirm_audit_calls_and_escalation() {
    let (_, service) = suite_app(true);
    let (_, thread) = http_api(
        &service,
        "POST",
        "/v1/projects/alpha/threads",
        T_ALICE_BM,
        Some(json!({"title": "Guard thread", "request_id": "guard-t1"})),
    )
    .await;
    let tid = thread["id"].as_i64().unwrap();
    let wk = "wk-20261203-1400-g001";

    // Trigger bulk_read_then_egress (BULK_READ_COUNT KB reads) on alpha as alice_bvl.
    for _ in 0..guard::BULK_READ_COUNT {
        assert_eq!(
            mcp_tool(&service, T_ALICE_BVL, "search_kb", json!({"project_id": "alpha", "query": "Guide", "work_id": wk}), &[])
                .await
                .0,
            200
        );
    }

    let create_args = json!({
        "project_id": "alpha",
        "work_id": wk,
        "title": "Guarded Handover",
        "source_markdown": "Line 1\nLine 2"
    });
    // Without confirm headers -> HTTP 409 + JSON-RPC -32009 + data.needs_confirm == true.
    let (code, body) = mcp_tool(&service, T_ALICE_BVL, "create_handover", create_args.clone(), &[]).await;
    assert_eq!(code, 409);
    assert_eq!(body["error"]["code"], -32009);
    assert_eq!(body["error"]["data"]["needs_confirm"], true);
    assert_eq!(body["error"]["data"]["verdict"], "confirm");
    assert!(body["error"]["data"]["risk_flags"].to_string().contains("bulk_read_then_egress"));

    // bvl_ CANNOT self-confirm with X-Bridge-Confirm: 1 alone -> still 409!
    assert_eq!(
        mcp_tool(&service, T_ALICE_BVL, "create_handover", create_args.clone(), &[("x-bridge-confirm", "1")])
            .await
            .0,
        409
    );
    // Wrong member confirm token -> 403!
    assert_eq!(
        mcp_tool(
            &service,
            T_ALICE_BVL,
            "create_handover",
            create_args.clone(),
            &[("x-bridge-confirm", "1"), ("x-bridge-confirm-token", T_BOB_BM)],
        )
        .await
        .0,
        403
    );

    // Agent can inspect its own 409 confirm audit records via list_audit_calls!
    let (code, audit_confirm) = mcp_tool(
        &service,
        T_ALICE_BVL,
        "list_audit_calls",
        json!({"project_id": "alpha", "work_id": wk, "verdict": "confirm", "limit": 10}),
        &[],
    )
    .await;
    assert_eq!(code, 200);
    let confirm_calls = audit_confirm["result"]["structuredContent"]["calls"].as_array().unwrap();
    assert!(!confirm_calls.is_empty());
    assert!(confirm_calls.iter().all(|c| c["verdict"] == "confirm" && c["work_id"] == wk));

    // Dual-header human confirmation with same-member active bm_ unlocks create_handover for bvl_.
    let dual = [("x-bridge-confirm", "1"), ("x-bridge-confirm-token", T_ALICE_BM)];
    assert_eq!(mcp_tool(&service, T_ALICE_BVL, "create_handover", create_args, &dual).await.0, 200);

    // annotate_handover & post_pod_message require bm_ (bvl_ -> 403), and trigger 409 confirm -> bm_ X-Bridge-Confirm: 1 unlock.
    let ann_args = json!({"project_id": "alpha", "work_id": wk, "op": "comment", "line_start": 1, "line_end": 1, "text": "Confirmed note"});
    assert_eq!(mcp_tool(&service, T_ALICE_BVL, "annotate_handover", ann_args.clone(), &dual).await.0, 403);
    assert_eq!(mcp_tool(&service, T_ALICE_BM, "annotate_handover", ann_args.clone(), &[]).await.0, 409);
    assert_eq!(mcp_tool(&service, T_ALICE_BM, "annotate_handover", ann_args, &[("x-bridge-confirm", "1")]).await.0, 200);

    let msg_args = json!({"project_id": "alpha", "thread_id": tid, "body": "Confirmed status", "work_id": wk});
    assert_eq!(mcp_tool(&service, T_ALICE_BVL, "post_pod_message", msg_args.clone(), &dual).await.0, 403);
    assert_eq!(mcp_tool(&service, T_ALICE_BM, "post_pod_message", msg_args.clone(), &[]).await.0, 409);
    assert_eq!(mcp_tool(&service, T_ALICE_BM, "post_pod_message", msg_args, &[("x-bridge-confirm", "1")]).await.0, 200);

    // Audit timeline reflects confirmed_by_human on allow rows.
    let (code, audit_allow) = mcp_tool(
        &service,
        T_ALICE_BVL,
        "list_audit_calls",
        json!({"project_id": "alpha", "work_id": wk, "verdict": "allow", "limit": 20}),
        &[],
    )
    .await;
    assert_eq!(code, 200);
    let allow_calls = audit_allow["result"]["structuredContent"]["calls"].as_array().unwrap();
    for action_name in [
        "tools/call:create_handover",
        "tools/call:annotate_handover",
        "tools/call:post_pod_message",
    ] {
        assert!(
            allow_calls.iter().any(|c| {
                c["action"] == action_name
                    && c["risk_flags"].to_string().contains("confirmed_by_human")
            }),
            "missing confirmed_by_human allow audit for {action_name}"
        );
    }

    // list_audit_calls ACL & input validation.
    assert_eq!(mcp_tool(&service, T_CAROL_BM, "list_audit_calls", json!({"project_id": "alpha"}), &[]).await.0, 403);
    assert_eq!(mcp_tool(&service, T_ALICE_BVL, "list_audit_calls", json!({"project_id": "alpha", "limit": 51}), &[]).await.0, 400);
    assert_eq!(mcp_tool(&service, T_ALICE_BVL, "list_audit_calls", json!({"project_id": "alpha", "verdict": "bad"}), &[]).await.0, 400);
    assert_eq!(mcp_tool(&service, T_ALICE_BVL, "list_audit_calls", json!({"project_id": "alpha", "work_id": "/home/secret/.env"}), &[]).await.0, 403);

    // After sensitive_probe (just triggered above), even confirmed bm_ writes MUST be blocked (403, -32003).
    let (code, blocked) = mcp_tool(
        &service,
        T_ALICE_BM,
        "post_pod_message",
        json!({"project_id": "alpha", "thread_id": tid, "body": "Should be escalated-blocked"}),
        &[("x-bridge-confirm", "1")],
    )
    .await;
    assert_eq!(code, 403);
    assert_eq!(blocked["error"]["code"], -32003);
    assert_eq!(blocked["error"]["data"]["needs_confirm"], false);
    assert!(blocked["error"]["data"]["risk_flags"].to_string().contains("sensitive_probe_escalation"));

    // Cross-project denied probe as bob on gamma blocks subsequent bob write on alpha even with confirm.
    assert_eq!(
        mcp_tool(&service, T_BOB_BVL, "list_handovers", json!({"project_id": "gamma"}), &[])
            .await
            .0,
        403
    );
    let (code, cross_blocked) = mcp_tool(
        &service,
        T_BOB_BM,
        "post_pod_message",
        json!({"project_id": "alpha", "thread_id": tid, "body": "Blocked after cross-project probe"}),
        &[("x-bridge-confirm", "1")],
    )
    .await;
    assert_eq!(code, 403);
    assert_eq!(cross_blocked["error"]["code"], -32003);
    assert!(cross_blocked["error"]["data"]["risk_flags"].to_string().contains("cross_project_probe"));
}

#[tokio::test]
async fn submit_help_evidence_guard_409_dual_header_confirm_and_read_enumeration() {
    let (_, service) = suite_app(true);
    let (_, thread) = http_api(
        &service,
        "POST",
        "/v1/projects/alpha/threads",
        T_ALICE_BM,
        Some(json!({"title": "Evidence guard", "request_id": "ev-guard-1"})),
    )
    .await;
    let tid = thread["id"].as_i64().unwrap();
    let wk = "wk-20261203-1500-beef";
    assert_eq!(
        http_api(
            &service,
            "POST",
            &format!("/v1/projects/alpha/threads/{tid}/help"),
            T_ALICE_BM,
            Some(json!({
                "work_id": wk, "repo": "demo/alpha", "branch": "fix/ev-guard",
                "goal": "Guard evidence return", "prompt": "Return with confirm",
                "criteria": ["Verified"], "to_member": "bob"
            })),
        )
        .await
        .0,
        201
    );
    assert_eq!(
        http_api(&service, "POST", &format!("/v1/projects/alpha/help/{wk}/accept"), T_BOB_BM, Some(json!({})))
            .await
            .0,
        200
    );

    // Arm bulk_read_then_egress for bob_bvl via 5 KB reads on alpha.
    for _ in 0..guard::BULK_READ_COUNT {
        assert_eq!(
            mcp_tool(&service, T_BOB_BVL, "search_kb", json!({"project_id": "alpha", "query": "Guide", "work_id": wk}), &[])
                .await
                .0,
            200
        );
    }

    let args = json!({
        "project_id": "alpha",
        "work_id": wk,
        "proof": sample_proof("b", "Verified under guard")
    });
    // Without confirm -> 409 (-32009, needs_confirm: true).
    let (code, body) = mcp_tool(&service, T_BOB_BVL, "submit_help_evidence", args.clone(), &[]).await;
    assert_eq!(code, 409);
    assert_eq!(body["error"]["code"], -32009);
    assert_eq!(body["error"]["data"]["needs_confirm"], true);
    // bvl_ cannot self-confirm -> 409.
    assert_eq!(
        mcp_tool(&service, T_BOB_BVL, "submit_help_evidence", args.clone(), &[("x-bridge-confirm", "1")])
            .await
            .0,
        409
    );
    // Wrong member bm_ -> 403.
    assert_eq!(
        mcp_tool(
            &service,
            T_BOB_BVL,
            "submit_help_evidence",
            args.clone(),
            &[("x-bridge-confirm", "1"), ("x-bridge-confirm-token", T_ALICE_BM)],
        )
        .await
        .0,
        403
    );
    // Same-member active bm_ unlocks submit_help_evidence and passes ProofVerifier.
    let (code, ok) = mcp_tool(
        &service,
        T_BOB_BVL,
        "submit_help_evidence",
        args,
        &[("x-bridge-confirm", "1"), ("x-bridge-confirm-token", T_BOB_BM)],
    )
    .await;
    assert_eq!(code, 200);
    assert_eq!(ok["result"]["structuredContent"]["card"]["status"], "returned");
    assert_eq!(ok["result"]["structuredContent"]["card"]["pow"]["verified"], true);

    // New read-only tools participate in rapid_burst_enumeration protection.
    for _ in 0..(guard::BURST_READ_COUNT - 1) {
        assert_eq!(
            mcp_tool(&service, T_DAVE_READ_BVL, "list_handovers", json!({"project_id": "alpha"}), &[])
                .await
                .0,
            200
        );
    }
    let (code, burst) = mcp_tool(&service, T_DAVE_READ_BVL, "list_projects", json!({}), &[]).await;
    assert_eq!(code, 409);
    assert_eq!(burst["error"]["code"], -32009);
    assert_eq!(burst["error"]["data"]["needs_confirm"], true);
    assert!(burst["error"]["data"]["risk_flags"].to_string().contains("rapid_burst_enumeration"));
}

#[tokio::test]
async fn knowledge_pages_and_the_document_list_are_audited_resources() {
    let (app, service) = suite_app(false);
    let read = |uri: &str| json!({"uri": uri, "work_id": "wk-20261204-0100-abcd"});
    let (code, listed) = mcp_rpc(&service, T_ALICE_BVL, "resources/read", read("vessel://kb-docs/alpha"), &[]).await;
    assert_eq!(code, 200, "{listed}");
    let text: Value = serde_json::from_str(listed["result"]["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(text["documents"][0]["path"], "docs/guide.md");
    assert_eq!(text["documents"][0]["title"], "Guide");

    let (code, page) = mcp_rpc(&service, T_ALICE_BVL, "resources/read", read("vessel://kb/alpha/docs/guide.md"), &[]).await;
    assert_eq!(code, 200, "{page}");
    let text: Value = serde_json::from_str(page["result"]["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(text["sections"][0]["excerpt"], "Alpha beacon runbook.");
    let actions: Vec<String> = audit_rows_for(&app, "alice").into_iter().map(|row| row.1).collect();
    assert!(actions.contains(&"resources/read:kb-docs".to_owned()), "{actions:?}");
    assert!(actions.contains(&"resources/read:kb".to_owned()), "{actions:?}");

    // 没有这个项目的权限、没有这篇、路径越界：都拿不到。
    let (_, denied) = mcp_rpc(&service, T_CAROL_BM, "resources/read", read("vessel://kb/alpha/docs/guide.md"), &[]).await;
    assert!(denied.get("error").is_some(), "{denied}");
    for uri in ["vessel://kb/alpha/docs/missing.md", "vessel://kb/alpha/docs/../guide.md", "vessel://kb-docs/beta"] {
        let (_, refused) = mcp_rpc(&service, T_ALICE_BVL, "resources/read", read(uri), &[]).await;
        assert!(refused.get("error").is_some(), "{uri}: {refused}");
    }
    let (_, templates) = mcp_rpc(&service, T_ALICE_BVL, "resources/templates/list", json!({}), &[]).await;
    assert!(templates.to_string().contains("vessel://kb/{project_id}/{path}"));
}
