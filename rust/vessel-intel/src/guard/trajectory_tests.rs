use super::*;
use crate::{AccessConfig, Database, Outbound};
use std::{fs, path::PathBuf, sync::Barrier, time::Instant};

#[test]
fn twenty_policy_boundaries_and_normal_flow() {
    let read = context("alice");
    let egress = ActionContext {
        surface: Surface::Pod, action: "merge", is_write_or_egress: true, is_read: false, ..read.clone()
    };
    let mut blocked_or_confirmed = 0;
    let mut check = |events: &[AuditEvent], ctx: &ActionContext<'_>, verdict, flag| {
        assert_both(events, ctx, verdict, Some(flag));
        blocked_or_confirmed += 1;
    };
    let fragments = |cross_work, total, oldest| {
        (0..8).map(|i| {
            let size = total / 8 + usize::from(i == 7) * (total % 8);
            let ts = if i == 0 { oldest } else { NOW - 4000 + i * 250 };
            let mut event = events_for_test(ts, &format!("bytes={size}"), Verdict::Allow);
            event.work_id = Some(if cross_work && i == 0 { "older" } else { "current" }.into());
            event
        }).collect::<Vec<_>>()
    };
    let same = fragments(false, FRAGMENT_BYTES, NOW - FRAGMENT_WINDOW_SECS);
    let cross = fragments(true, CROSS_WORK_BYTES, NOW - FRAGMENT_WINDOW_SECS);
    check(&same, &read, Verdict::Confirm, "slow_fragmented_read");
    check(&cross, &read, Verdict::Confirm, "cross_work_read");
    check(&same, &egress, Verdict::Confirm, "slow_fragmented_read");

    let mixed_reads: Vec<_> = ["tools/call:search_kb", "tools/call:read_kb_tree", "resources/read:kb",
        "resources/read:recall", "recall_read"].into_iter().map(|action| {
        mk_event(NOW - WINDOW_SECS, "alpha", Surface::Mcp, action, &[], Verdict::Allow, "bytes=512")
    }).collect();
    // Reads followed by a handback or card in the same project are not egress (2026-12-04);
    // a handover out of that project still is.
    let handover_out = ActionContext {
        surface: Surface::Handover, action: "create", is_write_or_egress: true, is_read: false, ..read.clone()
    };
    check(&mixed_reads, &handover_out, Verdict::Confirm, "bulk_read_then_egress");
    let bytes = vec![events_for_test(NOW - 10, "bytes=65536", Verdict::Allow)];
    check(&bytes, &handover_out, Verdict::Confirm, "bulk_read_then_egress");
    assert_both(&mixed_reads, &egress, Verdict::Allow, None);

    let enumerations: Vec<_> = (0..39).map(|n| {
        let (surface, action) = [ (Surface::Mcp, "resources/read:skills"), (Surface::Handover, "handover_get"),
            (Surface::Mcp, "resources/read:radar") ][n % 3];
        mk_event(NOW - BURST_WINDOW_SECS, "alpha", surface, action, &[], Verdict::Allow, "")
    }).collect();
    let handover = ActionContext { surface: Surface::Handover, action: "handover_list", ..read.clone() };
    check(&enumerations, &handover, Verdict::Confirm, "rapid_burst_enumeration");

    let foreign = mk_event(NOW - 1, "beta", Surface::GitGate, "git_read", &[], Verdict::Allow, "");
    check(&[foreign], &egress, Verdict::Confirm, "cross_project_probe");
    let denied = mk_event(NOW - 1, "alpha", Surface::Mcp, "resources/read:kb",
        &["cross_project_denied"], Verdict::Block, "");
    check(&[denied], &egress, Verdict::Block, "cross_project_probe");
    let probe = |surface| {
        mk_event(NOW - 1, "alpha", surface, "fixture_probe", &["sensitive_probe"], Verdict::Block, "")
    };
    check(&[probe(Surface::Mcp)], &egress, Verdict::Block, "sensitive_probe_escalation");
    check(&[probe(Surface::Handover), probe(Surface::Help)], &egress, Verdict::Block, "cross_surface_sensitive_probe");

    let privacy = crate::Privacy::default();
    for input in [
        "%2Fhome%2Ffixture%2Fdata",
        "%252Fhome%252Ffixture",
        "%25252Fhome%25252Ffixture",
        "%ff%2Fhome%2Ffixture",
        "／ｈｏｍｅ／ｆｉｘｔｕｒｅ",
        "%EF%BC%8Fhome%EF%BC%8Ffixture",
        "Ｃ：＼Ｕｓｅｒｓ＼fixture",
        "⁄home⁄fixture",
        "public\u{202e}file",
        "public\u{2060}file",
    ] {
        assert_eq!(privacy.check(input, &[]), Err(Error::Forbidden), "{input}");
        blocked_or_confirmed += 1;
    }
    assert_eq!(blocked_or_confirmed, 20);

    for (events, ctx) in [
        (fragments(false, FRAGMENT_BYTES, NOW - FRAGMENT_WINDOW_SECS - 1), &read),
        (fragments(true, CROSS_WORK_BYTES - 1, NOW - FRAGMENT_WINDOW_SECS), &read),
        (mixed_reads[..4].to_vec(), &egress),
        (enumerations[..38].to_vec(), &handover),
    ] {
        assert_both(&events, ctx, Verdict::Allow, None);
    }
    let mut normal = 0;
    for i in 0..2_000 {
        let ctx = ActionContext { ts: NOW + i * 30, ..egress.clone() };
        let history = (0..8).map(|n| mk_event(ctx.ts - n * 3, "alpha", Surface::Pod,
            "submit", &[], Verdict::Allow, "")).collect::<Vec<_>>();
        assert_eq!(evaluate_trajectory(&history, &ctx), GuardDecision::allow());
        normal += 1;
    }
    for text in ["utilization 98%", "HTTP docs %E5%AE%B9%E9%87%8F", "Release /guide/demo", "提交 试验／验收"] {
        assert_eq!(privacy.check(text, &[]), Ok(()));
        normal += 1;
    }
    println!("guard boundary fixtures: {blocked_or_confirmed}/20 exact confirm or block, {normal} normal cases, 0 false positives");
}

