use super::*;

const WORK: &str = "wk-20261204-0100-abcd";

fn help(work: &str) -> Help {
    Help {
        project_id: "alpha".into(),
        work_id: work.into(),
        repo: "demo".into(),
        branch: format!("handback/alice/{work}"),
        goal: "修好导出按钮".into(),
        prompt: "修好导出按钮".into(),
        criteria: ["python3", "-B", "-m", "unittest", "discover"]
            .iter()
            .map(|arg| (*arg).to_owned())
            .collect(),
        to_member: "alice".into(),
    }
}

fn run(work: &str, repo: &Path, base: &str, phase: Phase) -> Run {
    Run {
        card: help(work),
        repo: repo.into(),
        base: base.into(),
        agent: "codex".into(),
        launch_key: None,
        launched: true,
        worktree: Some(repo.into()),
        worktree_id: None,
        session: None,
        terminal: None,
        phase,
        checked: None,
        step: None,
        said: None,
        note: None,
        misses: 0,
        tries: 0,
        retry_at: 0,
        updated_at: 100,
        seen_at: 100,
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// 一个带 Python 单元测试的练习仓库，返回目录和基线。
fn repo() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q", "-b", "work"]);
    git(root, &["config", "user.name", "tester"]);
    git(root, &["config", "user.email", "tester@example.invalid"]);
    std::fs::create_dir(root.join("tests")).unwrap();
    std::fs::write(root.join("tests/__init__.py"), "").unwrap();
    std::fs::write(
        root.join("tests/test_ok.py"),
        "import unittest\n\nclass T(unittest.TestCase):\n    def test_ok(self):\n        self.assertTrue(True)\n",
    )
    .unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "base"]);
    let base = git(root, &["rev-parse", "HEAD"]);
    (dir, base)
}

fn row(path: &Path, state: &str, seconds: i64, said: Option<&str>) -> AgentRow {
    AgentRow {
        worktree_id: format!("repo::{}", path.display()),
        path: Some(path.display().to_string()),
        state: state.into(),
        orca_session_id: Some("s-2".into()),
        address: Some("term-9".into()),
        preview: said.map(str::to_owned),
        updated_at: (seconds * 1000) as f64,
    }
}

#[tokio::test]
async fn verification_commits_for_the_agent_and_flags_test_config() {
    let (dir, base) = repo();
    let root = dir.path();
    let mut card = run(WORK, root, &base, Phase::Verifying);

    // 没有改动：回到「等你」，不算验收没过。
    assert_eq!(verify_run(&card).await.unwrap_err().0, Phase::Waiting);

    // 没提交的改动由舰桥提交，验收过了。
    std::fs::write(
        root.join("tests/test_more.py"),
        "import unittest\n\nclass M(unittest.TestCase):\n    def test_more(self):\n        self.assertEqual(1 + 1, 2)\n",
    )
    .unwrap();
    let checked = verify_run(&card).await.unwrap();
    assert!(checked.passed, "{}", checked.tail);
    assert_eq!(checked.commit, git(root, &["rev-parse", "HEAD"]));
    assert_eq!(git(root, &["log", "-1", "--format=%s"]), "修好导出按钮");
    assert_eq!(checked.files.len(), 1);
    assert!(checked.test_config.is_empty());
    assert_eq!(checked.output_sha256.len(), 64);

    // 测试挂了：验收没过，退出码照实记。
    std::fs::write(
        root.join("tests/test_more.py"),
        "import unittest\n\nclass M(unittest.TestCase):\n    def test_more(self):\n        self.assertEqual(1 + 1, 3)\n",
    )
    .unwrap();
    let failed = verify_run(&card).await.unwrap();
    assert!(!failed.passed);
    assert_eq!(failed.exit_code, Some(1));
    assert!(failed.tail.contains("FAILED"), "{}", failed.tail);

    // 改了验收命令所在的文件：过了也要标出来。
    std::fs::write(
        root.join("tests/test_more.py"),
        "import unittest\n\nclass M(unittest.TestCase):\n    def test_more(self):\n        self.assertEqual(1 + 1, 2)\n",
    )
    .unwrap();
    std::fs::write(root.join("pyproject.toml"), "[project]\nname = \"demo\"\n").unwrap();
    let flagged = verify_run(&card).await.unwrap();
    assert!(flagged.passed);
    assert_eq!(flagged.test_config, ["pyproject.toml"]);

    // 舰桥不会跑的验收命令：出错，要人看。
    card.card.criteria = vec!["make".into(), "check".into()];
    assert_eq!(verify_run(&card).await.unwrap_err().0, Phase::Broken);
}

