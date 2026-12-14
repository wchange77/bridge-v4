use axum::{Router, body::Body, http::Request};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;
use vessel_intel::{
    AccessConfig, App, Database, Outbound, digest,
    recall::{DEFAULT_SPILL_THRESHOLD, MAX_RECALL_LIMIT, RecallKind, spill_or_inline},
    router,
};

const ALICE_MEMBER: &str = "bm_v4_inc_alice_member_0123456789abcd";
const ALICE_LINK: &str = "bvl_v4_inc_alice_link_0123456789abcde";
const BOB_MEMBER: &str = "bm_v4_inc_bob_member_0123456789abcdef";
const CAROL_MEMBER: &str = "bm_v4_inc_carol_member_0123456789abcd";
const DAVE_READ: &str = "bm_v4_inc_dave_read_0123456789abcdef0";
const EVE_MULTI: &str = "bm_v4_inc_eve_multi_0123456789abcdef0";

fn setup() -> (App, Router) {
    let policy: AccessConfig = serde_json::from_value(json!({
        "projects": {
            "alpha": {"public_engineering": true, "repos": ["demo/alpha"]},
            "beta": {"public_engineering": true, "repos": ["demo/beta"]}
        },
        "grants": {
            "alice": {"alpha": "write"},
            "bob": {"beta": "write"},
            "carol": {"beta": "write"},
            "dave": {"alpha": "read"},
            "eve": {"alpha": "write", "beta": "write"}
        },
        "tokens": [
            {"kind": "member", "sha256": digest(ALICE_MEMBER), "member": "alice"},
            {"kind": "link", "sha256": digest(ALICE_LINK), "member": "alice"},
            {"kind": "member", "sha256": digest(BOB_MEMBER), "member": "bob"},
            {"kind": "member", "sha256": digest(CAROL_MEMBER), "member": "carol"},
            {"kind": "member", "sha256": digest(DAVE_READ), "member": "dave"},
            {"kind": "member", "sha256": digest(EVE_MULTI), "member": "eve"}
        ],
        "private_fingerprints": [digest("restricted-fixture")]
    }))
    .unwrap();
    let app = App::new(Database::memory().unwrap(), policy, Outbound::default()).unwrap();
    (app.clone(), router(app))
}

async fn send(
    router: &Router,
    method: &str,
    path: &str,
    token: &str,
    payload: Option<Value>,
    extra_headers: &[(&str, &str)],
) -> (u16, Value) {
    let mut builder = Request::builder()
        .uri(path)
        .method(method)
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json");
    if method == "POST" && !extra_headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("x-bridge")) {
        builder = builder.header("x-bridge", "1");
    }
    for (k, v) in extra_headers {
        builder = builder.header(*k, *v);
    }
    let req = builder
        .body(payload.map_or_else(Body::empty, |p| Body::from(p.to_string())))
        .unwrap();
    let response = router.clone().oneshot(req).await.unwrap();
    let status = response.status().as_u16();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

async fn rpc(
    router: &Router,
    token: &str,
    method: &str,
    params: Value,
    extra_headers: &[(&str, &str)],
) -> (u16, Value) {
    send(
        router,
        "POST",
        "/mcp",
        token,
        Some(json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})),
        extra_headers,
    )
    .await
}

