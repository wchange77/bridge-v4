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
const TEST: &str = "orca::one_hundred_dual_worktrees_resume_mailbox_and_rotate_tokens";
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
os.umask(0o077)
pathlib.Path('fixture-key-next').write_text(os.environ['BRIDGE_MAILBOX_TOKEN'])
os.replace('fixture-key-next', 'fixture-key')
while True: signal.pause()
"#;

#[test]
fn one_hundred_dual_worktrees_resume_mailbox_and_rotate_tokens() {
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

fn mailbox_keys(worktrees: &[Worktree], prior: Option<&[String; 2]>) -> [String; 2] {
    std::array::from_fn(|index| {
        wait_for("partner mailbox offer", || {
            let key = fs::read_to_string(worktrees[index].path.join("fixture-key")).ok()?;
            (key.len() == 48 && prior.is_none_or(|old| old[index] != key)).then_some(key)
        })
    })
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
    old: &[String; 2],
) -> (Orca, Terminals, Vec<Worktree>, [String; 2]) {
    let orca = Orca::new(state);
    let terminals = Terminals::new(|_| {});
    assert_eq!(
        orca.worktrees()
            .iter()
            .filter(|work| work.id == id && work.session == 0)
            .count(),
        2
    );
    assert!(orca.mail(id, &old[0], None).is_err());
    let works = orca.resume(id, "127.0.0.1:1", &terminals).await.unwrap();
    assert!(
        works
            .iter()
            .zip(prior)
            .all(|(work, prior)| work.path == prior.path && work.base == prior.base)
    );
    let keys = mailbox_keys(&works, Some(old));
    assert!(orca.mail(id, &old[0], None).is_err());
    assert!(orca.resume(id, "127.0.0.1:1", &terminals).await.is_err());
    (orca, terminals, works, keys)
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
        let mut keys = mailbox_keys(&worktrees, None);
        let length = if run == 99 { 13 } else { 16 };
        for note in 0..length {
            if run == 49 && note == 8 {
                git_run(&worktrees[0].path, &["add", "progress.txt"]).await;
                git_run(
                    &worktrees[0].path,
                    &["commit", "-qm", "progress before restart"],
                )
                .await;
                let saved_head = git_run(&worktrees[0].path, &["rev-parse", "HEAD"]).await;
                stop_pair(&terminals, &worktrees);
                drop(terminals);
                drop(orca);
                (orca, terminals, worktrees, keys) =
                    resume_pair(&dir, &id, &worktrees, &keys).await;
                assert_eq!(
                    git_run(&worktrees[0].path, &["rev-parse", "HEAD"]).await,
                    saved_head
                );
                assert_eq!(orca.mail(&id, &keys[0], None).unwrap().len(), 8);
            }
            let sender = note % 2;
            let entries = orca
                .mail(
                    &id,
                    &keys[sender],
                    Some(((note / 4 + 1) as u8, format!("public note {note}"))),
                )
                .unwrap();
            assert_eq!(entries.len(), note + 1);
            assert_eq!(entries[note].sender as usize, sender);
        }
        let refused_round = if run == 99 { 5 } else { 4 };
        assert!(
            orca.mail(&id, &keys[0], Some((refused_round, "overflow".into())))
                .is_err()
        );
        assert!(
            orca.mail(&id, &keys[1], Some((4, "still latched".into())))
                .is_err()
        );
        assert_eq!(orca.mail(&id, &keys[1], None).unwrap().len(), length);
        if run == 49 {
            let saved = fs::read_to_string(dir.join("orca.yaml")).unwrap();
            assert!(keys.iter().all(|token| !saved.contains(token)));
            stop_pair(&terminals, &worktrees);
            drop(terminals);
            drop(orca);
            (orca, terminals, worktrees, keys) = resume_pair(&dir, &id, &worktrees, &keys).await;
            assert_eq!(orca.mail(&id, &keys[0], None).unwrap().len(), 16);
            assert!(
                orca.mail(
                    &id,
                    &keys[0],
                    Some((4, "still latched after restart".into()))
                )
                .is_err()
            );
        }
        assert!(orca.worktrees().len() <= 24);
        stop_pair(&terminals, &worktrees);
    }
    assert_eq!(git_run(&repo, &["rev-parse", "HEAD"]).await, base);
    println!(
        "Orca 100/100: 200 independent Git worktrees, both mailbox limits, two in-flight restarts, rotated tokens"
    );
}