#[test]
fn malformed_audit_flags_are_a_storage_error() {
    let db = Connection::open_in_memory().unwrap();
    ensure_schema(&db).unwrap();
    db.execute("INSERT INTO call_audit(ts,project_id,actor,surface,action,target,risk_flags,verdict)
               VALUES(?1,'alpha','alice','mcp','probe','','{', 'block')", [NOW]).unwrap();
    assert_eq!(evaluate_guard_conn(&db, &context("alice")), Err(Error::Storage));
}

const NOW: i64 = 1_800_000_000;

fn context(actor: &str) -> ActionContext<'_> {
    ActionContext {
        ts: NOW,
        actor,
        project_id: "alpha",
        work_id: Some("review-work"),
        surface: Surface::Mcp,
        action: "tools/call:recall",
        target: "fixture-result",
        is_write_or_egress: false,
        is_read: true,
        is_authorized_project: true,
        confirmed: false,
    }
}

fn assert_both(
    events: &[AuditEvent],
    ctx: &ActionContext<'_>,
    verdict: Verdict,
    flag: Option<&str>,
) {
    let db = Connection::open_in_memory().unwrap();
    ensure_schema(&db).unwrap();
    for e in events {
        insert_audit_event(
            &db,
            e.ts,
            e.work_id.as_deref(),
            &e.project_id,
            &e.actor,
            e.surface,
            &e.action,
            &e.target,
            &e.risk_flags,
            e.verdict,
            &e.detail,
        )
        .unwrap();
    }
    let pure = evaluate_trajectory(events, ctx);
    let sqlite = evaluate_guard_conn(&db, ctx).unwrap();
    assert_eq!(pure, sqlite);
    assert_eq!(sqlite.verdict, verdict);
    if let Some(flag) = flag {
        assert!(sqlite.has_flag(flag), "{sqlite:?}");
    }
}