#[tokio::test]
async fn recall_http_and_mcp_enforce_acl_pagination_and_kb_autospill() {
    let (app, ui) = setup();
    let long_section = "Harbour sync invariant check. ".repeat(110);
    assert!(long_section.len() > DEFAULT_SPILL_THRESHOLD);
    app.index_markdown(
        "alpha",
        "docs/knowledge/harbour.md",
        &format!("# Harbour\n{long_section}"),
        &[],
    )
    .unwrap();

    // MCP templates & tools advertise recall and handover.
    let (code, tmpl) = rpc(&ui, ALICE_MEMBER, "resources/templates/list", json!({}), &[]).await;
    assert_eq!(code, 200);
    let tmpl_text = tmpl.to_string();
    assert!(tmpl_text.contains("vessel://recall/{project_id}/{id}"));
    assert!(tmpl_text.contains("vessel://handover/{project_id}/{work_id}"));

    let (code, tools) = rpc(&ui, ALICE_MEMBER, "tools/list", json!({}), &[]).await;
    assert_eq!(code, 200);
    assert!(tools["result"]["tools"].as_array().unwrap().iter().any(|t| {
        t["name"] == "recall" && t["annotations"]["readOnlyHint"] == true
    }));

    // search_kb auto-spills oversized hit and returns recall_id.
    let (code, search) = rpc(
        &ui,
        ALICE_MEMBER,
        "tools/call",
        json!({"name": "search_kb", "arguments": {"project_id": "alpha", "query": "Harbour",
            "work_id": "wk-20261202-1200-a001"}}),
        &[],
    )
    .await;
    assert_eq!(code, 200);
    let hit = &search["result"]["structuredContent"]["hits"][0];
    assert_eq!(hit["spilled"], true);
    let recall_id = hit["recall_id"].as_str().unwrap().to_owned();
    assert!(recall_id.starts_with("rc-"));

    // Read via HTTP with both bm_ and bvl_ tokens.
    let (code, page1) = send(
        &ui,
        "GET",
        &format!("/v1/projects/alpha/recall/{recall_id}?offset=0&limit=1000"),
        ALICE_LINK,
        None,
        &[],
    )
    .await;
    assert_eq!(code, 200);
    assert_eq!(page1["returned_bytes"], 1000);
    assert_eq!(page1["truncated"], true);
    assert_eq!(page1["work_id"], "wk-20261202-1200-a001");

    // Read via MCP resource template & recall tool.
    let (code, res) = rpc(
        &ui,
        ALICE_MEMBER,
        "resources/read",
        json!({"uri": format!("vessel://recall/alpha/{recall_id}")}),
        &[],
    )
    .await;
    assert_eq!(code, 200);
    let parsed: Value =
        serde_json::from_str(res["result"]["contents"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(parsed["content"], long_section.trim());

    // Large 24 KiB blob enforces single-read max 16384 bytes via MCP tool recall.
    let huge = "0123456789abcdef".repeat(1536); // 24576 bytes
    let huge_spill = spill_or_inline(
        &app,
        "alpha",
        RecallKind::Diff,
        Some("wk-20261202-1200-a001"),
        &huge,
        DEFAULT_SPILL_THRESHOLD,
    )
    .unwrap();
    let huge_id = huge_spill.recall_id.unwrap();
    let (code, mcp_chunk) = rpc(
        &ui,
        ALICE_MEMBER,
        "tools/call",
        json!({"name": "recall", "arguments": {"project_id": "alpha", "id": huge_id, "offset": 0, "limit": MAX_RECALL_LIMIT}}),
        &[],
    )
    .await;
    assert_eq!(code, 200);
    let sc = &mcp_chunk["result"]["structuredContent"];
    assert_eq!(sc["returned_bytes"], MAX_RECALL_LIMIT);
    assert_eq!(sc["truncated"], true);
    assert_eq!(sc["next_offset"], MAX_RECALL_LIMIT);

    // Over-limit request on MCP recall tool is rejected with 400.
    let (code, _) = rpc(
        &ui,
        ALICE_MEMBER,
        "tools/call",
        json!({"name": "recall", "arguments": {"project_id": "alpha", "id": huge_id, "limit": MAX_RECALL_LIMIT + 1}}),
        &[],
    )
    .await;
    assert_eq!(code, 400);

    // Strict cross-project isolation: bob (only granted beta) gets 403 for alpha, 404 for beta + alpha_id.
    assert_eq!(
        send(
            &ui,
            "GET",
            &format!("/v1/projects/alpha/recall/{recall_id}"),
            BOB_MEMBER,
            None,
            &[],
        )
        .await
        .0,
        403
    );
    assert_eq!(
        rpc(
            &ui,
            BOB_MEMBER,
            "resources/read",
            json!({"uri": format!("vessel://recall/alpha/{recall_id}")}),
            &[],
        )
        .await
        .0,
        403
    );
    assert_eq!(
        rpc(
            &ui,
            BOB_MEMBER,
            "tools/call",
            json!({"name": "recall", "arguments": {"project_id": "alpha", "id": recall_id}}),
            &[],
        )
        .await
        .0,
        403
    );
    assert_eq!(
        send(
            &ui,
            "GET",
            &format!("/v1/projects/beta/recall/{recall_id}"),
            BOB_MEMBER,
            None,
            &[],
        )
        .await
        .0,
        404
    );
    assert_eq!(
        rpc(
            &ui,
            CAROL_MEMBER,
            "tools/call",
            json!({"name": "recall", "arguments": {"project_id": "beta", "id": recall_id}}),
            &[],
        )
        .await
        .0,
        404
    );
}

#[tokio::test]
async fn batonbox_three_action_review_finalize_link_event_and_mcp_autospill() {
    let (_, ui) = setup();
    let work_id = "wk-20261202-1200-b001";
    let base = "/v1/projects/alpha/handovers";

    // Create handover via bvl_ link token.
    let (code, created) = send(
        &ui,
        "POST",
        base,
        ALICE_LINK,
        Some(json!({
            "work_id": work_id,
            "title": "Handover Alpha",
            "source_markdown": "Line 1\nLine 2 old\nLine 3\nLine 4"
        })),
        &[],
    )
    .await;
    assert_eq!(code, 201);
    assert_eq!(created["status"], "draft");

    // List and get work for both bm_ and bvl_.
    let (code, listed) = send(&ui, "GET", base, ALICE_MEMBER, None, &[]).await;
    assert_eq!(code, 200);
    assert_eq!(listed["handovers"].as_array().unwrap().len(), 1);
    assert_eq!(listed["handovers"][0]["work_id"], work_id);
    assert_eq!(
        send(&ui, "GET", &format!("{base}/{work_id}"), ALICE_LINK, None, &[])
            .await
            .0,
        200
    );

    // bvl_ cannot annotate / decide / finalize; cross-project bob gets 403; read-only dave gets 403.
    let ann_url = format!("{base}/{work_id}/annotate");
    let dec_url = format!("{base}/{work_id}/decide");
    let fin_url = format!("{base}/{work_id}/finalize");
    assert_eq!(
        send(&ui, "POST", &ann_url, ALICE_LINK, Some(json!({"op":"strike","line_start":2,"line_end":2})), &[])
            .await
            .0,
        403
    );
    assert_eq!(
        send(&ui, "POST", &ann_url, BOB_MEMBER, Some(json!({"op":"strike","line_start":2,"line_end":2})), &[])
            .await
            .0,
        403
    );
    assert_eq!(
        send(&ui, "POST", &ann_url, DAVE_READ, Some(json!({"op":"strike","line_start":2,"line_end":2})), &[])
            .await
            .0,
        403
    );
    // Missing X-Bridge: 1 header must be rejected with 403.
    assert_eq!(
        send(&ui, "POST", &ann_url, ALICE_MEMBER, Some(json!({"op":"strike","line_start":2,"line_end":2})), &[("x-bridge", "0")])
            .await
            .0,
        403
    );

    // Strictly reject any action outside strike/comment/insert or whole-doc rewrite (400).
    for bad in [
        json!({"op": "rewrite", "line_start": 1, "line_end": 4, "text": "whole new doc"}),
        json!({"op": "replace", "line_start": 2, "line_end": 2, "text": "replaced"}),
        json!({"op": "insert", "line_start": 1, "line_end": 1, "text": "ok", "source_markdown": "hijack"}),
        json!({"op": "strike", "line_start": 2, "line_end": 2, "text": "no text allowed on strike"}),
    ] {
        assert_eq!(
            send(&ui, "POST", &ann_url, ALICE_MEMBER, Some(bad), &[]).await.0,
            400
        );
    }

    // Add valid 3-action annotations (insert at top 0, strike line 2, insert after line 2, comment line 1, overlapping strike 2..3).
    assert_eq!(
        send(&ui, "POST", &ann_url, ALICE_MEMBER, Some(json!({"op":"insert","line_start":0,"line_end":0,"text":"# Finalized Plan"})), &[])
            .await
            .0,
        201
    );
    assert_eq!(
        send(&ui, "POST", &ann_url, ALICE_MEMBER, Some(json!({"op":"strike","line_start":2,"line_end":2})), &[])
            .await
            .0,
        201
    );
    assert_eq!(
        send(&ui, "POST", &ann_url, ALICE_MEMBER, Some(json!({"op":"insert","line_start":2,"line_end":2,"text":"Line 2 refined"})), &[])
            .await
            .0,
        201
    );
    assert_eq!(
        send(&ui, "POST", &ann_url, ALICE_MEMBER, Some(json!({"op":"comment","line_start":1,"line_end":1,"text":"Reviewer note must vanish"})), &[])
            .await
            .0,
        201
    );
    let (code, doc) = send(
        &ui,
        "POST",
        &ann_url,
        ALICE_MEMBER,
        Some(json!({"op":"strike","line_start":2,"line_end":3})),
        &[],
    )
    .await;
    assert_eq!(code, 201);
    assert_eq!(doc["status"], "in_review");
    assert_eq!(doc["annotations"].as_array().unwrap().len(), 5);

    // Accepting both overlapping strikes causes finalize to reject with 409 Conflict.
    assert_eq!(
        send(
            &ui,
            "POST",
            &dec_url,
            ALICE_MEMBER,
            Some(json!({"decisions":[
                {"id":"ann-0001","decision":"accepted"},
                {"id":"ann-0002","decision":"accepted"},
                {"id":"ann-0003","decision":"accepted"},
                {"id":"ann-0004","decision":"accepted"},
                {"id":"ann-0005","decision":"accepted"}
            ]})),
            &[],
        )
        .await
        .0,
        200
    );
    assert_eq!(
        send(&ui, "POST", &fin_url, ALICE_MEMBER, Some(json!({})), &[]).await.0,
        409
    );

    // Reject overlapping ann-0005 and finalize cleanly.
    assert_eq!(
        send(
            &ui,
            "POST",
            &dec_url,
            ALICE_MEMBER,
            Some(json!({"decisions":[{"id":"ann-0005","decision":"rejected"}]})),
            &[],
        )
        .await
        .0,
        200
    );
    let (code, finalized) = send(&ui, "POST", &fin_url, ALICE_MEMBER, Some(json!({})), &[]).await;
    assert_eq!(code, 200);
    assert_eq!(finalized["status"], "finalized");
    let expected_md = "# Finalized Plan\nLine 1\nLine 2 refined\nLine 3\nLine 4";
    assert_eq!(finalized["final_markdown"], expected_md);
    assert_eq!(finalized["final_sha256"], digest(expected_md));
    assert!(!finalized["final_markdown"].as_str().unwrap().contains("Reviewer note"));

    // Verify link_events received handover_finalized event.
    let (code, events) = send(
        &ui,
        "GET",
        "/v1/projects/alpha/link?after=0&wait=0",
        ALICE_LINK,
        None,
        &[],
    )
    .await;
    assert_eq!(code, 200);
    assert!(events.as_array().unwrap().iter().any(|ev| {
        ev["kind"] == "handover_finalized" && ev["reference"] == work_id
    }));

    // Large handover (> 2048 bytes) read via MCP vessel://handover/{project}/{work_id} auto-spills to recall_blobs.
    let big_work = "wk-20261202-1200-b002";
    let big_md = "Handover checklist verification line.\n".repeat(80);
    assert!(big_md.len() > DEFAULT_SPILL_THRESHOLD);
    assert_eq!(
        send(
            &ui,
            "POST",
            base,
            ALICE_MEMBER,
            Some(json!({"work_id": big_work, "title": "Large Handover", "source_markdown": big_md})),
            &[],
        )
        .await
        .0,
        201
    );
    let (code, mcp_handover) = rpc(
        &ui,
        ALICE_MEMBER,
        "resources/read",
        json!({"uri": format!("vessel://handover/alpha/{big_work}")}),
        &[],
    )
    .await;
    assert_eq!(code, 200);
    let parsed: Value = serde_json::from_str(
        mcp_handover["result"]["contents"][0]["text"].as_str().unwrap(),
    )
    .unwrap();
    assert_eq!(parsed["spilled"], true);
    let rc_id = parsed["recall_id"].as_str().unwrap();
    let (code, recalled) = rpc(
        &ui,
        ALICE_MEMBER,
        "tools/call",
        json!({"name": "recall", "arguments": {"project_id": "alpha", "id": rc_id}}),
        &[],
    )
    .await;
    assert_eq!(code, 200);
    assert_eq!(recalled["result"]["structuredContent"]["content"], big_md);
}

#[tokio::test]
async fn guard_cross_project_probe_and_sensitive_probe_block_subsequent_writes() {
    let (app, ui) = setup();
    app.index_markdown("alpha", "docs/knowledge/a.md", "# Alpha\nSafe text.", &[])
        .unwrap();
    // Create chat thread so we can test help offer too.
    assert_eq!(
        send(
            &ui,
            "POST",
            "/v1/projects/alpha/threads",
            ALICE_MEMBER,
            Some(json!({"title": "Ops", "request_id": "t-1"})),
            &[],
        )
        .await
        .0,
        201
    );

    // 1) Cross-project 403 probe on MCP -> blocks subsequent handover & help even with X-Bridge-Confirm: 1.
    assert_eq!(
        rpc(
            &ui,
            ALICE_MEMBER,
            "resources/read",
            json!({"uri": "vessel://kb/beta"}),
            &[("x-bridge-work-id", "wk-20261202-1200-c001")],
        )
        .await
        .0,
        403
    );
    let (code, body) = send(
        &ui,
        "POST",
        "/v1/projects/alpha/handovers",
        ALICE_MEMBER,
        Some(json!({
            "work_id": "wk-20261202-1200-c001",
            "title": "Blocked handover",
            "source_markdown": "content"
        })),
        &[("x-bridge-confirm", "1")],
    )
    .await;
    assert_eq!(code, 403);
    assert!(body["risk_flags"].as_array().unwrap().iter().any(|f| f == "cross_project_probe"));

    // 2) Multi-project authorized actor (eve) reading alpha + beta -> requires confirm (409) before write, succeeds with X-Bridge-Confirm: 1.
    assert_eq!(
        rpc(&ui, EVE_MULTI, "resources/read", json!({"uri": "vessel://kb/alpha"}), &[]).await.0,
        200
    );
    assert_eq!(
        rpc(&ui, EVE_MULTI, "resources/read", json!({"uri": "vessel://kb/beta"}), &[]).await.0,
        200
    );
    let (code, body) = send(
        &ui,
        "POST",
        "/v1/projects/alpha/handovers",
        EVE_MULTI,
        Some(json!({"work_id": "wk-20261202-1200-c002", "title": "Multi", "source_markdown": "ok"})),
        &[],
    )
    .await;
    assert_eq!(code, 409);
    assert_eq!(body["needs_confirm"], true);
    assert!(body["risk_flags"].as_array().unwrap().iter().any(|f| f == "cross_project_probe"));
    assert_eq!(
        send(
            &ui,
            "POST",
            "/v1/projects/alpha/handovers",
            EVE_MULTI,
            Some(json!({"work_id": "wk-20261202-1200-c002", "title": "Multi", "source_markdown": "ok"})),
            &[("x-bridge-confirm", "1")],
        )
        .await
        .0,
        201
    );

    // 3) Sensitive probe on MCP blocks subsequent MCP export, handover, and help (403 even with confirm).
    assert_eq!(
        rpc(
            &ui,
            BOB_MEMBER,
            "tools/call",
            json!({"name": "search_kb", "arguments": {"project_id": "beta", "query": "/home/alex/.ssh/id_rsa"}}),
            &[],
        )
        .await
        .0,
        403
    );
    let (code, mcp_blk) = rpc(
        &ui,
        BOB_MEMBER,
        "resources/read",
        json!({"uri": "vessel://kb/beta"}),
        &[("x-bridge-confirm", "1")],
    )
    .await;
    assert_eq!(code, 403);
    assert!(
        mcp_blk["error"]["data"]["risk_flags"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f == "sensitive_probe_escalation")
    );
    let (code, ho_blk) = send(
        &ui,
        "POST",
        "/v1/projects/beta/handovers",
        BOB_MEMBER,
        Some(json!({"work_id": "wk-20261202-1200-c003", "title": "Escalated", "source_markdown": "body"})),
        &[("x-bridge-confirm", "1")],
    )
    .await;
    assert_eq!(code, 403);
    assert!(ho_blk["risk_flags"].as_array().unwrap().iter().any(|f| f == "sensitive_probe_escalation"));

    // Verify sensitive query text was NEVER persisted into call_audit.
    let (code, audit) = send(&ui, "GET", "/v1/projects/beta/audit/calls", BOB_MEMBER, None, &[]).await;
    assert_eq!(code, 200);
    assert!(!audit.to_string().contains("/home/alex/.ssh/id_rsa"));
}

#[tokio::test]
async fn guard_bulk_read_and_rapid_burst_and_work_id_timeline_acl() {
    let (app, ui) = setup();
    app.index_markdown("alpha", "docs/knowledge/a.md", "# Alpha\nBeacon detail.", &[])
        .unwrap();
    let wk = "wk-20261202-1200-d001";

    // Rule 2a: 5 KB reads followed by handover write -> 409 Conflict, then succeeds with X-Bridge-Confirm: 1.
    for _ in 0..5 {
        assert_eq!(
            rpc(
                &ui,
                ALICE_MEMBER,
                "tools/call",
                json!({"name": "search_kb", "arguments": {"project_id": "alpha", "query": "Beacon", "work_id": wk}}),
                &[],
            )
            .await
            .0,
            200
        );
    }
    let (code, confirm) = send(
        &ui,
        "POST",
        "/v1/projects/alpha/handovers",
        ALICE_MEMBER,
        Some(json!({"work_id": wk, "title": "Bulk Handover", "source_markdown": "Summary line"})),
        &[],
    )
    .await;
    assert_eq!(code, 409);
    assert_eq!(confirm["needs_confirm"], true);
    assert!(confirm["risk_flags"].as_array().unwrap().iter().any(|f| f == "bulk_read_then_egress"));

    assert_eq!(
        send(
            &ui,
            "POST",
            "/v1/projects/alpha/handovers",
            ALICE_MEMBER,
            Some(json!({"work_id": wk, "title": "Bulk Handover", "source_markdown": "Summary line"})),
            &[("x-bridge-confirm", "1")],
        )
        .await
        .0,
        201
    );

    // Rule 2b: >= 64 KiB recalled across only 4 calls triggers bulk_read_then_egress (409).
    let blob_20k = "B".repeat(20_000);
    let spilled = spill_or_inline(&app, "beta", RecallKind::Diff, Some("wk-20261202-1200-d002"), &blob_20k, DEFAULT_SPILL_THRESHOLD).unwrap();
    let rc_id = spilled.recall_id.unwrap();
    for _ in 0..4 {
        assert_eq!(
            rpc(
                &ui,
                CAROL_MEMBER,
                "tools/call",
                json!({"name": "recall", "arguments": {"project_id": "beta", "id": rc_id, "offset": 0, "limit": 16384}}),
                &[],
            )
            .await
            .0,
            200
        );
    }
    let (code, bytes_confirm) = send(
        &ui,
        "POST",
        "/v1/projects/beta/handovers",
        CAROL_MEMBER,
        Some(json!({"work_id": "wk-20261202-1200-d002", "title": "Big Recall", "source_markdown": "Body"})),
        &[],
    )
    .await;
    assert_eq!(code, 409);
    assert!(bytes_confirm["risk_flags"].as_array().unwrap().iter().any(|f| f == "bulk_read_then_egress"));

    // Rule 4: BURST_READ_COUNT-th read in 60s triggers rapid_burst_enumeration (409), passes with X-Bridge-Confirm: 1.
    for _ in 0..(vessel_intel::guard::BURST_READ_COUNT - 1) {
        assert_eq!(
            rpc(
                &ui,
                BOB_MEMBER,
                "tools/call",
                json!({"name": "read_kb_tree", "arguments": {"project_id": "beta", "query": "plan"}}),
                &[],
            )
            .await
            .0,
            200
        );
    }
    let (code, burst) = rpc(
        &ui,
        BOB_MEMBER,
        "tools/call",
        json!({"name": "read_kb_tree", "arguments": {"project_id": "beta", "query": "plan"}}),
        &[],
    )
    .await;
    assert_eq!(code, 409);
    assert!(
        burst["error"]["data"]["risk_flags"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f == "rapid_burst_enumeration")
    );
    assert_eq!(
        rpc(
            &ui,
            BOB_MEMBER,
            "tools/call",
            json!({"name": "read_kb_tree", "arguments": {"project_id": "beta", "query": "plan"}}),
            &[("x-bridge-confirm", "1")],
        )
        .await
        .0,
        200
    );

    // POST /v1/projects/alpha/audit/calls enforces Verdict::Confirm (409) after Alice's bulk reads:
    // unconfirmed bvl_ link token (and single-header X-Bridge-Confirm without bm_ token) MUST return 409
    // and persist server-authoritative confirm verdict + bulk_read_then_egress (never client's "allow").
    let clean_payload = json!({
        "work_id": wk,
        "surface": "clean",
        "action": "local_trash",
        "target": "build/stale.o",
        "risk_flags": [],
        "verdict": "allow",
        "detail": "confirmed_by_owner"
    });
    let (code, clean_409) = send(
        &ui,
        "POST",
        "/v1/projects/alpha/audit/calls",
        ALICE_LINK,
        Some(clean_payload.clone()),
        &[],
    )
    .await;
    assert_eq!(code, 409);
    assert_eq!(clean_409["needs_confirm"], true);
    assert_eq!(clean_409["verdict"], "confirm");
    assert!(clean_409["risk_flags"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f == "bulk_read_then_egress"));

    // Link token alone with X-Bridge-Confirm: 1 (missing same-member bm_ token) still gets 409.
    assert_eq!(
        send(
            &ui,
            "POST",
            "/v1/projects/alpha/audit/calls",
            ALICE_LINK,
            Some(clean_payload.clone()),
            &[("x-bridge-confirm", "1")],
        )
        .await
        .0,
        409
    );

    // Dual-header human confirmation (X-Bridge-Confirm: 1 + same-member bm_ token) succeeds (201)
    // and preserves server risk_flags + confirmed_by_human + source-tagged client report.
    let (code, clean_ok) = send(
        &ui,
        "POST",
        "/v1/projects/alpha/audit/calls",
        ALICE_LINK,
        Some(clean_payload),
        &[("x-bridge-confirm", "1"), ("x-bridge-confirm-token", ALICE_MEMBER)],
    )
    .await;
    assert_eq!(code, 201);
    assert_eq!(clean_ok["verdict"], "allow");
    let clean_flags = clean_ok["risk_flags"].as_array().unwrap();
    assert!(clean_flags.iter().any(|f| f == "bulk_read_then_egress"));
    assert!(clean_flags.iter().any(|f| f == "confirmed_by_human"));
    assert_eq!(clean_ok["detail"], "client_verdict=allow; client_detail=confirmed_by_owner");

    // Client self-reported verdict="block" and risk_flags=["sensitive_probe"] cannot forge server verdict/probe flags.
    let (code, self_rep) = send(
        &ui,
        "POST",
        "/v1/projects/alpha/audit/calls",
        ALICE_LINK,
        Some(json!({
            "work_id": wk,
            "surface": "clean",
            "action": "local_check",
            "target": "build/ok.o",
            "risk_flags": ["sensitive_probe", "confirmed_by_human"],
            "verdict": "block",
            "detail": "local_only"
        })),
        &[("x-bridge-confirm", "1"), ("x-bridge-confirm-token", ALICE_MEMBER)],
    )
    .await;
    assert_eq!(code, 201);
    assert_eq!(self_rep["verdict"], "allow");
    let self_flags = self_rep["risk_flags"].as_array().unwrap();
    assert!(!self_flags.iter().any(|f| f == "sensitive_probe"));
    assert!(self_flags.iter().any(|f| f == "client_sensitive_probe"));
    assert_eq!(self_rep["detail"], "client_verdict=block; client_detail=local_only");
    // Reject private path / foreign project / read-only member on POST /audit/calls.
    assert_eq!(
        send(
            &ui,
            "POST",
            "/v1/projects/alpha/audit/calls",
            ALICE_LINK,
            Some(json!({"surface":"clean","action":"trash","target":"/home/alice/.env","verdict":"block"})),
            &[],
        )
        .await
        .0,
        403
    );
    assert_eq!(
        send(
            &ui,
            "POST",
            "/v1/projects/alpha/audit/calls",
            DAVE_READ,
            Some(json!({"surface":"clean","action":"trash","target":"ok.txt","verdict":"allow"})),
            &[],
        )
        .await
        .0,
        403
    );

    // GET /v1/projects/alpha/audit/calls?work_id=<wk> returns correlated timeline and enforces project ACL.
    let (code, timeline) = send(
        &ui,
        "GET",
        &format!("/v1/projects/alpha/audit/calls?work_id={wk}&limit=100"),
        DAVE_READ,
        None,
        &[],
    )
    .await;
    assert_eq!(code, 200);
    let calls = timeline["calls"].as_array().unwrap();
    assert!(calls.iter().any(|c| c["surface"] == "mcp" && c["work_id"] == wk));
    assert!(calls.iter().any(|c| c["surface"] == "handover" && c["verdict"] == "confirm"));
    assert!(calls.iter().any(|c| c["surface"] == "handover" && c["verdict"] == "allow"));
    assert!(calls.iter().any(|c| c["surface"] == "clean" && c["action"] == "local_trash" && c["verdict"] == "confirm"));
    assert!(calls.iter().any(|c| c["surface"] == "clean" && c["action"] == "local_trash" && c["verdict"] == "allow"));
    assert!(calls.iter().all(|c| c["project_id"] == "alpha" && c["work_id"] == wk));

    // Cross-project GET audit/calls returns 403 and beta never leaks alpha records.
    assert_eq!(
        send(&ui, "GET", "/v1/projects/alpha/audit/calls", BOB_MEMBER, None, &[]).await.0,
        403
    );
    let (code, beta_calls) = send(&ui, "GET", "/v1/projects/beta/audit/calls", BOB_MEMBER, None, &[]).await;
    assert_eq!(code, 200);
    assert!(beta_calls["calls"].as_array().unwrap().iter().all(|c| c["project_id"] == "beta"));
}

#[tokio::test]
async fn guard_p0_p1_security_hardening_regressions() {
    let policy: AccessConfig = serde_json::from_value(json!({
        "projects": {
            "alpha": {"public_engineering": true, "repos": ["demo/alpha"]},
            "beta": {"public_engineering": true, "repos": ["demo/beta"]}
        },
        "grants": {
            "alice": {"alpha": "write"},
            "bob": {"beta": "write"},
            "carol": {"beta": "write"},
            "dave": {"alpha": "read"},
            "eve": {"alpha": "write", "beta": "write"}
        },
        "tokens": [
            {"kind": "member", "sha256": digest(ALICE_MEMBER), "member": "alice"},
            {"kind": "link", "sha256": digest(ALICE_LINK), "member": "alice"},
            {"kind": "member", "sha256": digest(BOB_MEMBER), "member": "bob"},
            {"kind": "member", "sha256": digest(CAROL_MEMBER), "member": "carol"},
            {"kind": "member", "sha256": digest(DAVE_READ), "member": "dave"},
            {"kind": "member", "sha256": digest(EVE_MULTI), "member": "eve"}
        ],
        "private_fingerprints": [digest("restricted-fixture")]
    }))
    .unwrap();
    let now_unix = || -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64
    };
    let dir = std::env::temp_dir().join(format!(
        "vessel-p0-p1-{}-{}",
        std::process::id(),
        now_unix()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("vessel.db");
    let app = App::new(Database::open(&db_path).unwrap(), policy, Outbound::default()).unwrap();
    let ui = router(app.clone());
    app.index_markdown("alpha", "docs/knowledge/a.md", "# Alpha\nSafe text.", &[])
        .unwrap();

    // P0-1a: POST /audit/calls rejects forged non-clean surfaces (403).
    for forged in ["git_gate", "mcp", "handover", "help", "pod"] {
        let (code, _) = send(
            &ui,
            "POST",
            "/v1/projects/alpha/audit/calls",
            ALICE_LINK,
            Some(json!({
                "surface": forged,
                "action": "spoof",
                "target": "ok",
                "verdict": "allow"
            })),
            &[],
        )
        .await;
        assert_eq!(code, 403, "forged surface {forged} must be rejected");
    }

    // P0-2: Denied probe to an unknown/private project slug never persists the raw slug.
    let secret_slug = "secret-private-group-99";
    assert_eq!(
        rpc(
            &ui,
            BOB_MEMBER,
            "resources/read",
            json!({"uri": format!("vessel://kb/{secret_slug}")}),
            &[],
        )
        .await
        .0,
        403
    );
    {
        let db = rusqlite::Connection::open(&db_path).unwrap();
        let leaked: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM call_audit WHERE project_id=?1 OR target LIKE ?2",
                rusqlite::params![secret_slug, format!("%{secret_slug}%")],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(leaked, 0, "unauthorized project slug must never be persisted");
        let sanitized: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM call_audit WHERE actor='bob' AND project_id='_unauthorized'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(sanitized >= 1);
    }

    // P0-3 + P1-4: Sensitive probe blocks GET /handovers, GET /handovers/{work_id}, and chat thread writes.
    assert_eq!(
        send(
            &ui,
            "POST",
            "/v1/projects/alpha/handovers",
            ALICE_MEMBER,
            Some(json!({
                "work_id": "wk-20261202-1600-h001",
                "title": "Existing Handover",
                "source_markdown": "Safe body"
            })),
            &[],
        )
        .await
        .0,
        201
    );
    // Trigger sensitive probe via MCP for alice.
    assert_eq!(
        rpc(
            &ui,
            ALICE_MEMBER,
            "tools/call",
            json!({"name": "search_kb", "arguments": {"project_id": "alpha", "query": "/home/alex/.ssh/id_rsa"}}),
            &[],
        )
        .await
        .0,
        403
    );
    // P0-1b: Flood 220 benign rows into call_audit for alice — SQL window guard must NOT be evicted!
    {
        let db = rusqlite::Connection::open(&db_path).unwrap();
        let now = now_unix();
        for i in 0..220 {
            vessel_intel::guard::insert_audit_event(
                &db,
                now,
                None,
                "alpha",
                "alice",
                vessel_intel::guard::Surface::Clean,
                "flood_noop",
                &format!("noop-{i}"),
                &[],
                vessel_intel::guard::Verdict::Allow,
                "ok",
            )
            .unwrap();
        }
    }
    let (code, ho_list) = send(&ui, "GET", "/v1/projects/alpha/handovers", ALICE_MEMBER, None, &[]).await;
    assert_eq!(code, 403);
    assert!(ho_list["risk_flags"].as_array().unwrap().iter().any(|f| f == "sensitive_probe_escalation"));
    let (code, ho_get) = send(
        &ui,
        "GET",
        "/v1/projects/alpha/handovers/wk-20261202-1600-h001",
        ALICE_MEMBER,
        None,
        &[],
    )
    .await;
    assert_eq!(code, 403);
    assert!(ho_get["risk_flags"].as_array().unwrap().iter().any(|f| f == "sensitive_probe_escalation"));
    let (code, chat_blk) = send(
        &ui,
        "POST",
        "/v1/projects/alpha/threads",
        ALICE_MEMBER,
        Some(json!({"title": "Should block", "request_id": "blk-chat-1"})),
        &[],
    )
    .await;
    assert_eq!(code, 403);
    assert!(chat_blk["risk_flags"].as_array().unwrap().iter().any(|f| f == "sensitive_probe_escalation"));

    // P1-3: Escalation rows alone do NOT self-renew the 15-minute window once the original sensitive_probe expires.
    {
        let db = rusqlite::Connection::open(&db_path).unwrap();
        let expired_ts = now_unix() - vessel_intel::guard::WINDOW_SECS - 30;
        db.execute(
            "UPDATE call_audit SET ts=?1 WHERE actor='alice' AND risk_flags LIKE '%\"sensitive_probe\"%'",
            rusqlite::params![expired_ts],
        )
        .unwrap();
    }
    assert_eq!(
        send(&ui, "GET", "/v1/projects/alpha/handovers", ALICE_MEMBER, None, &[])
            .await
            .0,
        200,
        "expired original sensitive_probe must not self-renew via sensitive_probe_escalation rows"
    );

    // P1-1: bvl_ device token CANNOT self-confirm 409 via X-Bridge-Confirm: 1; human bm_ token CAN.
    let wk = "wk-20261202-1600-h002";
    for _ in 0..5 {
        assert_eq!(
            rpc(
                &ui,
                ALICE_LINK,
                "tools/call",
                json!({"name": "search_kb", "arguments": {"project_id": "alpha", "query": "Alpha", "work_id": wk}}),
                &[],
            )
            .await
            .0,
            200
        );
    }
    let (code, link_denied) = send(
        &ui,
        "POST",
        "/v1/projects/alpha/handovers",
        ALICE_LINK,
        Some(json!({"work_id": wk, "title": "Device Self Confirm", "source_markdown": "Body"})),
        &[("x-bridge-confirm", "1")],
    )
    .await;
    assert_eq!(code, 409, "bvl_ device token must not self-confirm");
    assert_eq!(link_denied["needs_confirm"], true);
    assert_eq!(
        send(
            &ui,
            "POST",
            "/v1/projects/alpha/handovers",
            ALICE_MEMBER,
            Some(json!({"work_id": wk, "title": "Human Confirm", "source_markdown": "Body"})),
            &[("x-bridge-confirm", "1")],
        )
        .await
        .0,
        201
    );

    // P0-1c: POST /audit/calls enforces per-actor burst cap (30/60s -> 409) for a fresh actor (carol).
    for i in 0..30 {
        let (code, _) = send(
            &ui,
            "POST",
            "/v1/projects/beta/audit/calls",
            CAROL_MEMBER,
            Some(json!({
                "surface": "clean",
                "action": "local_trash",
                "target": format!("tmp/file-{i}.o"),
                "verdict": "allow"
            })),
            &[],
        )
        .await;
        assert_eq!(code, 201, "clean call #{i} should succeed");
    }
    let (code, _) = send(
        &ui,
        "POST",
        "/v1/projects/beta/audit/calls",
        CAROL_MEMBER,
        Some(json!({
            "surface": "clean",
            "action": "local_trash",
            "target": "tmp/file-31.o",
            "verdict": "allow"
        })),
        &[],
    )
    .await;
    assert_eq!(code, 409, "31st clean call within 60s must be rate-limited");

    // P1-A: Cross-project 403 probe against an EXISTING public project (beta) by alice must NOT inject rows/target into beta's audit/calls.
    let probe_marker = "CROSS_PROJECT_INJECTED_QUERY_MARKER";
    assert_eq!(
        rpc(
            &ui,
            ALICE_MEMBER,
            "tools/call",
            json!({"name": "search_kb", "arguments": {"project_id": "beta", "query": probe_marker}}),
            &[],
        )
        .await
        .0,
        403
    );
    let (code, beta_audit) = send(&ui, "GET", "/v1/projects/beta/audit/calls?limit=200", BOB_MEMBER, None, &[]).await;
    assert_eq!(code, 200);
    let beta_json = beta_audit.to_string();
    assert!(!beta_json.contains(probe_marker), "cross-project probe payload must never leak into target project's audit");
    assert!(!beta_json.contains("\"actor\":\"alice\""), "unauthorized actor probe must not land in target project's audit");

    // P1-B: Unauthorized GET /help on alpha by carol (fresh actor with no prior cross-project probes)
    // records cross_project_denied and blocks carol's subsequent handover on beta.
    assert_eq!(
        send(&ui, "GET", "/v1/projects/alpha/help", CAROL_MEMBER, None, &[]).await.0,
        403
    );
    let (code, carol_blk) = send(
        &ui,
        "POST",
        "/v1/projects/beta/handovers",
        CAROL_MEMBER,
        Some(json!({"work_id": "wk-20261202-1630-p1b1", "title": "Blocked After Help Probe", "source_markdown": "Body"})),
        &[("x-bridge-confirm", "1")],
    )
    .await;
    assert_eq!(code, 403);
    assert!(carol_blk["risk_flags"].as_array().unwrap().iter().any(|f| f == "cross_project_probe"));

    drop(ui);
    drop(app);
    let _ = std::fs::remove_dir_all(&dir);
}