#[tokio::test]
async fn orca_states_move_the_card_without_replaying_anything() {
    let (dir, base) = repo();
    let root = dir.path();
    let state = tempfile::tempdir().unwrap();
    let board = CardBoard::open(state.path());

    // 在 Orca 里等人。
    let waiting = board
        .observe(run(WORK, root, &base, Phase::Working), &[row(root, "waiting", 200, None)])
        .await;
    assert_eq!((waiting.phase, waiting.note.as_deref()), (Phase::Waiting, Some("它在 Orca 里等你")));
    assert_eq!(waiting.session.as_deref(), Some("s-2"));
    assert_eq!(waiting.terminal.as_deref(), Some("term-9"));

    // 停在额度上：照它说的写，不当成停手去验收。
    let limit = row(root, "done", 200, Some("You've hit your usage limit. Try again at 14:20."));
    let quota = board.observe(run(WORK, root, &base, Phase::Working), &[limit]).await;
    assert_eq!(quota.phase, Phase::Waiting);
    assert!(quota.note.unwrap().starts_with("额度用完"));

    // 停了没改动。
    let idle = board
        .observe(run(WORK, root, &base, Phase::Working), &[row(root, "done", 200, None)])
        .await;
    assert_eq!((idle.phase, idle.note.as_deref()), (Phase::Waiting, Some("它停了，没有改动")));

    // 停了有改动：转去验收。
    std::fs::write(root.join("notes.txt"), "x").unwrap();
    let done = board
        .observe(run(WORK, root, &base, Phase::Working), &[row(root, "done", 200, None)])
        .await;
    assert_eq!(done.phase, Phase::Verifying);

    // 刚发过话，列表里还是上一轮的「停手」：当它在做。
    let mut nudged = run(WORK, root, &base, Phase::Working);
    nudged.said = Some(Said { text: "接着改".into(), at: 300, delivery: Delivery::Sent { request: "r".into() } });
    let stale = board.observe(nudged, &[row(root, "done", 200, None)]).await;
    assert_eq!(stale.phase, Phase::Working);

    // 验收之后你在 Orca 里又让它干活：结果作废，重新盯。
    let mut ready = run(WORK, root, &base, Phase::Ready);
    ready.checked = Some(Checked {
        commit: base.clone(),
        exit_code: Some(0),
        passed: true,
        files: Vec::new(),
        output_sha256: "0".repeat(64),
        tail: String::new(),
        test_config: Vec::new(),
        at: 150,
    });
    let older = board.observe(ready.clone(), &[row(root, "working", 120, None)]).await;
    assert_eq!(older.phase, Phase::Ready);
    let again = board.observe(ready, &[row(root, "working", 200, None)]).await;
    assert_eq!(again.phase, Phase::Working);

    // Orca 里连着找不到它：记次数，到了上限才算出错。
    let mut lost = run(WORK, root, &base, Phase::Working);
    for _ in 0..MISS_LIMIT - 1 {
        lost = board.observe(lost, &[]).await;
        assert_eq!(lost.phase, Phase::Working);
    }
    assert_eq!(board.observe(lost, &[]).await.phase, Phase::Broken);
}

#[test]
fn attention_risk_and_advice_follow_the_phase() {
    let root = Path::new("/w");
    let base = "1".repeat(40);
    let mut ready = run(WORK, root, &base, Phase::Ready);
    let checked = Checked {
        commit: "2".repeat(40),
        exit_code: Some(0),
        passed: true,
        files: vec![ProofDiff { path: "src/a.rs".into(), insertions: 1, deletions: 0 }],
        output_sha256: "0".repeat(64),
        tail: String::new(),
        test_config: Vec::new(),
        at: 150,
    };
    ready.checked = Some(checked.clone());
    assert_eq!(
        judge(&ready),
        (Attention::You, Some(Advice::HandBack), Some(Risk::Safe), Some("验收通过，改了 1 个文件".into()))
    );
    ready.checked = Some(Checked { test_config: vec!["package.json".into()], ..checked });
    let (attention, advice, risk, reason) = judge(&ready);
    assert_eq!((attention, advice, risk), (Attention::You, Some(Advice::HandBack), Some(Risk::Risky)));
    assert!(reason.unwrap().contains("package.json"));

    assert_eq!(judge(&run(WORK, root, &base, Phase::Failed)).1, Some(Advice::Nudge));
    assert_eq!(judge(&run(WORK, root, &base, Phase::Waiting)).1, Some(Advice::OpenOrca));
    assert_eq!(judge(&run(WORK, root, &base, Phase::Broken)).0, Attention::Error);
    assert_eq!(judge(&run(WORK, root, &base, Phase::Working)).0, Attention::Quiet);

    let mut unsure = run(WORK, root, &base, Phase::Working);
    unsure.said = Some(Said { text: "接着改".into(), at: 120, delivery: Delivery::Unknown });
    assert_eq!(judge(&unsure).0, Attention::You);

    let mut merged = run(WORK, root, &base, Phase::Merged);
    merged.updated_at = 200;
    assert_eq!(judge(&merged).0, Attention::Unseen);
    merged.seen_at = 200;
    assert_eq!(judge(&merged).0, Attention::Quiet);
}

