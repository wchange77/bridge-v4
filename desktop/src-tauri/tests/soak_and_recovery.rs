//! Offline integration tests with expendable processes, Git histories and lock files.
#![cfg(target_os = "linux")]

use bridge_v4_desktop::{bundle_handover, git, osc::AgentState, terminal::Terminals};
use std::{
    path::Path,
    time::{Duration, Instant},
};

#[path = "soak_and_recovery/orca.rs"]
mod orca;
#[path = "soak_and_recovery/slots.rs"]
mod slots;

fn wait_for<T>(label: &str, mut probe: impl FnMut() -> Option<T>) -> T {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(value) = probe() {
            return value;
        }
        assert!(Instant::now() < until, "timed out waiting for {label}");
        std::thread::sleep(Duration::from_millis(3));
    }
}

fn exited(terminals: &Terminals, id: u32) -> bool {
    terminals
        .states()
        .iter()
        .any(|state| state.id == id && state.state == AgentState::Exited)
}

async fn git_run(root: &Path, args: &[&str]) -> String {
    git::git_text(root, args, 8192)
        .await
        .unwrap_or_else(|error| panic!("fixture git {}: {error}", args[0]))
        .trim()
        .into()
}

async fn repo_at(repo: &Path) -> String {
    git_run(repo, &["init", "-q", "-b", "main"]).await;
    git_run(repo, &["config", "user.name", "R5 Fixture"]).await;
    git_run(repo, &["config", "user.email", "fixture@example.invalid"]).await;
    git_run(repo, &["config", "commit.gpgsign", "false"]).await;
    git_run(repo, &["config", "core.hooksPath", "/dev/null"]).await;
    git_run(repo, &["commit", "-qm", "base", "--allow-empty"]).await;
    git_run(repo, &["rev-parse", "HEAD"]).await
}

#[test]
fn five_hundred_pty_rounds_reap_nested_children_and_preserve_bytes() {
    use portable_pty::CommandBuilder;
    use std::{
        collections::BTreeSet,
        sync::{Arc, Mutex},
    };

    let phases = Arc::new(Mutex::new(BTreeSet::new()));
    let observed = phases.clone();
    let terminals = Terminals::new(move |state| {
        if state.state == AgentState::WaitingApproval {
            observed.lock().unwrap().insert(state.id);
        }
    });
    let segments: [&[u8]; 4] = [
        b"\xe4\xbd",
        b"\xa0\x1b[3",
        b"1mcolored\x1b[0m\x1b]75",
        b"01;state=blocked:kind=permission\x07",
    ];
    for round in 0..500 {
        let mut python = CommandBuilder::new("/usr/bin/python3");
        python.args(["-I", "-c", PTY_FIXTURE]);
        let id = terminals.open(python).unwrap();
        let mut cursor = 0;
        for segment in segments {
            let chunk = wait_for("split PTY frame", || {
                let chunk = terminals.output(id, cursor).unwrap();
                (chunk.bytes.len() >= segment.len()).then_some(chunk)
            });
            assert_eq!(chunk.start, cursor);
            assert_eq!(chunk.bytes, segment, "PTY round {round}");
            cursor = chunk.end;
            terminals.input(id, b"+").unwrap();
        }
        terminals.resize(id, 120, 35).unwrap();
        let mut line = Vec::new();
        let pids: Vec<u32> = wait_for("long PTY line and child PIDs", || {
            let chunk = terminals.output(id, cursor).unwrap();
            assert_eq!(chunk.start, cursor);
            cursor = chunk.end;
            line.extend(chunk.bytes);
            assert!(line.len() < 100 * 1024);
            let (_, pids) = line.split_at_checked(96 * 1024 + 1)?;
            if !pids.ends_with(b"\n") {
                return None;
            }
            let pids = std::str::from_utf8(pids)
                .unwrap()
                .trim()
                .strip_prefix("TREE ")?;
            Some(
                pids.split_whitespace()
                    .map(|pid| pid.parse().unwrap())
                    .collect(),
            )
        });
        assert!(line[..96 * 1024].iter().all(|&byte| byte == b'x'));
        assert_eq!(line[96 * 1024], b'\n');
        assert_eq!(pids.len(), 3);
        for pid in &pids {
            assert!(Path::new(&format!("/proc/{pid}/stat")).is_file());
        }
        assert!(
            phases.lock().unwrap().remove(&id),
            "split OSC frame was lost at round {round}"
        );
        terminals.stop(Some(id)).unwrap();
        wait_for(
            "PTY parent and both generations (including zombies) to disappear",
            || {
                (exited(&terminals, id)
                    && pids
                        .iter()
                        .all(|pid| !Path::new(&format!("/proc/{pid}")).exists()))
                .then_some(())
            },
        );
    }
    println!("PTY 500/500: UTF-8, ANSI and OSC splits, 96 KiB lines, 1500 fixture PIDs gone");
}

const PTY_FIXTURE: &str = r#"
import os, signal, tty
tty.setraw(0)
for frame in (b'\xe4\xbd', b'\xa0\x1b[3', b'1mcolored\x1b[0m\x1b]75', b'01;state=blocked:kind=permission\x07'):
    os.write(1, frame)
    if os.read(0, 1) != b'+': raise SystemExit(1)
