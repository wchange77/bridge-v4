//! Opt-in live smoke tests for local `agy` CLI and the model configured via BRIDGE_BRAIN_URL.
//! Run explicitly with:
//! `cargo test --offline --locked --manifest-path desktop/src-tauri/Cargo.toml --test live_stage_a_smoke -- --ignored --nocapture`

use bridge_v4_desktop::{
    agy,
    brain::{self, Brain},
    git::{DiffSummary, FileStat},
};
use std::{path::Path, process::Command, time::Instant};
use tempfile::TempDir;

#[tokio::test]
#[ignore = "requires local agy CLI with active personal login"]
async fn live_agy_probe_and_delegate_smoke() {
    let probe = agy::probe().await;
    eprintln!("LIVE_AGY_PROBE={probe:?}");
    assert!(probe.installed, "expected local agy CLI installed");
    assert!(
        probe.version.as_deref().is_some_and(|v| !v.is_empty()),
        "expected non-empty agy version"
    );
    assert!(probe.acp_supported, "expected `agy acp --help` supported");

    let base = if std::env::temp_dir().as_path().is_dir() {
        std::env::temp_dir().as_path()
    } else {
        Path::new(".")
    };
    let scratch = TempDir::new_in(base).expect("create scratch dir");
    let repo = scratch.path().join("public-demo-repo");
    let state = scratch.path().join("state");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&state).unwrap();

    let status = Command::new("git")
        .current_dir(&repo)
        .args(["init", "-q"])
        .status()
        .expect("git init");
    assert!(status.success());

    let started = Instant::now();
    let result = agy::delegate(
        &state,
        &repo,
        "Reply with exactly one word: OK. Do not read files or run tools.",
        Some("wk-20261202-1735-a001"),
    )
    .await
    .expect("agy::delegate should succeed");
    eprintln!(
        "LIVE_AGY_DELEGATE elapsed={:.2}s ok={} exit={:?} bytes={} truncated={} recall_id={:?} summary={:?}",
        started.elapsed().as_secs_f64(),
        result.ok,
        result.exit_code,
        result.total_bytes,
        result.truncated,
        result.recall_id,
        result.summary.chars().take(160).collect::<String>(),
    );
    assert!(result.ok, "expected agy -p exit 0, got {:?}", result);
    assert!(result.total_bytes > 0, "expected non-empty agy output");
}

#[tokio::test]
#[ignore = "requires model service configured via BRIDGE_BRAIN_URL"]
async fn live_karpo_4b_explain_diff_and_classify_smoke() {
    let url =
        brain::parse_model_url(&std::env::var("BRIDGE_BRAIN_URL").expect("set BRIDGE_BRAIN_URL"))
            .unwrap();
    let summary = DiffSummary {
        files: 2,
        insertions: 48,
        deletions: 12,
        file_list: vec![
            FileStat {
                path: "rust/vessel-intel/src/guard.rs".into(),
                insertions: 36,
                deletions: 10,
            },
            FileStat {
                path: "rust/vessel-intel/tests/v4_inc_vessel.rs".into(),
                insertions: 12,
                deletions: 2,
            },
        ],
        risks: vec!["涉及安全·认证·门卫逻辑".into()],
    };
    let sample_lines = vec![
        "+pub(crate) fn confirmed_header(caller: &Identity, headers: &HeaderMap) -> bool {".into(),
        "+    matches!(caller, Identity::Member(_))".into(),
    ];

    let started = Instant::now();
    let explained = brain::explain_diff(&summary, &sample_lines, Some(&url)).await;
    eprintln!(
        "LIVE_KARPO_EXPLAIN elapsed={:.2}s source={} risk_level={} change_kind={} review_focus={} summary={}",
        started.elapsed().as_secs_f64(),
        explained.source,
        explained.risk_level,
        explained.change_kind,
        explained.review_focus,
        explained.summary,
    );
    assert_eq!(
        explained.source, "karpo",
        "expected live Karpo 4B response instead of offline fallback"
    );
    assert!(matches!(
        explained.risk_level.as_str(),
        "low" | "medium" | "high"
    ));
    assert!(!explained.summary.is_empty());

    let brain = Brain::default();
    let started_cls = Instant::now();
    let intent = brain
        .classify(1, "帮我看看当前 Git 改动差异", Some(&url))
        .await;
    eprintln!(
        "LIVE_KARPO_CLASSIFY elapsed={:.2}s intent={intent:?}",
        started_cls.elapsed().as_secs_f64(),
    );
    assert!(
        intent.is_some(),
        "expected live Karpo 4B intent classification"
    );
}

#[tokio::test]
#[ignore = "requires local agy CLI with ACP stdio support"]
async fn live_agy_acp_stdio_startup_and_clean_eof_smoke() {
    use std::process::Stdio;
    use tokio::io::AsyncWriteExt;

    let program = agy::agy_program();
    let base = if std::env::temp_dir().as_path().is_dir() {
        std::env::temp_dir().as_path()
    } else {
        Path::new(".")
    };
    let scratch = TempDir::new_in(base).expect("create scratch dir");
    let repo = scratch.path().join("public-acp-repo");
    std::fs::create_dir_all(&repo).unwrap();
    assert!(
        Command::new("git")
            .current_dir(&repo)
            .args(["init", "-q"])
            .status()
            .expect("git init")
            .success()
    );

    let mut cmd = tokio::process::Command::new(&program);
    for key in [
        "SSH_AUTH_SOCK",
        "BRIDGE_MAILBOX_URL",
        "BRIDGE_MAILBOX_TOKEN",
        "GEMINI_API_KEY",
        "GOOGLE_API_KEY",
        "GOOGLE_APPLICATION_CREDENTIALS",
        "ANTHROPIC_API_KEY",
        "OPENAI_API_KEY",
        "DEEPSEEK_API_KEY",
    ] {
        cmd.env_remove(key);
    }
    let started = Instant::now();
    let mut child = cmd
        .current_dir(&repo)
        .args(["acp", "--stdio"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn agy acp --stdio");

    // Send a minimal ACP JSON-RPC initialize request, then close stdin cleanly.
    if let Some(mut stdin) = child.stdin.take() {
        let init = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":1}}\n";
        let _ = stdin.write_all(init.as_bytes()).await;
        let _ = stdin.shutdown().await;
    }
    let output = tokio::time::timeout(std::time::Duration::from_secs(20), child.wait_with_output())
        .await
        .expect("agy acp --stdio should exit promptly after stdin EOF")
        .expect("wait_with_output");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    eprintln!(
        "LIVE_AGY_ACP elapsed={:.2}s exit={:?} stdout_bytes={} stderr_bytes={} stdout_preview={:?}",
        started.elapsed().as_secs_f64(),
        output.status.code(),
        output.stdout.len(),
        output.stderr.len(),
        stdout.chars().take(200).collect::<String>(),
    );
    assert!(
        output.status.success() || stdout.contains("\"jsonrpc\"") || stdout.contains("\"result\""),
        "expected clean ACP stdio exit or JSON-RPC initialize response; exit={:?} stderr={stderr:?}",
        output.status.code()
    );
}
