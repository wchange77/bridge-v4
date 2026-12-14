use super::{exited, git_run, repo_at, wait_for};
use bridge_v4_desktop::{
    orca::{Orca, Partner, WorkRequest, Worktree},
    pow::Suite,
    terminal::Terminals,
};
use std::{
    env, fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

const ROOT: &str = "BRIDGE_SOAK_ORCA_FIXTURE";
const TEST: &str = "orca::one_hundred_dual_worktrees_resume_legacy_cache";
const ORCA_CLI: &str = r#"#!/usr/bin/python3
import json, pathlib, subprocess, sys
args = sys.argv[1:]
if args[:2] == ['repo', 'show']: print('{}'); raise SystemExit(0)
assert args[:2] == ['worktree', 'create']
name = args[args.index('--name') + 1]
base = args[args.index('--base-branch') + 1]
path = pathlib.Path.cwd().parent / name
subprocess.run(['git','worktree','add','-q','-b',name,str(path),base], check=True)
print(json.dumps({'result':{'worktree':{'path':str(path)}}}))
"#;
const PARTNER: &str = r#"#!/usr/bin/python3
import os, pathlib, signal
assert 'BRIDGE_MAILBOX_URL' not in os.environ and 'BRIDGE_MAILBOX_TOKEN' not in os.environ
pathlib.Path('partner-started').write_text('ready')
while True: signal.pause()
"#;

#[test]
fn one_hundred_dual_worktrees_resume_legacy_cache() {
    if let Some(root) = env::var_os(ROOT) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(drive(Path::new(&root)));
        return;
    }
    let fixture = tempfile::tempdir().unwrap();
    fs::set_permissions(fixture.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let bin = fixture.path().join("bin");
    fs::create_dir(&bin).unwrap();
    for (name, script) in [("orca", ORCA_CLI), ("codex", PARTNER), ("gemini", PARTNER)] {
        let path = bin.join(name);
        fs::write(&path, script).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    // Give the isolated subprocess fixture programs without changing this test binary's PATH.
    let path = env::join_paths(
        std::iter::once(bin.clone()).chain(env::split_paths(&env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let mut child = Command::new(env::current_exe().unwrap())
        .args(["--exact", TEST, "--nocapture"])
        .env(ROOT, fixture.path())
        .env("PATH", path)
        .env("BRIDGE_ORCA_CLI", bin.join("orca"))
        .env_remove("BRIDGE_MAILBOX_URL")
        .env_remove("BRIDGE_MAILBOX_TOKEN")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(240);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            child.wait().unwrap();
            panic!("Orca soak exceeded 240 seconds");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(status.success(), "isolated Orca soak subprocess");
}

fn wait_ready(worktrees: &[Worktree]) {
    wait_for("both partners are running without mailbox injection", || {
        worktrees.iter().all(|work| work.path.join("partner-started").is_file()).then_some(())
    });
}

fn stop_pair(terminals: &Terminals, worktrees: &[Worktree]) {
    for work in worktrees {
        terminals.stop(Some(work.session)).unwrap();
    }
    wait_for("both Orca partners to exit", || {
        worktrees
            .iter()
            .all(|work| exited(terminals, work.session))
            .then_some(())
    });
}

async fn resume_pair(
    state: &Path,
    id: &str,
    prior: &[Worktree],
) -> (Orca, Terminals, Vec<Worktree>) {
    let orca = Orca::new(state);
    let terminals = Terminals::new(|_| {});
    assert_eq!(
        orca.worktrees()
            .iter()
            .filter(|work| work.id == id && work.session == 0)
            .count(),
        2
    );
    for work in prior {
        fs::remove_file(work.path.join("partner-started")).unwrap();
    }
    let works = orca.resume(id, "127.0.0.1:1", &terminals).await.unwrap();
    assert!(
        works
            .iter()
            .zip(prior)
            .all(|(work, prior)| work.path == prior.path && work.base == prior.base)
    );
    wait_ready(&works);
    assert!(orca.resume(id, "127.0.0.1:1", &terminals).await.is_err());
    (orca, terminals, works)
}

async fn drive(root: &Path) {
    let repo = root.join("repo");
    let dir = root.join("orca-state");
    fs::create_dir(&repo).unwrap();
    fs::create_dir(&dir).unwrap();
    let base = repo_at(&repo).await;
    let mut orca = Orca::new(&dir);
    let mut terminals = Terminals::new(|_| {});
    for run in 0..100 {
        let id = format!("wk-20261202-0100-{run:04x}");
        let request = WorkRequest {
            repo: repo.clone(),
            base: base.clone(),
            prompt: "fixture only".into(),
            partner: Partner::Codex,
            suite: Suite::Cargo,
            scopes: vec!["left".into(), "right".into()],
        };
        let mut worktrees = orca
            .start_for(request, "127.0.0.1:1", &terminals, Some(&id))
            .await
            .unwrap();
        assert_eq!(worktrees.len(), 2);
        assert!(worktrees[0].partner == Partner::Codex && worktrees[1].partner == Partner::Gemini);
        assert_ne!(worktrees[0].path, worktrees[1].path);
        assert_ne!(worktrees[0].session, worktrees[1].session);
        assert!(
            worktrees
                .iter()
                .all(|work| !exited(&terminals, work.session) && work.path != repo)
        );
        for (index, work) in worktrees.iter().enumerate() {
            fs::write(work.path.join("progress.txt"), format!("{run}/{index}")).unwrap();
        }
        assert!(!repo.join("progress.txt").exists());
        assert_eq!(
            fs::read_to_string(worktrees[0].path.join("progress.txt")).unwrap(),
            format!("{run}/0")
        );
        assert_eq!(
            fs::read_to_string(worktrees[1].path.join("progress.txt")).unwrap(),
            format!("{run}/1")
        );
        wait_ready(&worktrees);
        if run == 49 {
            git_run(&worktrees[0].path, &["add", "progress.txt"]).await;
            git_run(&worktrees[0].path, &["commit", "-qm", "progress before restart"]).await;
            let saved_head = git_run(&worktrees[0].path, &["rev-parse", "HEAD"]).await;
            let cache = dir.join("orca.yaml");
            let mut old: serde_json::Value = serde_json::from_slice(&fs::read(&cache).unwrap()).unwrap();
            old["mail"] = serde_json::json!({
                (id.clone()): {"notes": [{"sender": 0, "round": 1, "text": "legacy fixture"}], "tripped": false}
            });
            fs::write(&cache, serde_json::to_vec(&old).unwrap()).unwrap();
            for _ in 0..2 {
                stop_pair(&terminals, &worktrees);
                drop(terminals);
                drop(orca);
                (orca, terminals, worktrees) = resume_pair(&dir, &id, &worktrees).await;
                assert_eq!(git_run(&worktrees[0].path, &["rev-parse", "HEAD"]).await, saved_head);
                assert_eq!(fs::read_to_string(worktrees[1].path.join("progress.txt")).unwrap(), "49/1");
                let saved: serde_json::Value = serde_json::from_slice(&fs::read(&cache).unwrap()).unwrap();
                assert!(saved.get("mail").is_none());
            }
        }
        assert!(orca.worktrees().len() <= 24);
        stop_pair(&terminals, &worktrees);
    }
    assert_eq!(git_run(&repo, &["rev-parse", "HEAD"]).await, base);
    println!(
        "Orca 100/100: 200 independent Git worktrees, legacy cache and two restarts"
    );
}