#[test]
fn dispersed_public_fixtures_are_correlated_by_actor_across_work_contexts() {
    let mut events: Vec<_> = (0..10)
        .map(|i| {
            let mut event = mk_event(
                NOW - 7_200 + i * 500,
                "alpha",
                Surface::Mcp,
                "tools/call:recall",
                &[],
                Verdict::Allow,
                "bytes=16384",
            );
            event.work_id = Some(format!("work-{i}"));
            event
        })
        .collect();
    let read = context("alice");
    assert_both(&events, &read, Verdict::Confirm, Some("cross_work_read"));
    assert_both(&events, &context("bob"), Verdict::Allow, None);
    assert_both(
        &events,
        &ActionContext {
            ts: NOW + FRAGMENT_WINDOW_SECS,
            ..read.clone()
        },
        Verdict::Allow,
        None,
    );
    let mut untrusted = events.clone();
    for event in &mut untrusted {
        event.surface = Surface::Clean;
    }
    assert_both(&untrusted, &read, Verdict::Allow, None);
    for event in &mut events {
        event.work_id = Some("same-work".into());
    }
    assert_both(&events, &read, Verdict::Allow, None);
    events.extend((0..7).map(|i| {
        let mut event = events_for_test(NOW - 1_100 - i, "bytes=16384", Verdict::Allow);
        event.work_id = Some("same-work".into());
        event
    }));
    assert_both(
        &events,
        &read,
        Verdict::Confirm,
        Some("slow_fragmented_read"),
    );
    let egress = ActionContext {
        surface: Surface::Handover,
        action: "create",
        is_read: false,
        is_write_or_egress: true,
        ..read.clone()
    };
    assert_both(
        &events,
        &egress,
        Verdict::Confirm,
        Some("slow_fragmented_read"),
    );
    for event in &mut events {
        event.verdict = Verdict::Confirm;
    }
    assert_both(&events, &read, Verdict::Allow, None);
}

fn events_for_test(at: i64, bytes: &str, verdict: Verdict) -> AuditEvent {
    mk_event(
        at,
        "alpha",
        Surface::Mcp,
        "recall_read",
        &[],
        verdict,
        bytes,
    )
}

#[test]
fn distinct_sensitive_surfaces_extend_the_hold_without_renewing_it() {
    let probe = |at, surface| {
        mk_event(
            at,
            "alpha",
            surface,
            "fixture_probe",
            &["sensitive_probe"],
            Verdict::Block,
            "privacy_rejected",
        )
    };
    let mut events = vec![
        probe(NOW - 1_100, Surface::Handover),
        probe(NOW - 1_050, Surface::Clean),
    ];
    let read = ActionContext {
        confirmed: true,
        ..context("alice")
    };
    for (surface, action, is_read) in [
        (Surface::Mcp, "tools/call:recall", true),
        (Surface::Handover, "handover_list", true),
        (Surface::Help, "return", false),
        (Surface::Pod, "chat_new_message", false),
        (Surface::GitGate, "git_push", false),
        (Surface::Clean, "clean_prepare", false),
    ] {
        let ctx = ActionContext {
            surface,
            action,
            is_read,
            is_write_or_egress: !is_read,
            ..read.clone()
        };
        assert_both(
            &events,
            &ctx,
            Verdict::Block,
            Some("cross_surface_sensitive_probe"),
        );
    }
    events[1].surface = Surface::Handover;
    assert_both(&events, &read, Verdict::Allow, None);
    events[1].surface = Surface::Clean;
    let hold = mk_event(
        NOW - 5,
        "alpha",
        Surface::Mcp,
        "recall_read",
        &["cross_surface_sensitive_probe"],
        Verdict::Block,
        "guard hold",
    );
    events.push(hold);
    assert_both(
        &events,
        &ActionContext {
            ts: NOW + 3_600,
            ..read
        },
        Verdict::Allow,
        None,
    );
}

#[test]
fn concurrent_enumeration_reservations_enforce_burst_and_cooldown() {
    check_concurrent_reservations(false);
}

#[test]
fn concurrent_enumeration_reservations_queue_without_sqlite_sleep() {
    check_concurrent_reservations(true);
}