os.write(1, b'x' * (96 * 1024) + b'\n')
root = os.getpid()
if os.fork() == 0:
    grandchild = os.fork()
    if grandchild > 0:
        os.write(1, f'TREE {root} {os.getpid()} {grandchild}\n'.encode())
while True: signal.pause()
"#;

#[tokio::test]
async fn fifty_incremental_bundles_restore_last_good_head_and_detect_twelve_secrets() {
    use bridge_v4_desktop::bundle_handover::{Handover, Reason, bring_back, checkpoint};
    assert_eq!(
        bundle_handover::CHECKPOINT_INTERVAL,
        Duration::from_secs(15 * 60)
    );
    let repo = tempfile::tempdir().unwrap();
    let store = tempfile::tempdir().unwrap();
    let repo = repo.path();
    let base = repo_at(repo).await;
    let mut saved = checkpoint(repo, store.path(), &base, None).await.unwrap();
    let mut times = Vec::new();
    for index in 1..=50 {
        std::fs::write(
            repo.join("progress.txt"),
            format!("public progress {index}"),
        )
        .unwrap();
        git_run(repo, &["add", "progress.txt"]).await;
        git_run(repo, &["commit", "-qm", "advance fixture"]).await;
        let start = Instant::now();
        saved = checkpoint(repo, store.path(), &base, Some(&saved))
            .await
            .unwrap();
        times.push(start.elapsed().as_micros());
        assert_eq!(saved.head, git_run(repo, &["rev-parse", "HEAD"]).await);
    }
    git_run(repo, &["switch", "-qc", "fork", "HEAD~2"]).await;
    git_run(repo, &["commit", "-qm", "fork", "--allow-empty"]).await;
    assert!(
        checkpoint(repo, store.path(), &base, Some(&saved))
            .await
            .err()
            .unwrap()
            .contains("祖先链")
    );
    let recovery = tempfile::tempdir().unwrap();
    repo_at(recovery.path()).await;
    let card = Handover::new(
        "wk-20261202-0100-0123",
        &base,
        Some(&saved),
        Reason::Interrupted,
    )
    .unwrap();
    let restored = bring_back(recovery.path(), store.path(), &card)
        .await
        .unwrap();
    assert_eq!(
        git_run(recovery.path(), &["rev-parse", &restored]).await,
        saved.head
    );
    reject_fixture_credentials(repo, store.path(), &base, &saved).await;
    times.sort_unstable();
    let p95 = times[(times.len() * 95).div_ceil(100) - 1];
    println!(
        "Bundle 50/50: mean_us={} p95_us={p95}; restored last verified head; credential variants 12/12 refused",
        times.iter().sum::<u128>() / times.len() as u128
    );
}

async fn reject_fixture_credentials(
    repo: &Path,
    store: &Path,
    base: &str,
    saved: &bundle_handover::Checkpoint,
) {
    let dummy = "examplefixture0123456789abcdefghijk";
    let patterns = [
        (
            "ordinary assignment",
            "notes.txt",
            format!("api_key = \"{dummy}\""),
            false,
        ),
        (
            "already deleted",
            "old.txt",
            format!("password={dummy}"),
            true,
        ),
        (
            "multiline PEM",
            "notes.txt",
            [
                "-----BEGIN",
                " PRIVATE KEY-----\nINVALID-FIXTURE\n-----END PRIVATE KEY-----",
            ]
            .concat(),
            false,
        ),
        (
            "bearer",
            "headers.txt",
            format!("Authorization: Bearer {dummy}"),
            false,
        ),
        (
            "env assignment",
            "run.sh",
            format!("export APP_ACCESS_TOKEN=\"{dummy}\""),
            false,
        ),
        (
            "nested directory",
            "docs/deep/notes.txt",
            format!("client-secret : {dummy}"),
            false,
        ),
        ("git token", "notes.txt", format!("ghp_{dummy}"), false),
        ("device token", "notes.txt", format!("bvl_{dummy}"), false),
        ("member token", "notes.txt", format!("bm_{dummy}"), false),
        (
            "cloud access ID",
            "notes.txt",
            ["AKIA", "0123456789ABCDEF"].concat(),
            false,
        ),
        ("API identifier", "notes.txt", format!("AIza{dummy}"), false),
        ("webhook token", "notes.txt", format!("xoxb-{dummy}"), false),
    ];
    for (index, (label, file, content, deleted)) in patterns.into_iter().enumerate() {
        git_run(
            repo,
            &[
                "switch",
                "-qc",
                &format!("secret-fixture-{index}"),
                &saved.head,
            ],
        )
        .await;
        let path = repo.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
        git_run(repo, &["add", file]).await;
        git_run(repo, &["commit", "-qm", "synthetic fixture"]).await;
        if deleted {
            std::fs::remove_file(&path).unwrap();
            git_run(repo, &["commit", "-qam", "forget fixture"]).await;
        }
        let rejected_head = git_run(repo, &["rev-parse", "HEAD"]).await;
        let error = bundle_handover::checkpoint(repo, store, base, Some(saved))
            .await
            .expect_err(label);
        assert!(
            error.contains("历史正文") && !error.contains(dummy),
            "{label}"
        );
        assert!(
            !store.join(format!("{rejected_head}.bundle")).exists(),
            "{label}"
        );
    }
}