#[test]
fn records_survive_a_restart_and_only_finished_cards_are_dropped() {
    let state = tempfile::tempdir().unwrap();
    let base = "1".repeat(40);
    let board = CardBoard::open(state.path());
    board.store(&run(WORK, Path::new("/w"), &base, Phase::Returning)).unwrap();
    let reopened = CardBoard::open(state.path());
    let views = reopened.views();
    assert_eq!((views.len(), views[0].phase), (1, Phase::Returning));

    // 记录被改坏的条目丢掉，不挡别的。
    let mut map: BTreeMap<String, Run> =
        serde_json::from_slice(&std::fs::read(state.path().join(RUNS_FILE)).unwrap()).unwrap();
    let mut bad = run("wk-20261204-0100-ffff", Path::new("/w"), "nope", Phase::Working);
    bad.updated_at = 1;
    map.insert(bad.card.work_id.clone(), bad);
    std::fs::write(state.path().join(RUNS_FILE), serde_json::to_vec(&map).unwrap()).unwrap();
    assert_eq!(CardBoard::open(state.path()).views().len(), 1);

    // 超过上限先丢最早结束的，在走的不丢。
    let mut runs = BTreeMap::new();
    for n in 0..RUN_LIMIT {
        let work = format!("wk-20261204-0100-{n:04x}");
        let mut done = run(&work, Path::new("/w"), &base, Phase::Merged);
        done.updated_at = n as i64;
        runs.insert(work, done);
    }
    runs.insert(WORK.into(), run(WORK, Path::new("/w"), &base, Phase::Working));
    trim(&mut runs);
    assert_eq!(runs.len(), RUN_LIMIT);
    assert!(runs.contains_key(WORK));
    assert!(!runs.contains_key("wk-20261204-0100-0000"));
}

#[test]
fn one_lane_per_card_and_manual_steps_check_the_phase() {
    let state = tempfile::tempdir().unwrap();
    let base = "1".repeat(40);
    let board = CardBoard::open(state.path());
    let lane = board.lane(WORK).unwrap();
    assert!(board.lane(WORK).is_err());
    assert!(board.lane("wk-20261204-0100-0002").is_ok());
    drop(lane);
    assert!(board.lane(WORK).is_ok());

    let mut broken = run(WORK, Path::new("/w"), &base, Phase::Broken);
    broken.step = Some(Step::Test);
    board.store(&broken).unwrap();
    assert_eq!(board.retry(WORK).unwrap().phase, Phase::Returning);
    assert!(board.retry(WORK).is_err());
    assert!(board.verify(WORK).is_err());

    let mut unstarted = run("wk-20261204-0100-0003", Path::new("/w"), &base, Phase::Broken);
    unstarted.worktree = None;
    board.store(&unstarted).unwrap();
    assert_eq!(board.retry("wk-20261204-0100-0003").unwrap().phase, Phase::Starting);

    board.store(&run("wk-20261204-0100-0004", Path::new("/w"), &base, Phase::Failed)).unwrap();
    assert_eq!(board.verify("wk-20261204-0100-0004").unwrap().phase, Phase::Verifying);

    let mut merged = run("wk-20261204-0100-0005", Path::new("/w"), &base, Phase::Merged);
    merged.updated_at = now() + 60;
    board.store(&merged).unwrap();
    board.seen("wk-20261204-0100-0005").unwrap();
    let view = board.views().into_iter().find(|v| v.work_id == "wk-20261204-0100-0005").unwrap();
    assert_eq!(view.attention, Attention::Quiet);
}

#[test]
fn small_rules() {
    assert_eq!(suite_of(&help(WORK).criteria), Some(Suite::Python));
    assert_eq!(suite_of(&["cargo".into(), "test".into(), "--locked".into()]), Some(Suite::Cargo));
    assert_eq!(suite_of(&["npm".into(), "test".into()]), Some(Suite::Npm));
    assert_eq!(suite_of(&["cargo".into(), "test".into()]), None);

    assert!(test_config("package.json") && test_config("crates/a/Cargo.toml") && test_config(".cargo/config.toml"));
    assert!(!test_config("src/package.rs") && !test_config("Cargo.lock"));

    assert_eq!(tail_of("中文abc", 4), "abc");
    assert_eq!(tail_of("abc", 10), "abc");

    let text = prompt(&help(WORK));
    assert!(text.contains("验收命令：python3 -B -m unittest discover"));
    assert!(!text.contains("任务说明"));

    let mut failed = run(WORK, Path::new("/w"), &"1".repeat(40), Phase::Failed);
    failed.checked = Some(Checked {
        commit: "2".repeat(40),
        exit_code: Some(1),
        passed: false,
        files: Vec::new(),
        output_sha256: "0".repeat(64),
        tail: "AssertionError: 2 != 3".into(),
        test_config: Vec::new(),
        at: 0,
    });
    let message = failure_message(&failed);
    assert!(message.contains("退出码 1") && message.contains("AssertionError"));
}