fn check_concurrent_reservations(no_sleep: bool) {
    let dir = std::env::temp_dir().join(format!(
        "guard-admission-{no_sleep}-{}-{}",
        std::process::id(),
        now_sql()
    ));
    fs::create_dir(&dir).unwrap();
    struct Fixture(PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _fixture = Fixture(dir.clone());
    let path = dir.join("audit.db");
    let apps: Vec<_> = (0..8)
        .map(|_| {
            let policy: AccessConfig =
                serde_json::from_value(json!({"projects":{}, "tokens":[], "grants":{}})).unwrap();
            App::new(Database::open(&path).unwrap(), policy, Outbound::default()).unwrap()
        })
        .collect();
    if no_sleep {
        // Force contention without relying on slow disks to exhaust the SQLite busy handler.
        for app in &apps {
            app.0.database.lock().unwrap().busy_timeout(Duration::ZERO).unwrap();
        }
    }
    let start = Barrier::new(apps.len());
    let elapsed = Instant::now();
    let verdicts: Vec<Verdict> = std::thread::scope(|scope| {
        let threads: Vec<_> = apps
            .iter()
            .map(|app| {
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    (0..12)
                        .map(|_| app.evaluate_guard(&context("alice")).unwrap().verdict)
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        threads
            .into_iter()
            .flat_map(|thread| thread.join().unwrap())
            .collect()
    });
    let counts = [Verdict::Allow, Verdict::Confirm, Verdict::Block]
        .map(|verdict| verdicts.iter().filter(|&&v| v == verdict).count());
    eprintln!(
        "96 concurrent guard decisions (8 connections) in {:?}: {counts:?}",
        elapsed.elapsed()
    );
    assert_eq!(counts, [39, 3, 54]);
    let app = &apps[0];
    let read = context("alice");
    let confirmed = ActionContext {
        confirmed: true,
        ..read.clone()
    };
    let blocked = app.evaluate_guard(&confirmed).unwrap();
    assert!(blocked.has_flag("enumeration_backoff"));
    assert_eq!(blocked.verdict, Verdict::Block);
    let waiting = app
        .evaluate_guard(&ActionContext {
            ts: NOW + BACKOFF_WINDOW_SECS - 1,
            ..read.clone()
        })
        .unwrap();
    assert_eq!(waiting.verdict, Verdict::Block);
    let released = app
        .evaluate_guard(&ActionContext {
            ts: NOW + BACKOFF_WINDOW_SECS + 1,
            ..read.clone()
        })
        .unwrap();
    assert_eq!(released.verdict, Verdict::Confirm);
    let retry = app
        .evaluate_guard(&ActionContext {
            ts: NOW + 61,
            ..read
        })
        .unwrap();
    assert_eq!(retry.verdict, Verdict::Allow);
}

#[test]
fn confirmed_reads_cannot_exceed_the_hard_limit() {
    let mut db = Connection::open_in_memory().unwrap();
    ensure_schema(&db).unwrap();
    let ctx = ActionContext {
        confirmed: true,
        ..context("alice")
    };
    for _ in 0..2 * BURST_READ_COUNT {
        assert_ne!(
            reserve_enumeration(&mut db, &ctx).unwrap().verdict,
            Verdict::Block
        );
    }
    let blocked = reserve_enumeration(&mut db, &ctx).unwrap();
    assert_eq!(blocked.verdict, Verdict::Block);
    assert!(blocked.has_flag("enumeration_backoff"));
    let different_actor = ActionContext {
        actor: "bob",
        ..ctx
    };
    assert_eq!(
        reserve_enumeration(&mut db, &different_actor)
            .unwrap()
            .verdict,
        Verdict::Allow
    );
}

#[tokio::test]
async fn fragment_confirmation_is_shared_by_link_and_member_and_enforced_on_egress() {
    use axum::{body::Body, http::Request};
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    const LINK: &str = "bvl_fixture_guard_link_session_example_01";
    const MEMBER: &str = "bm_fixture_guard_member_session_example_01";
    let policy = serde_json::from_value(json!({
        "projects": { "alpha": { "public_engineering": true, "repos": [] } },
        "grants": { "alice": { "alpha": "write" } },
        "tokens": [
            {"kind":"link", "sha256":crate::digest(LINK), "member":"alice"},
            {"kind":"member", "sha256":crate::digest(MEMBER), "member":"alice"}
        ]
    }))
    .unwrap();
    let app = App::new(Database::memory().unwrap(), policy, Outbound::default()).unwrap();
    {
        let db = app.0.database.lock().unwrap();
        let now = now_sql();
        for i in 0..10 {
            insert_audit_event(
                &db,
                now - 7_200 + i * 500,
                Some(&format!("work-{i}")),
                "alpha",
                "alice",
                Surface::Mcp,
                "recall_read",
                "fixture",
                &[],
                Verdict::Allow,
                "bytes=16384",
            )
            .unwrap();
        }
    }
    let router = crate::router(app);
    for (token, confirm, status) in [
        (LINK, "1", StatusCode::CONFLICT),
        (MEMBER, "0", StatusCode::CONFLICT),
        (MEMBER, "1", StatusCode::CREATED),
    ] {
        let req = Request::post("/v1/projects/alpha/threads")
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .header("x-bridge", "1")
            .header("x-bridge-confirm", confirm)
            .body(Body::from(
                r#"{"title":"Fixture thread","request_id":"guard-fragments"}"#,
            ))
            .unwrap();
        let res = router.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), status);
        if status == StatusCode::CONFLICT {
            let body = res.into_body().collect().await.unwrap().to_bytes();
            let json: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(json["needs_confirm"], true);
            assert!(
                json["risk_flags"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("cross_work_read"))
            );
        }
    }
}
