use super::tools::{proposal, replies_text};
use super::*;
use serde_json::json;

pub(super) const WORK: &str = "wk-20261204-0100-abcd";

fn help(work: &str) -> Help {
    Help {
        task: None,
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

pub(super) fn run(work: &str, repo: &Path, base: &str, phase: Phase) -> Run {
    Run {
        execution: Execution::default(),
        scope: String::new(),
        run_id: String::new(),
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
        progress: Vec::new(),
        outbox: Vec::new(),
        summary: None,
        asks: Vec::new(),
        used: Vec::new(),
        note: None,
        misses: 0,
        tries: 0,
        retry_at: 0,
        updated_at: 100,
        seen_at: 100,
        resume: false,
        approval: None,
        include_merge: false,
        merge_approval: None,
        receipt: false,
        quota: None,
        kind: Kind::Work,
        review: None,
        awaiting: None,
    }
}

pub(super) fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// 一个带 Python 单元测试的练习仓库，返回目录和基线。
pub(super) fn repo() -> (tempfile::TempDir, String) {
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

pub(super) fn row(path: &Path, state: &str, seconds: i64, said: Option<&str>) -> AgentRow {
    AgentRow {
        worktree_id: format!("repo::{}", path.display()),
        path: Some(path.display().to_string()),
        state: state.into(),
        orca_session_id: Some("s-2".into()),
        address: Some("term-9".into()),
        live_terminals: Some(1),
        preview: said.map(str::to_owned),
        updated_at: (seconds * 1000) as f64,
    }
}

#[tokio::test]
async fn checks_nested_unittest_and_refuses_empty_or_unsupported_suites() {
    let (dir, base) = repo();
    let root = dir.path();
    let mut card = run(WORK, root, &base, Phase::Verifying);
    card.card.criteria = ["python3", "-B", "-m", "unittest", "discover", "-s", "tests"]
        .map(str::to_owned).to_vec();
    std::fs::write(root.join("example.txt"), "change").unwrap();
    let result = verify_run(&card).await.unwrap();
    assert!(result.passed && result.tail.contains("Ran 1 test"), "{}", result.tail);
    std::fs::write(root.join("tests/test_ok.py"), "# no cases").unwrap();
    if let Ok(outcome) = verify_run(&card).await {
        assert!(!outcome.passed);
    }
    card.card.criteria[6] = "../tests".into();
    assert_eq!(verify_run(&card).await.unwrap_err().0, Phase::Broken);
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
    let again = board.observe(ready.clone(), &[row(root, "working", 200, None)]).await;
    assert_eq!(again.phase, Phase::Working);

    // 交完证据它又在终端里打一句总结：工作树没变，不算又在改，验收结果留着。
    std::fs::remove_file(root.join("notes.txt")).unwrap();
    let chatter = board.observe(ready.clone(), &[row(root, "working", 200, None)]).await;
    assert_eq!(chatter.phase, Phase::Ready);
    let quiet = board.observe(ready, &[row(root, "done", 210, None)]).await;
    assert_eq!(quiet.phase, Phase::Ready);

    // Orca 里连着找不到它：记次数，到了上限才算出错。
    let mut lost = run(WORK, root, &base, Phase::Working);
    for _ in 0..MISS_LIMIT - 1 {
        lost = board.observe(lost, &[]).await;
        assert_eq!(lost.phase, Phase::Working);
    }
    assert_eq!(board.observe(lost, &[]).await.phase, Phase::Broken);

    // Orca 关了、连不上：一样记次数，出错时写明是 Orca 的事；交回了的卡不算。
    let mut down = run(WORK, root, &base, Phase::Waiting);
    for _ in 0..MISS_LIMIT - 1 {
        down = board.unseen(down, ORCA_DOWN);
        assert_eq!(down.phase, Phase::Waiting);
    }
    let broken = board.unseen(down, ORCA_DOWN);
    assert_eq!((broken.phase, broken.note.as_deref()), (Phase::Broken, Some(ORCA_DOWN)));
    assert_eq!(board.unseen(run(WORK, root, &base, Phase::Ready), ORCA_DOWN).misses, 0);
    assert!(watched(Phase::Ready) && watched(Phase::Starting));
    assert!(!watched(Phase::Returning) && !watched(Phase::Merged) && !watched(Phase::Returned));
}

#[test]
fn push_failures_say_why() {
    let gate = "remote: 多步越界门卫拒绝推送（bulk_read_then_egress）\nTo ssh://vessel/practice.git\n ! [remote rejected] abc -> handback/owner/wk (pre-receive hook declined)\nerror: failed to push some refs\n";
    assert_eq!(push_failure(gate.as_bytes()), "舰艇门卫拦下了推送：多步越界门卫拒绝推送（bulk_read_then_egress）");
    let other = "fatal: Could not read from remote repository.\n\nPlease make sure you have the correct access rights\n";
    assert_eq!(push_failure(other.as_bytes()), "推不上交回分支：fatal: Could not read from remote repository.");
    assert_eq!(push_failure(b""), "推不上交回分支：看看本机仓库的 origin 是不是舰艇");
}

#[test]
fn running_children_block_the_parent_even_when_optional() {
    for required in [false, true] {
        assert!(blocks_return(required, "running"));
        assert!(!blocks_return(required, "returned"));
        for phase in ["queued", "failed"] { assert_eq!(blocks_return(required, phase), required); }
    }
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
    use crate::pow::Suite;
    assert_eq!(CardCheck::parse(&help(WORK).criteria), Some(Suite::Python.into()));
    assert_eq!(CardCheck::parse(&["cargo".into(), "test".into(), "--locked".into()]), Some(Suite::Cargo.into()));
    assert_eq!(CardCheck::parse(&["npm".into(), "test".into()]), Some(Suite::Npm.into()));
    assert_eq!(CardCheck::parse(&["cargo".into(), "test".into()]), None);
    assert!(validate_criteria(&help(WORK).criteria, Some(&"a".repeat(64))).is_err());

    assert!(test_config("package.json") && test_config("crates/a/Cargo.toml") && test_config(".cargo/config.toml"));
    assert!(!test_config("src/package.rs") && !test_config("Cargo.lock"));
    assert!(!test_config(".bridge/artifacts/fixture/package.json"));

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

// ---------- 舰桥的工具 ----------

fn local(port: u16) -> String {
    format!("{}:{port}", std::net::Ipv4Addr::LOCALHOST)
}

/// 一张在做的卡，工作树是 Orca 那样建出来的；舰桥的工具已经给它发了令牌。返回仓库、状态目录、工作树、看板。
fn armed(address: &str) -> (tempfile::TempDir, tempfile::TempDir, PathBuf, CardBoard) {
    let (dir, base) = repo();
    let state = tempfile::tempdir().unwrap();
    let tree = state.path().join("bridge-tree");
    git(dir.path(), &["worktree", "add", "-q", tree.to_str().unwrap(), "-b", "side"]);
    let tree = tree.canonicalize().unwrap();
    let board = CardBoard::open(state.path());
    let repo = dir.path().canonicalize().unwrap();
    let mut card = run(WORK, &repo, &base, Phase::Working);
    card.worktree = Some(tree.clone());
    board.store(&card).unwrap();
    board.serve_tools(address);
    (dir, state, tree, board)
}

fn token(tree: &Path) -> String {
    crate::card_tools::read_card_file(tree).unwrap().token
}

fn refusal(result: Result<(Value, bool), ToolError>) -> String {
    match result {
        Err(ToolError::Refused(text)) => text,
        other => panic!("应该拒绝：{other:?}"),
    }
}

#[tokio::test]
async fn scoped_board_keeps_identical_work_numbers_apart_and_rejects_old_tools() {
    use axum::{Json, Router, routing::get};
    let cases: Vec<Value> = serde_json::from_str(include_str!("../../../../scripts/work-cases.json")).unwrap();
    let same = cases.iter().filter(|row| row["case"].as_str().unwrap().starts_with("same-id-"))
        .collect::<Vec<_>>();
    assert_eq!(same.len(), 2);
    assert_eq!(same[0]["work_id"], same[1]["work_id"]);
    let tcp = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let endpoint = format!("http://{}", tcp.local_addr().unwrap());
    let app = Router::new().route("/api/vessel/link/whoami", get(|| async {
        Json(json!({"ok":true,"who":"node","member":"bob","device":"desktop"}))
    }));
    let server = tokio::spawn(async move { axum::serve(tcp, app).await.unwrap() });
    let (repo, state, tree, _) = armed(&local(9));
    let root = repo.path().canonicalize().unwrap();
    let other = tempfile::tempdir().unwrap();
    let grants = BTreeMap::from([
        ("alpha".into(), ("alpha".into(), Some(root.clone()))),
        ("beta".into(), ("beta".into(), Some(other.path().into()))),
    ]);
    let (owner, session) = mock_vessel(&endpoint, grants).await;
    let owner = Arc::new(owner);
    let scope = session.launch_binding.clone();
    let work = same[0]["work_id"].as_str().unwrap();
    for _ in 0..10 { session.schedule("alpha"); }
    assert_eq!(session.take_projects(false), BTreeSet::from(["alpha".to_owned()]));
    assert!(session.take_projects(false).is_empty());
    let board = CardBoard::for_vessel(state.path(), owner.clone());
    assert!(board.views().is_empty(), "未绑定的旧记录不可见");
    let base = "4".repeat(40);
    let mut a = run(work, &root, &base, Phase::Working);
    a.scope = scope.clone();
    a.card.to_member = "bob".into();
    a.card.branch = format!("handback/bob/{work}");
    a.card.repo = "alpha".into();
    a.worktree = Some(tree.clone());
    a.run_id = board.new_run_id(&a.card).unwrap();
    assert!(board.store(&a).is_err(), "订阅未核实不认领");
    assert!(owner.live_project("alpha", &scope).is_err());
    session.inbox.lock().online.extend(["alpha".into(), "beta".into()]);
    assert!(owner.live_project("alpha", &scope).is_ok());
    assert!(owner.live_project("alpha", "another-login").is_err());
    board.store(&a).unwrap();
    let mut b = a.clone();
    b.card.project_id = "beta".into();
    b.card.repo = "beta".into();
    b.repo = other.path().into();
    b.worktree = None;
    b.run_id = board.new_run_id(&b.card).unwrap();
    board.store(&b).unwrap();
    board.serve_tools(&local(9));
    let key = token(&tree);
    assert_eq!(board.views().len(), 2);
    for project in ["alpha", "beta"] {
        assert_eq!(
            owner.card_page(project, work, &scope).unwrap(),
            format!("{endpoint}/vessel.html#pod?project={project}&work_id={work}&tab=summary")
        );
    }
    assert!(owner.card_page("unregistered", work, &scope).is_err());
    assert!(owner.card_page("alpha", work, "other-device").is_err());
    for bad in ["B42", "wk-20261204-2500-abcd", &format!("{work}&tab=discussion")] {
        assert!(owner.card_page("alpha", bad, &scope).is_err());
    }
    board.check_action(&scope, "alpha", work, &a.run_id).unwrap();
    for (id, project, session_id) in [(&b.run_id, "alpha", scope.as_str()),
        (&a.run_id, "beta", scope.as_str()), (&a.run_id, "alpha", "other-device")] {
        assert!(board.check_action(session_id, project, work, id).is_err());
    }
    board.tool(work, &key, &tree, "card_progress", json!({"text":"第一步完成"})).await.unwrap();
    assert_eq!(board.get(&a.run_id).unwrap().progress.len(), 1);
    assert!(board.get(&b.run_id).unwrap().progress.is_empty());
    let reopened = CardBoard::for_vessel(state.path(), owner.clone());
    assert_eq!(reopened.views().len(), 2);
    assert!(session.inbox.lock().interrupt("alpha"));
    assert_eq!(board.views().len(), 2, "短时断线不能丢掉本机记录");
    assert!(board.check_action(&scope, "alpha", work, &a.run_id).is_err());
    assert_eq!(
        board.card_inspect(&scope, "alpha", work, &a.run_id, json!({"range":"workspace"})).await.unwrap_err(),
        owner.live_project("alpha", &scope).err().unwrap(),
        "断线时保留本机摘要，但不重新读取工作区",
    );
    assert!(board.owned("alpha", work).is_some());
    board.store(&board.get(&a.run_id).unwrap()).unwrap();
    board.tool(work, &key, &tree, "card_get", Value::Null).await.unwrap();
    session.inbox.lock().online.insert("alpha".into());
    let mut chat = a.card.clone();
    chat.task = Some(false);
    assert!(!session.kernel_card(&chat), "即使分支同名，聊天卡也不能开工");
    session.mark_project_revoked("alpha");
    assert!(owner.card_page("alpha", work, &scope).is_err());
    assert!(owner.card_page("beta", work, &scope).is_ok());
    assert!(board.store(&a).is_err(), "不得保存撤权前的迟到结果");
    assert_eq!(board.views().len(), 1);
    assert_eq!(board.views()[0].project, "beta");
    assert_eq!(board.tool(work, &key, &tree, "card_get", Value::Null).await.unwrap_err(), ToolError::Unknown);
    owner.disconnect();
    assert!(owner.card_page("beta", work, &scope).is_err());
    assert!(reopened.views().is_empty());
    assert!(board.check_action(&scope, "beta", work, &b.run_id).is_err());
    server.abort();
}

#[tokio::test]
async fn tools_only_answer_their_own_card() {
    let (_repo, _state, tree, board) = armed(&local(9));
    let key = token(&tree);
    let (brief, changed) = board.tool(WORK, &key, &tree, "card_get", Value::Null).await.unwrap();
    assert!(!changed);
    assert!(brief["text"].as_str().unwrap().contains("目标：修好导出按钮"));
    assert_eq!(brief["criteria"][0], "python3");

    // 令牌、工作树、工作号，哪样对不上都当不认识。
    let other = tempfile::tempdir().unwrap();
    for (work, key, tree) in [
        (WORK, "0".repeat(64), tree.as_path()),
        (WORK, key.clone(), other.path()),
        ("wk-20261204-0100-ffff", key.clone(), tree.as_path()),
    ] {
        assert_eq!(
            board.tool(work, &key, tree, "card_get", json!({})).await.unwrap_err(),
            ToolError::Unknown
        );
    }
    // 舰桥重起：旧令牌作废，换新的。
    board.serve_tools(&local(9));
    assert_eq!(
        board.tool(WORK, &key, &tree, "card_get", json!({})).await.unwrap_err(),
        ToolError::Unknown
    );
    let key = token(&tree);
    // 多给参数、没有的工具：拒绝。
    refusal(board.tool(WORK, &key, &tree, "card_get", json!({ "all": true })).await);
    assert_eq!(refusal(board.tool(WORK, &key, &tree, "pod_merge", json!({})).await), "没有这个工具");
    // 正在交回时还能看卡，但不能写进展。
    let mut returning = board.get(WORK).unwrap();
    returning.phase = Phase::Returning;
    board.store(&returning).unwrap();
    assert!(board.tool(WORK, &key, &tree, "card_get", json!({})).await.is_ok());
    assert_eq!(
        refusal(board.tool(WORK, &key, &tree, "card_progress", json!({ "text": "还在改" })).await),
        "这张卡已经交回了，工具停用"
    );
    // 进入已合并终态后：令牌立即撤销、小纸条删掉，连 card_get 也拒绝。
    let mut done = board.get(WORK).unwrap();
    done.phase = Phase::Merged;
    board.store(&done).unwrap();
    assert!(crate::card_tools::read_card_file(&tree).is_none());
    assert_eq!(
        board.tool(WORK, &key, &tree, "card_get", json!({})).await.unwrap_err(),
        ToolError::Unknown
    );
    assert_eq!(
        board
            .tool(WORK, &key, &tree, "card_progress", json!({ "text": "还在改" }))
            .await
            .unwrap_err(),
        ToolError::Unknown
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn failed_preflight_retries_but_a_lost_creation_response_recovers_the_same_tree() {
    use axum::{Json, Router, routing::get};
    use std::os::unix::fs::PermissionsExt;
    let (dir, base) = repo();
    let root = dir.path().canonicalize().unwrap();
    let state = tempfile::tempdir().unwrap();
    let path = state.path();
    let script = path.join("orca");
    let tree = path.join(format!("bridge-{WORK}"));
    let calls = path.join("starts");
    let ready = path.join("ready");
    let online = path.join("online");
    std::fs::write(&script, format!(r#"#!/bin/sh
case "$1 $2" in
  "status --json") test -f '{online}' || exit 1; echo '{{"ok":true}}' ;;
  "agent-context --json") echo '{{"commands":[{{"path":["worktree","create"]}},{{"path":["worktree","ps"]}},{{"path":["agent","send"]}}]}}' ;;
  "repo show"|"repo add") test -f '{ready}' || exit 1; echo '{{"ok":true}}' ;;
  "worktree create")
    echo created >> '{calls}'
    git worktree add -q -b bridge-{WORK} '{tree}' '{base}' || exit 2
    exit 3 ;;
  *) exit 1 ;;
esac
"#, online=online.display(), ready=ready.display(), calls=calls.display(), tree=tree.display())).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut desk = Desk::open(path.join("desk"), &path.join("prison"),
        Arc::new(crate::terminal::Terminals::new(|_| {})), local(0), |_| {}).unwrap();
    desk.orca = Arc::new(orca::Orca::with_program(path, script));
    let tcp = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let endpoint = format!("http://{}", tcp.local_addr().unwrap());
    let app = Router::new().route("/api/vessel/link/whoami", get(|| async {
        Json(json!({"ok":true,"who":"node","member":"alice","device":"desk"}))
    }));
    let server = tokio::spawn(async move { axum::serve(tcp, app).await.unwrap() });
    let (vessel, session) = mock_vessel(&endpoint, BTreeMap::from([("alpha".into(), ("demo".into(), Some(root.clone())))])).await;
    let mut starting = run(WORK, &root, &base, Phase::Starting);
    starting.worktree = None;
    let board = CardBoard::open(path);
    let failed = board.retry_launch(&vessel, &desk, &session, starting).await;
    assert!(failed.note.as_deref().unwrap().contains("离线"));
    std::fs::write(&online, "ok").unwrap();
    let refused = board.retry_launch(&vessel, &desk, &session, failed).await;
    assert!(!refused.execution.dispatched && !calls.exists());
    std::fs::write(&ready, "ok").unwrap();
    let missing = board.retry_launch(&vessel, &desk, &session, refused).await;
    assert!(missing.execution.dispatched && missing.worktree.is_none() && tree.exists());
    drop(board);
    let reopened = CardBoard::open(path);
    let recovered = reopened.retry_launch(&vessel, &desk, &session, reopened.get(WORK).unwrap()).await;
    assert_eq!(recovered.phase, Phase::Working, "{:?}", recovered.note);
    assert_eq!(reopened.original_worktree(WORK).await.unwrap(), tree.canonicalize().unwrap());
    assert_eq!(std::fs::read_to_string(&calls).unwrap().lines().count(), 1);
    server.abort();
}

#[tokio::test]
async fn approvals_and_answers_are_separate_and_only_the_original_session_can_receive_them() {
    let (_repo, _state, tree, board) = armed(&local(9));
    let key = token(&tree);
    for i in 1..=2 {
        board.tool(WORK, &key, &tree, "ask_owner", json!({"question":format!("问题 {i}")})).await.unwrap();
    }
    for _ in 0..10 {
        board.tool(WORK, &key, &tree, "card_progress", json!({"text":"正在复核同一条变更"})).await.unwrap();
    }
    let card = board.get(WORK).unwrap();
    assert_eq!(card.progress.len(), 1);
    let a = row(&tree, "blocked", now(), None);
    let mut b = row(&tree, "working", now() + 2, None);
    b.orca_session_id = Some("next".into());
    b.address = Some("term-10".into());
    assert!(orca::original_agent(&[a.clone(), b.clone()], None, &tree, None, None).is_err());
    let mut bound = board.observe(card, &[a.clone()]).await;
    bound = board.observe(bound, &[a, b.clone()]).await;
    assert_eq!(bound.session.as_deref(), Some("s-2"));
    assert!(bound.execution.permission);
    assert_eq!(view(&bound).notification_keys().len(), 3);
    board.seen(WORK).unwrap();
    assert_eq!(view(&board.get(WORK).unwrap()).notification_keys().len(), 3);
    let mut answered = board.reply(WORK, 1, "仅第一项").unwrap();
    assert_eq!(view(&answered).notification_keys().len(), 2);
    assert!(answered.execution.permission);
    answered.asks[0].reply.as_mut().unwrap().delivery = Some(Delivery::Unknown);
    assert!(replies_text(&answered).is_empty(), "未核对送达不能自动重试");
    let gone = board.observe(answered, &[b]).await;
    assert!(!gone.execution.permission);
    assert_eq!(gone.session.as_deref(), Some("s-2"));
    assert!(gone.misses > 0 && gone.quota.is_none());
    assert_eq!(view(&gone).notification_keys().len(), 1);
    assert_eq!(board.tool(WORK, &key, &tree, "card_get", json!({})).await.unwrap_err(), ToolError::Unknown);
}

#[tokio::test]
async fn attempted_reply_is_not_resent_and_cannot_block_new_work_or_handback() {
    for delivery in [Delivery::Unknown, Delivery::Refused] {
        let (_repo, _state, tree, board) = armed(&local(9));
        board.tool(WORK, &token(&tree), &tree, "ask_owner", json!({"question":"界面用哪种颜色？"})).await.unwrap();
        let mut answered = board.reply(WORK,1,"蓝色").unwrap();
        answered.asks[0].reply.as_mut().unwrap().delivery = Some(delivery.clone());
        answered.said = Some(Said { text:"蓝色".into(), at:now(), delivery });
        assert!(replies_text(&answered).is_empty());
        assert_eq!(judge(&answered).1,Some(Advice::OpenOrca));
        std::fs::write(tree.join("choice.txt"), "blue").unwrap();
        answered.note = Some("核对回复".into());
        let prior = board.observe(answered.clone(), &[row(&tree,"done",now()-5,None)]).await;
        assert_eq!((prior.phase,prior.note.as_deref()),(Phase::Waiting,Some("核对回复")));
        assert!(idle(prior.phase) && replies_text(&prior).is_empty());
        let stopped = board.observe(answered, &[row(&tree, "done", now()+5, None)]).await;
        assert_eq!(stopped.phase,Phase::Verifying);
        assert!(!undelivered(&stopped));
        let mut checked = board.check(stopped).await;
        assert_eq!(checked.phase,Phase::Ready,"{:?}",checked.note);
        assert_eq!(judge(&checked).1,Some(Advice::HandBack));
        for phase in [Phase::Returned, Phase::Merged] {
            checked.phase = phase;
            assert_eq!(judge(&checked).1,None);
        }
    }
}

#[tokio::test]
async fn questions_wait_for_you_and_answers_wait_for_it_to_stop() {
    let (_repo, _state, tree, board) = armed(&local(9));
    let key = token(&tree);
    let (reply, changed) = board
        .tool(
            WORK,
            &key,
            &tree,
            "ask_owner",
            json!({ "question": "导出用 CSV 还是 XLSX？", "options": ["CSV", "XLSX"] }),
        )
        .await
        .unwrap();
    assert!(changed);
    assert!(reply["text"].as_str().unwrap().starts_with("已转给人"));
    assert_eq!(reply["ask"], 1);
    // 选项重复、太多：拒绝。
    refusal(board.tool(WORK, &key, &tree, "ask_owner", json!({ "question": "再问", "options": ["A", "A"] })).await);
    refusal(board.tool(WORK, &key, &tree, "ask_owner", json!({ "question": "再问", "options": ["A", "B", "C", "D", "E"] })).await);
    // 问了没答，不能交证据。
    assert_eq!(
        refusal(board.tool(WORK, &key, &tree, "submit_evidence", json!({ "summary": "做完了" })).await),
        "你问机主的话还没答复，先停下等答复"
    );

    // 它停手了：是在等你，不去验收。
    let card = board.get(WORK).unwrap();
    let stopped = board.observe(card, &[row(&tree, "done", now() + 5, None)]).await;
    assert_eq!(stopped.phase, Phase::Waiting);
    assert_eq!(stopped.note.as_deref(), Some("它在等你回答：导出用 CSV 还是 XLSX？"));
    let (attention, advice, _, reason) = judge(&stopped);
    assert_eq!((attention, advice), (Attention::You, None));
    assert!(reason.unwrap().contains("CSV"));

    // 你答了：先记下，还没送；这时它不算等你。
    let answered = board.reply(WORK, 1, " CSV ").unwrap();
    assert_eq!(answered.asks[0].reply.as_ref().unwrap().text, "CSV");
    assert!(undelivered(&answered) && !open_question(&answered));
    assert_eq!(judge(&answered).0, Attention::Quiet);
    assert_eq!(replies_text(&answered), "你问：导出用 CSV 还是 XLSX？\n机主答：CSV");
    assert!(board.reply(WORK, 1, "XLSX").is_err(), "答过的不能再答");
    assert!(board.reply(WORK, 9, "XLSX").is_err());
    // 它再停手：答复还没送到，照样停着等送，不去验收。
    let again = board.observe(answered, &[row(&tree, "done", now() + 10, None)]).await;
    assert_eq!(again.phase, Phase::Waiting);
    assert_eq!(again.note.as_deref(), Some("你的答复还没送到，它停手就送"));
    // 取卡能看到答复。
    let (brief, _) = board.tool(WORK, &key, &tree, "card_get", json!({})).await.unwrap();
    assert!(brief["text"].as_str().unwrap().contains("机主答：CSV"));

    // 同时最多 3 个没答的问题。
    for n in 0..3 {
        board.tool(WORK, &key, &tree, "ask_owner", json!({ "question": format!("问题 {n}") })).await.unwrap();
    }
    assert_eq!(
        refusal(board.tool(WORK, &key, &tree, "ask_owner", json!({ "question": "第四个" })).await),
        "还有 3 个问题没答，先停下等答复"
    );
}

#[tokio::test]
async fn evidence_starts_verification_and_progress_keeps_the_last_five() {
    let (_repo, _state, tree, board) = armed(&local(9));
    let key = token(&tree);
    for n in 1..=7 {
        board
            .tool(WORK, &key, &tree, "card_progress", json!({ "text": format!("第 {n} 步") }))
            .await
            .unwrap();
    }
    let card = board.get(WORK).unwrap();
    assert_eq!(card.progress.len(), 5);
    assert_eq!(card.progress[0].text, "第 3 步");
    assert_eq!(card.outbox.len(), 7, "未发消息独立于最近五句");
    refusal(board.tool(WORK, &key, &tree, "card_progress", json!({ "text": "长".repeat(301) })).await);
    refusal(board.tool(WORK, &key, &tree, "card_progress", json!({ "text": "a\u{7}b" })).await);
    refusal(board.tool(WORK, &key, &tree, "card_progress", json!({ "text": "两行\n不行" })).await);

    let (reply, changed) = board
        .tool(WORK, &key, &tree, "submit_evidence", json!({ "summary": "加了导出按钮\n跑了单元测试" }))
        .await
        .unwrap();
    assert!(changed);
    assert!(reply["text"].as_str().unwrap().contains("python3 -B -m unittest discover"));
    let card = board.get(WORK).unwrap();
    assert_eq!(card.phase, Phase::Verifying);
    assert_eq!(card.summary.as_ref().unwrap().text, "加了导出按钮\n跑了单元测试");
    let shown = view(&card);
    assert_eq!(shown.progress.len(), 5);
    assert!(shown.summary.is_some());
    // 在验收了再交：什么都不改，叫它停下等。
    let (again, changed) = board
        .tool(WORK, &key, &tree, "submit_evidence", json!({ "summary": "再交一次" }))
        .await
        .unwrap();
    assert!(!changed);
    assert!(again["text"].as_str().unwrap().contains("停下"));
}

#[tokio::test]
async fn card_proposals_take_only_a_goal_and_who() {
    let (_repo, _state, tree, board) = armed(&local(9));
    let key = token(&tree);
    refusal(board.tool(WORK, &key, &tree, "card_create", json!({ "goal": "字".repeat(161) })).await);
    assert!(board.get(WORK).unwrap().asks.is_empty());
    // 想改档位、要合并权限：整个拒绝。
    for extra in [
        json!({ "goal": "拆出导出测试", "tier": "strict" }),
        json!({ "goal": "拆出导出测试", "merge": true }),
    ] {
        assert!(refusal(board.tool(WORK, &key, &tree, "card_create", extra).await).contains("档位"));
    }
    refusal(board.tool(WORK, &key, &tree, "card_create", json!({ "goal": "帮忙看看", "to": "bob smith" })).await);
    refusal(board.tool(WORK, &key, &tree, "card_create", json!({ "goal": "长".repeat(201) })).await);
    // 写机主自己的 ID，和不写一样是给机主。
    board.tool(WORK, &key, &tree, "card_create", json!({ "goal": "拆出导出测试", "to": "alice" })).await.unwrap();
    let (reply, _) = board
        .tool(WORK, &key, &tree, "card_create", json!({ "goal": "请 bob 看一下样式", "to": "bob" }))
        .await
        .unwrap();
    assert!(reply["text"].as_str().unwrap().starts_with("已转给人"));
    let card = board.get(WORK).unwrap();
    assert_eq!(card.asks[0].what, AskKind::Card { goal: "拆出导出测试".into(), to: None });
    assert_eq!(card.asks[1].what, AskKind::Card { goal: "请 bob 看一下样式".into(), to: Some("bob".into()) });
    // 等你点头的卡不挡它：它停手照样去验收。
    assert!(!awaiting(&card));
    assert_eq!(proposal(&card, 2).unwrap(), ("请 bob 看一下样式".to_owned(), Some("bob".to_owned())));
    assert!(proposal(&card, 9).is_err());
    board.tool(WORK, &key, &tree, "ask_owner", json!({ "question": "问一句" })).await.unwrap();
    assert!(proposal(&board.get(WORK).unwrap(), 3).is_err(), "问题不是出卡");
    // 同时最多 3 张等点头。
    board.tool(WORK, &key, &tree, "card_create", json!({ "goal": "第三张" })).await.unwrap();
    assert_eq!(
        refusal(board.tool(WORK, &key, &tree, "card_create", json!({ "goal": "第四张" })).await),
        "还有 3 张卡等机主点头，先接着做手上的"
    );
}

#[tokio::test]
async fn the_shim_reaches_the_bridge_only_through_the_loopback_endpoint() {
    use crate::{
        card_tools::{self, ToolsState},
        loopback::Loopback,
        terminal::Terminals,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    let server = Loopback::bind().unwrap();
    let address = server.info.address.clone();
    let (repo, _state, tree, board) = armed(&address);
    let board = Arc::new(board);
    let dirty = Arc::new(AtomicUsize::new(0));
    let seen = dirty.clone();
    let task = tokio::spawn(server.serve_with(
        Arc::new(Terminals::new(|_| {})),
        card_tools::router(ToolsState {
            cards: board.clone(),
            vessel: Arc::new(crate::vessel::Vessel::open(_state.path())),
            on_dirty: Arc::new(move || {
                seen.fetch_add(1, Ordering::SeqCst);
            }),
        }),
        |_| {},
    ));
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let call = |dir: &Path, name: &str, args: Value| {
        json!({
            "jsonrpc": "2.0", "id": 7, "method": "tools/call",
            "params": {
                "name": name,
                "arguments": args,
                "_meta": { "codex/sandbox-state": { "sandboxCwd": reqwest::Url::from_file_path(dir).unwrap().to_string() } }
            }
        })
        .to_string()
    };
    let reply = |line: String| {
        let client = client.clone();
        async move { serde_json::from_str::<Value>(&card_tools::handle(&line, &client).await.unwrap()).unwrap() }
    };
    let text = |value: &Value| value["result"]["content"][0]["text"].as_str().unwrap().to_owned();

    // 从工作树的子目录调也认得出。
    let got = reply(call(&tree.join("tests"), "card_get", json!({}))).await;
    assert_eq!(got["result"]["isError"], false, "{got}");
    assert!(text(&got).contains("修好导出按钮"));
    assert_eq!(got["result"]["structuredContent"]["work_id"], WORK);
    assert_eq!(dirty.load(Ordering::SeqCst), 0, "只看不刷新界面");

    let asked = reply(call(&tree, "ask_owner", json!({ "question": "要不要加表头？" }))).await;
    assert!(text(&asked).starts_with("已转给人"), "{asked}");
    assert_eq!(dirty.load(Ordering::SeqCst), 1);
    assert_eq!(board.views()[0].asks.len(), 1);
    // 取知识：舰桥没连舰艇时拒绝，不放行。
    let knowledge = reply(call(&tree, "knowledge", json!({ "op": "list" }))).await;
    assert_eq!(knowledge["result"]["isError"], true, "{knowledge}");
    assert!(text(&knowledge).contains("没连上舰艇"), "{knowledge}");
    let refused = reply(call(&tree, "card_create", json!({ "goal": "x", "tier": "strict" }))).await;
    assert_eq!(refused["result"]["isError"], true);
    assert!(text(&refused).contains("档位"));

    // 主检出不是卡：小程序不转给舰桥。
    let outside = reply(call(repo.path(), "card_get", json!({}))).await;
    assert_eq!(outside["result"]["isError"], true);
    // 纸条上的令牌被换了：舰桥不认。
    let mut file = card_tools::read_card_file(&tree).unwrap();
    file.token = "0".repeat(64);
    card_tools::write_card_file(repo.path(), &tree, &file).unwrap();
    let forged = reply(call(&tree, "card_get", json!({}))).await;
    assert_eq!(forged["result"]["isError"], true);
    assert!(text(&forged).contains("认不出"));
    // 直接打本机端点、不带令牌：401；带了来源头：403。
    let url = format!("http://{address}{}", card_tools::ROUTE);
    let status = client.post(&url).json(&json!({})).send().await.unwrap().status();
    assert_eq!(status.as_u16(), 401);
    let status = client
        .post(&url)
        .header("Origin", "http://example.invalid")
        .bearer_auth("0".repeat(64))
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status.as_u16(), 403);
    task.abort();
}

#[tokio::test]
async fn a_card_catches_up_with_main_or_stops_on_conflicts() {
    let (dir, base) = repo();
    let root = dir.path();
    // 舰艇的主线往前走了一步：另一张卡改了 README.md。
    std::fs::write(root.join("README.md"), "main\n").unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "other card"]);
    let main = git(root, &["rev-parse", "HEAD"]);
    // 这张卡从原来的基线出发，改的是别的文件：合得进来。
    git(root, &["checkout", "-q", "-b", "card", base.as_str()]);
    std::fs::write(root.join("notes.txt"), "card\n").unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "card"]);
    let head = git(root, &["rev-parse", "HEAD"]);
    assert_eq!(merge_main(root, &main).await.unwrap(), None);
    let parents = git(root, &["rev-list", "--parents", "-n", "1", "HEAD"]);
    assert!(parents.contains(&head) && parents.contains(&main), "{parents}");
    assert_eq!(merge_main(root, &main).await.unwrap(), None, "already merged is fine");

    // 两边改了同一个文件：退回合并前，报出冲突的文件。
    git(root, &["checkout", "-q", "-b", "clash", base.as_str()]);
    std::fs::write(root.join("README.md"), "card\n").unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "clash"]);
    let before = git(root, &["rev-parse", "HEAD"]);
    assert_eq!(merge_main(root, &main).await.unwrap(), Some(vec!["README.md".to_owned()]));
    assert_eq!(git(root, &["rev-parse", "HEAD"]), before);
    assert!(git(root, &["status", "--porcelain"]).is_empty());
    assert!(merge_main(root, "not-a-commit").await.is_err());
}

#[tokio::test]
async fn a_card_that_caught_up_requires_fresh_confirmation_after_passing() {
    let (dir, base) = repo();
    let root = dir.path();
    let state = tempfile::tempdir().unwrap();
    let board = CardBoard::open(state.path());
    std::fs::write(root.join("notes.txt"), "card\n").unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "card"]);

    // 主线更新，原来的交回决定不能作用在新基线上。
    let mut caught = run(WORK, root, &base, Phase::Verifying);
    caught.resume = true;
    let passed = board.check(caught).await;
    assert_eq!((passed.phase, passed.step, passed.resume), (Phase::Ready, None, false));
    assert!(passed.approval.is_none() && !passed.receipt && !passed.include_merge);
    assert!(passed.note.as_deref().unwrap().contains("重新确认"));
    assert!(passed.checked.as_ref().is_some_and(|checked| checked.passed));

    // 重验没过：停在「验收没过」，写明是合进新主线以后没过；不自动交回。
    std::fs::write(
        root.join("tests/test_ok.py"),
        "import unittest\n\nclass T(unittest.TestCase):\n    def test_ok(self):\n        self.assertTrue(False)\n",
    )
    .unwrap();
    let mut broke = run(WORK, root, &base, Phase::Verifying);
    broke.resume = true;
    let failed = board.check(broke).await;
    assert_eq!((failed.phase, failed.step, failed.resume), (Phase::Failed, None, false));
    assert_eq!(failed.note.as_deref(), Some("新主线合进来以后验收没过"));

    // 平常的验收不带这句。
    let plain = board.check(run(WORK, root, &base, Phase::Verifying)).await;
    assert_eq!((plain.phase, plain.note.as_deref()), (Phase::Failed, None));
}

#[tokio::test]
async fn a_card_on_the_quota_waits_quietly_blocks_new_cards_and_says_so_once() {
    let (dir, base) = repo();
    let root = dir.path();
    let state = tempfile::tempdir().unwrap();
    let board = CardBoard::open(state.path());
    let said = "■ You've hit your usage limit. Upgrade to Pro or try again in 2 hours.";
    let held = board.observe(run(WORK, root, &base, Phase::Working), &[row(root, "done", 200, Some(said))]).await;
    assert_eq!(held.phase, Phase::Waiting);
    let hold = held.quota.clone().unwrap();
    let until = hold.until.unwrap();
    assert!((until - now() - 2 * 3600).abs() <= 5, "{until}");
    assert_eq!(hold.resume_at, Some(until + 5));
    assert!(held.note.as_deref().unwrap().ends_with("恢复，到时候自动接着做"));
    // 到点舰桥自己接着做，不算等你。
    assert_eq!(judge(&held).0, Attention::Quiet);

    // 下一轮还是那句话：照旧，不重新算。
    let again = board.observe(held.clone(), &[row(root, "done", 200, Some(said))]).await;
    assert_eq!(again.quota, held.quota);

    // 用完了不派新卡，直接说几点恢复。
    assert_eq!(board.exhausted("codex"), Some(until));
    assert_eq!(board.exhausted("claude"), None);
    let refused = board.refuse_when_spent("codex").unwrap_err();
    assert!(refused.starts_with("Codex 额度用完，") && refused.contains("不替你排队"), "{refused}");
    assert!(board.refuse_when_spent("claude").is_ok());

    // 只提醒一次。
    let notices = board.take_notices();
    assert_eq!(notices.len(), 1);
    assert!(notices[0].starts_with("Codex 额度用完，") && notices[0].ends_with("到时候舰桥让卡接着做"));
    assert!(board.take_notices().is_empty());

    // 快用完的提醒：同一个窗口里只一次。
    let warned = "⚠ Heads up, you've used over 90% of your 5h limit. Run /status for a breakdown.";
    let busy = board.observe(run("wk-20261204-0101-bcde", root, &base, Phase::Working), &[row(root, "working", 300, Some(warned))]).await;
    assert_eq!((busy.phase, busy.quota.clone()), (Phase::Working, None));
    board.observe(busy, &[row(root, "working", 310, Some(warned))]).await;
    assert_eq!(board.take_notices(), vec!["Codex 额度快用完了：它说用了 90% 以上".to_owned()]);

    // 没说几点恢复：交给你，也不挡新卡。
    let unknown = board
        .observe(run("wk-20261204-0102-cdef", root, &base, Phase::Working), &[row(root, "done", 200, Some("You've hit your usage limit."))])
        .await;
    assert_eq!(unknown.quota.as_ref().unwrap().resume_at, None);
    assert_eq!(judge(&unknown).0, Attention::You);
}

#[cfg(unix)]
#[tokio::test]
async fn at_recovery_the_bridge_tells_it_to_go_on_and_hands_over_after_three_tries() {
    use std::os::unix::fs::PermissionsExt;
    let (dir, base) = repo();
    let root = dir.path();
    let state = tempfile::tempdir().unwrap();
    let board = CardBoard::open(state.path());
    let log = state.path().join("orca-calls.log");
    let script = state.path().join("orca");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\ncase \"$1 $2\" in\n  'agent-context --json') echo '{{\"commands\":[{{\"path\":[\"terminal\",\"send\"],\"allowedFlags\":[\"terminal\",\"text\",\"enter\"]}},{{\"path\":[\"worktree\",\"create\"],\"allowedFlags\":[]}}]}}' ;;\n  'terminal send') echo '{{\"ok\":true,\"result\":{{}}}}' ;;\nesac\n",
            log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut desk = Desk::open(
        state.path().join("desk"),
        &state.path().join("prison"),
        Arc::new(crate::terminal::Terminals::new(|_| {})),
        format!("{}:0", std::net::Ipv4Addr::LOCALHOST),
        |_| {},
    )
    .unwrap();
    desk.orca = Arc::new(orca::Orca::with_program(state.path(), script));

    let mut waiting = run(WORK, root, &base, Phase::Waiting);
    waiting.terminal = Some("term-1".into());
    waiting.quota = Some(quota::Hold {
        until: Some(now() - 10),
        resume_at: Some(now() - 5),
        tries: 0,
        resumed_at: 0,
        line: "usage limit".into(),
        slot_reset: false,
    });
    assert!(resume_due(&waiting));
    let resumed = board.resume(&desk, waiting).await;
    assert_eq!(resumed.phase, Phase::Working);
    let hold = resumed.quota.clone().unwrap();
    assert_eq!((hold.tries, hold.resume_at), (1, None));
    assert!(!resume_due(&resumed));
    let calls = std::fs::read_to_string(&log).unwrap();
    assert!(calls.contains("terminal send --terminal term-1 --text 额度恢复了，接着做刚才没做完的事"), "{calls}");
    assert!(calls.contains("terminal send --terminal term-1 --enter --json"), "{calls}");
    assert_eq!(board.take_notices(), vec!["Codex 额度恢复了，舰桥让停在额度上的卡接着做".to_owned()]);

    // 接着做了 3 次还撞：不再自动接，交给你。
    let mut tired = resumed;
    tired.quota = Some(quota::Hold { tries: quota::MAX_TRIES, resumed_at: now() - 3600, ..hold });
    let mut limit = row(root, "done", now() + 60, Some("You've hit your usage limit. Try again in 30 minutes."));
    let other = board.observe(tired.clone(), &[limit.clone()]).await;
    assert!(other.misses > 0 && other.terminal.as_deref() == Some("term-1"));
    limit.address = Some("term-1".into());
    let handed = board.observe(tired, &[limit]).await;
    assert_eq!(handed.quota.as_ref().unwrap().resume_at, None);
    assert!(handed.note.as_deref().unwrap().contains("已经自动接着做了 3 次，交给你"));
    let (attention, advice, _, _) = judge(&handed);
    assert_eq!((attention, advice), (Attention::You, Some(Advice::Nudge)));

    // 你点「让它接着改」：替你说额度恢复了，自动接着做的次数重新数。
    let view = board.nudge(&desk, WORK, None).await.unwrap();
    assert_eq!(view.phase, Phase::Working);
    let again = board.get(WORK).unwrap().quota.unwrap();
    assert_eq!((again.tries, again.resume_at), (0, None));
    let calls = std::fs::read_to_string(&log).unwrap();
    assert_eq!(calls.matches("--text 额度恢复了，接着做刚才没做完的事").count(), 2, "{calls}");

    // 到点了却找不到它：不再挂着额度，卡上写去 Orca 里跟它说。
    let mut lost = run("wk-20261204-0103-defa", root, &base, Phase::Waiting);
    lost.quota = Some(quota::Hold {
        until: Some(now() - 10),
        resume_at: Some(now() - 5),
        tries: 0,
        resumed_at: 0,
        line: "usage limit".into(),
        slot_reset: false,
    });
    let lost = board.resume(&desk, lost).await;
    assert_eq!((lost.phase, lost.quota.is_none()), (Phase::Waiting, true));
    assert!(lost.note.as_deref().unwrap().contains("去 Orca 里跟它说"), "{:?}", lost.note);
    assert_eq!(judge(&lost).1, Some(Advice::OpenOrca));
}

#[test]
fn hot_handover_emits_the_s3_contract_from_the_card_only() {
    let (repo, _state, tree, board) = armed(&local(9));
    let mut run = board.get(WORK).unwrap();
    let docs = tree.join("docs");
    std::fs::create_dir(&docs).unwrap();
    for name in ["HANDOFF.md", "log.tsv"] {
        std::fs::write(docs.join(name), "disk-only-marker").unwrap();
    }
    std::fs::write(tree.join("tests/test_ok.py"), "disk-only-marker").unwrap();
    for _ in 0..5 {
        run.progress.push(Note { text: "很多历史".repeat(100), at: 100, team: Share::Local });
    }
    let sample_ip = std::net::Ipv4Addr::new(192, 168, 1, 13).to_string();
    run.summary = Some(Note { text: format!("在 {sample_ip} 核对导出"), at: 110, team: Share::Local });
    let recorded = "2".repeat(40);
    run.checked = Some(Checked {
        commit: recorded.clone(), exit_code: Some(0), passed: true, files: Vec::new(),
        output_sha256: String::new(), tail: "local test output".into(), test_config: Vec::new(), at: 120,
    });
    board.store(&run).unwrap();
    let out = serde_json::to_value(board.hot_handover(WORK, Some(512)).unwrap()).unwrap();
    assert_eq!(out.as_object().unwrap().len(), 4);
    assert_eq!(out["work_id"], WORK);
    let key = out["canonical_project_key"].as_str().unwrap();
    let expected = repo.path().canonicalize().unwrap();
    #[cfg(unix)]
    assert_eq!(key, expected.to_str().unwrap());
    #[cfg(windows)]
    {
        assert_eq!(Path::new(key).canonicalize().unwrap(), expected);
        assert!(!key.contains('\\') && !key.starts_with("//?/") && key == key.to_ascii_lowercase());
    }
    assert!(out["omitted_middle"].as_u64().unwrap() > 0);
    let prompt = out["prompt"].as_str().unwrap();
    assert!(prompt.contains(&run.base) && prompt.contains(&recorded) && prompt.contains("核对导出"));
    assert!(prompt.chars().count() <= 512 && !prompt.contains("disk-only-marker"));
    assert!(prompt.contains("[REDACTED_ADDR]") && !prompt.contains(&sample_ip));

    run.progress[0].text = format!("bm_{}", "a0".repeat(16));
    board.store(&run).unwrap();
    assert_eq!(board.hot_handover(WORK, None).err().unwrap(), "交接记录含敏感内容，已拒绝复制");
}

#[test]
fn hot_handover_accepts_windows_crlf() {
    let (_repo, _state, _tree, board) = armed(&local(9));
    let mut run = board.get(WORK).unwrap();
    run.card.prompt = "核对导出\r\n再检查图标".into();
    board.store(&run).unwrap();
    let out = serde_json::to_value(board.hot_handover(WORK, None).unwrap()).unwrap();
    assert!(out["prompt"].as_str().unwrap().contains(&run.card.prompt));
}

/// 一张审查卡：审 alice 交回的 `head`，审查人是 bob。
fn reviewing(board: &CardBoard, head: &str) -> Run {
    let mut card = board.get(WORK).unwrap();
    let base = std::mem::replace(&mut card.base, head.into());
    card.kind = Kind::Review;
    card.review = Some(Review {
        reviewer: "bob".into(),
        head_sha: head.into(),
        base_sha: base,
        verdict: None,
        text: String::new(),
        at: 100,
        sent: false,
        refused: false,
        source_read: None,
        evidence: None,
    });
    board.store(&card).unwrap();
    card
}

#[tokio::test]
async fn a_review_card_drafts_a_report_and_waits_for_your_call() {
    let (_repo, _state, tree, board) = armed(&local(9));
    let key = token(&tree);
    let base = board.get(WORK).unwrap().base;
    std::fs::write(tree.join("export.txt"), "test export behavior\n").unwrap();
    std::fs::write(tree.join("icon.png"), b"\x89PNG\r\n\x1a\n\0fixture binary").unwrap();
    git(&tree, &["add", "export.txt", "icon.png"]);
    git(&tree, &["commit", "-qm", "change"]);
    let head = git(&tree, &["rev-parse", "HEAD"]);
    reviewing(&board, &head);
    // 审查卡上报的进展只留在本机。
    board.tool(WORK, &key, &tree, "card_progress", json!({ "text": "在看导出那段" })).await.unwrap();
    assert_eq!(board.get(WORK).unwrap().progress[0].team, Share::Local);
    // 看卡：说清楚审谁的哪个提交、只读、最后一行写结论。
    let (brief, _) = board.tool(WORK, &key, &tree, "card_get", json!({})).await.unwrap();
    let text = brief["text"].as_str().unwrap();
    assert!(text.contains("alice 交回的卡") && text.contains("只读") && text.contains("结论：通过"), "{text}");
    assert_eq!(brief["kind"], "review");

    let good = json!({
        "head_sha": head, "reproduction": "not_reproduced", "summary": "看了 diff，导出按钮挪好了。\n结论：通过",
    });
    assert!(refusal(board.tool(WORK, &key, &tree, "submit_evidence", good.clone()).await).contains("review_read_source"));
    assert!(refusal(board.tool(WORK, &key, &tree, "review_read_source", json!({ "head_sha": base })).await).contains("变化"));
    let (source, _) = board.tool(WORK, &key, &tree, "review_read_source", json!({ "head_sha": head }))
        .await.unwrap();
    let diff = source["diff"].as_str().unwrap();
    assert!(diff.contains("+test export behavior"));
    assert!(diff.contains("Binary files /dev/null and b/icon.png differ"));
    assert!(diff.contains(&git(&tree, &["rev-parse", "HEAD:icon.png"])));
    assert!(!diff.contains("fixture binary") && !diff.contains("GIT binary patch"));
    let mut wrong_head = good.clone();
    wrong_head["head_sha"] = json!(base);
    assert!(refusal(board.tool(WORK, &key, &tree, "submit_evidence", wrong_head).await).contains("变化"));

    // 交报告：不跑验收，等你定；最后一行是建议。
    let (reply, changed) = board.tool(WORK, &key, &tree, "submit_evidence", good).await.unwrap();
    assert!(changed && reply["text"].as_str().unwrap().contains("机主看过"));
    let card = board.get(WORK).unwrap();
    assert_eq!(card.phase, Phase::Ready);
    let review = card.review.clone().unwrap();
    assert_eq!((review.verdict, review.text.as_str()), (Some(Verdict::Pass), "看了 diff，导出按钮挪好了。\n结论：通过"));
    assert_eq!(card.summary.as_ref().unwrap().team, Share::Local);
    let (attention, advice, _, note) = judge(&card);
    assert_eq!((attention, advice, note.as_deref()), (Attention::You, Some(Advice::Pass), Some("它审完了，建议通过")));
    // 改了主意再交一份：读不清的算要改。
    board.tool(WORK, &key, &tree, "submit_evidence", json!({
        "summary": "再看了一遍，大体可以", "head_sha": head, "reproduction": "blocked",
    })).await.unwrap();
    let card = board.get(WORK).unwrap();
    assert_eq!(judge(&card).1, Some(Advice::Rework));
    let vessel = Vessel::open(_state.path());
    for brief in [false, true] {
        let denied = board.submit_review(&vessel, WORK, Verdict::Pass, brief, None).await.err().unwrap();
        assert!(denied.contains("未复现"), "{denied}");
    }
    let mut changed_sha = card.clone();
    changed_sha.base = base.clone();
    board.store(&changed_sha).unwrap();
    let denied = board.submit_review(&vessel, WORK, Verdict::Fail, true, None).await.err().unwrap();
    assert!(denied.contains("变化"), "{denied}");
    board.store(&card).unwrap();
    // 审查卡不跑验收、不交回；「让它接着改」是催它交报告。
    assert_eq!(board.verify(WORK).unwrap_err(), "审查卡不跑验收");
    assert!(nudge_message(&card).contains("submit_evidence"));
    // 它在 Orca 里又动了：还是等你定（没有验收结果可比）。
    let still = board.observe(card.clone(), &[row(&tree, "working", now() + 60, None)]).await;
    assert_eq!(still.phase, Phase::Ready);
    // 停了没交报告：等你，不去验收。
    let mut idle = card;
    idle.phase = Phase::Working;
    idle.review.as_mut().unwrap().text.clear();
    let idle = board.observe(idle, &[row(&tree, "done", now() + 60, None)]).await;
    assert_eq!((idle.phase, idle.note.as_deref()), (Phase::Waiting, Some("它停了，还没交审查报告")));
    // 提示给出锁定基线与交回提交，并要求实测一个反例。
    let prompt = review::review_prompt(&idle);
    assert!(prompt.contains(&format!("锁定的基线：{base}")), "{prompt}");
    assert!(prompt.contains(&format!("review_read_source（head_sha={head}）")), "{prompt}");
    assert!(prompt.contains("尝试推翻你自己的初步结论") && prompt.contains("只读"), "{prompt}");
}

#[tokio::test]
async fn agent_review_rejects_a_different_session_member() {
    use axum::{Json, Router, routing::get};
    let (_repo, _state, tree, board) = armed(&local(9));
    let head = "1".repeat(40);
    let mut run = reviewing(&board, &head);
    run.review.as_mut().unwrap().record_evidence(
        &head, &head, super::review::Reproduction::Blocked, "本机未能运行测试。\n结论：要改", 100,
    ).unwrap();
    run.phase = Phase::Ready;
    board.store(&run).unwrap();

    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().route("/api/vessel/link/whoami", get(|| async {
        Json(json!({"ok":true,"who":"node","member":"alice","device":"desk"}))
    }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (vessel, _) = mock_vessel(&endpoint, BTreeMap::from([("alpha".into(), ("demo".into(), Some(tree)))]))
        .await;
    let error = board.submit_review(&vessel, WORK, Verdict::Fail, false, None).await.err().unwrap();
    assert_eq!(error, "当前舰艇成员与锁定审查人不一致");
    let run = board.get(WORK).unwrap();
    assert_eq!(run.phase, Phase::Ready);
    assert!(!run.review.unwrap().sent);
    server.abort();
}

#[tokio::test]
async fn manual_review_pass_posts_its_own_sha_bound_statement() {
    use axum::{Json, Router, routing::{get, post}};
    let (_repo, _state, tree, board) = armed(&local(9));
    let head = "1".repeat(40);
    let mut run = reviewing(&board, &head);
    run.phase = Phase::Waiting;
    board.store(&run).unwrap();
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new()
        .route("/api/vessel/link/whoami", get(|| async {
            Json(json!({"ok":true,"who":"node","member":"bob","device":"desk"}))
        }))
        .route(&format!("/v1/projects/alpha/cards/{WORK}/review"), post(|Json(body): Json<Value>| async move {
            assert_eq!(body, json!({
                "head_sha": "1".repeat(40), "verdict": "pass",
                "report": format!("人工核验：逐项核对图标与验收结果\n审查提交：{}\n结论：通过", "1".repeat(40))
            }));
            Json(json!({"ok":true}))
        }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (vessel, _) = mock_vessel(&endpoint, BTreeMap::from([("alpha".into(), ("demo".into(), Some(tree)))]))
        .await;
    assert!(board.submit_manual_review_pass(&vessel, WORK, &run.review.unwrap().base_sha, "旧提交").await
        .err().unwrap().contains("变化"));
    assert!(board.submit_manual_review_pass(&vessel, WORK, &head, " ").await.is_err());
    assert!(board.submit_review(&vessel, WORK, Verdict::Pass, true, None).await
        .err().unwrap().contains("绑定 SHA"));
    let sent = board.submit_manual_review_pass(&vessel, WORK, &head, "逐项核对图标与验收结果").await.unwrap();
    assert_eq!(sent.phase, Phase::Returned);
    let review = board.get(WORK).unwrap().review.unwrap();
    assert!(review.sent && review.text.starts_with("人工核验："));
    assert!(review.source_read.is_none() && review.evidence.is_none());
    server.abort();
}

#[tokio::test]
async fn note_delivery_survives_lost_reply_replay_restart_and_revocation_without_resending() {
    use axum::{Json, Router, http::{StatusCode, Uri}, routing::post};
    use std::sync::atomic::{AtomicUsize,Ordering};
    let posts = Arc::new(AtomicUsize::new(0));
    let reads = Arc::new(AtomicUsize::new(0));
    let posted = posts.clone();
    let fetched = reads.clone();
    let requests = Arc::new(Mutex::new(BTreeMap::<String,Value>::new()));
    let record = requests.clone();
    let server = Router::new()
        .route("/api/vessel/link/whoami", axum::routing::get(|| async {
            Json(json!({"ok":true,"who":"node","member":"alice","device":"desk"}))
        }))
        .route("/v1/projects/alpha/cards/{work}/notes",
            post(move |Json(body):Json<Value>| {
                let record = record.clone();
                let posted = posted.clone();
                async move {
                    posted.fetch_add(1,Ordering::SeqCst);
                    let id = body["request_id"].as_str().unwrap().to_owned();
                    record.lock().insert(id,body);
                    (StatusCode::BAD_GATEWAY,Json(json!({"error":"after_commit"})))
                }
            }).get(move |uri: Uri| {
                let requests = requests.clone();
                let fetched = fetched.clone();
                async move {
                    if fetched.fetch_add(1,Ordering::SeqCst) == 0 {
                        return (StatusCode::SERVICE_UNAVAILABLE,Json(json!({})));
                    }
                    let id = uri.query().unwrap().strip_prefix("request_id=").unwrap();
                    let Some(message) = requests.lock().get(id).cloned() else {
                        return (StatusCode::NOT_FOUND,Json(json!({})));
                    };
                    let value = message["text"].as_str().unwrap();
                    let digest = hex::encode(ring::digest::digest(&ring::digest::SHA256,value.as_bytes()));
                    let mut result = json!({"project_id":"alpha","work_id":WORK,"request_id":id,"author":"alice",
                        "kind":message["kind"],"round":1,"text_sha256":digest,"message_id":9,"thread_id":2,"source_id":"a".repeat(64)});
                    match value {
                        "异项目" => result["project_id"]=json!("beta"),
                        "异成员" => result["author"]=json!("bob"),
                        "异轮次" => result["round"]=json!(2),
                        "异原文" => result["text_sha256"]=json!("b".repeat(64)),
                        "异工作号" => result["work_id"]=json!("wk-20261204-0100-aa02"),
                        _ => {}
                    }
                    (StatusCode::OK,Json(result))
                }
            }));
    let tcp = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST,0)).await.unwrap();
    let endpoint = format!("http://{}",tcp.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(tcp,server).await.unwrap() });
    let (vessel,session) = mock_vessel(&endpoint,BTreeMap::from([("alpha".into(),("demo".into(),None))])).await;
    let (_repo,state,tree,board) = armed(&local(9));
    let key = token(&tree);
    let mut run = board.get(WORK).unwrap();
    run.execution.round=1;
    board.store(&run).unwrap();
    for _ in 0..10 {
        board.tool(WORK,&key,&tree,"card_progress",json!({"text":"检查回执"})).await.unwrap();
    }
    assert_eq!(board.get(WORK).unwrap().outbox.len(),1);
    assert!(board.post_notes(&vessel).await);
    assert_eq!(board.get(WORK).unwrap().progress[0].team,Share::Checking);
    let resumed = CardBoard::open(state.path());
    assert!(!resumed.post_notes(&vessel).await);
    assert_eq!(reads.load(Ordering::SeqCst),1,"读取失败必须退避");
    let mut saved = serde_json::to_value(resumed.get(WORK).unwrap()).unwrap();
    saved["outbox"][0]["after"]=json!(0);
    resumed.store(&serde_json::from_value(saved).unwrap()).unwrap();
    session.inbox.lock().revoked_projects.insert("alpha".into());
    assert!(!resumed.post_notes(&vessel).await);
    assert_eq!(reads.load(Ordering::SeqCst),1,"撤权不能查回执");
    session.inbox.lock().revoked_projects.clear();
    assert!(resumed.post_notes(&vessel).await);
    for _ in 0..10 { assert!(!resumed.post_notes(&vessel).await); }
    assert_eq!(posts.load(Ordering::SeqCst),1);
    assert_eq!(reads.load(Ordering::SeqCst),2);
    let mut run=resumed.get(WORK).unwrap();
    assert_eq!(run.progress[0].team,Share::Posted);
    assert!(run.outbox.is_empty());
    run.progress.clear();
    for text in ["异项目","异成员","异轮次","异原文","异工作号"] {
        let note = Note {text:text.into(),at:now(),team:Share::Pending};
        run.queue_note(&note,false).unwrap();
        run.progress.push(note);
    }
    run.summary = Some(Note { text:"旧版本已尝试".into(),at:now(),team:Share::Pending });
    resumed.store(&run).unwrap();
    assert!(resumed.post_notes(&vessel).await);
    let run=resumed.get(WORK).unwrap();
    assert!(run.progress.iter().chain(run.summary.iter()).all(|n| n.team==Share::Unconfirmed));
    assert!(!resumed.post_notes(&vessel).await);
    assert_eq!(posts.load(Ordering::SeqCst),6,"旧版记录和错误回执都不能重发");
    server.abort();
}

#[test]
fn note_delivery_never_replaces_a_readable_record_with_an_oversized_one() {
    let state=tempfile::tempdir().unwrap();
    let board=CardBoard::open(state.path());
    let mut card=run(WORK,state.path(),&"1".repeat(40),Phase::Working);
    board.store(&card).unwrap();
    card.note=Some("x".repeat(FILE_LIMIT as usize));
    assert!(board.store(&card).is_err());
    assert!(CardBoard::open(state.path()).get(WORK).unwrap().note.is_none());
}

#[tokio::test]
async fn work_notes_wait_to_go_to_the_card_discussion() {
    let (_repo, _state, tree, board) = armed(&local(9));
    let key = token(&tree);
    board.tool(WORK, &key, &tree, "card_progress", json!({ "text": "先把 Tab 理了一遍" })).await.unwrap();
    board.tool(WORK, &key, &tree, "submit_evidence", json!({ "summary": "改完了" })).await.unwrap();
    let card = board.get(WORK).unwrap();
    assert_eq!((card.progress[0].team, card.summary.as_ref().unwrap().team), (Share::Pending, Share::Pending));
    // 以前记的进展没有这个字段：只留在本机，不补发。
    let old: Note = serde_json::from_value(json!({ "text": "旧的", "at": 1 })).unwrap();
    assert_eq!(old.team, Share::Local);
}

#[test]
fn codex_hold_survives_a_missing_sample_until_recovery_is_confirmed() {
    let state = tempfile::tempdir().unwrap();
    let board = CardBoard::open(state.path());
    let mut card = run(WORK, state.path(), &"0".repeat(40), Phase::Working);
    let now = now();
    let limit = || quota::limit("usage limit", now).unwrap();
    let initial = quota::with_slot_reset(limit(), Some(now + 90), now);
    (card.phase, card.note) = board.hold(&mut card, initial, now, None);
    let held = card.quota.clone().unwrap();
    assert!(held.slot_reset);
    assert_eq!(held.until, Some(now + 90));
    board.take_notices();
    for sample in [None, Some(Usage { near: false, exhausted: true, recovery: None })] {
        assert_eq!(board.hold(&mut card, limit(), now, sample), (Phase::Waiting, card.note.clone()));
        assert_eq!(card.quota.as_ref(), Some(&held));
    }
    assert!(board.take_notices().is_empty());
    let clear = Usage { near: false, exhausted: false, recovery: None };
    board.hold(&mut card, limit(), now, Some(clear));
    let after = card.quota.unwrap();
    assert!(!after.slot_reset && after.until.is_none() && after.resume_at.is_none());
}

fn task_of(work: &str, head: &str) -> crate::vessel_client::BoardTask {
    crate::vessel_client::BoardTask {
        work_id: work.into(),
        tier: "standard".into(),
        head_sha: head.into(),
        commit: true,
        test: true,
        worker: "alice".into(),
        reviewers: vec!["bob".into()],
        ..Default::default()
    }
}

#[test]
fn a_returned_card_follows_the_review_and_the_merge() {
    let head = "1".repeat(40);
    let mut card = run(WORK, Path::new("/repo"), &"0".repeat(40), Phase::Returned);
    card.checked = Some(Checked {
        commit: head.clone(),
        exit_code: Some(0),
        passed: true,
        files: Vec::new(),
        output_sha256: "a".repeat(64),
        tail: String::new(),
        test_config: Vec::new(),
        at: 100,
    });
    card.step = Some(Step::Merge);
    card.awaiting = Some("bob".into());
    let mut team = crate::vessel::Team {
        project: "alpha".into(),
        access: "merge".into(),
        board: vec![crate::vessel::team::TeamCard {
            help: help(WORK),
            from_member: "bob".into(),
            stage: "verify".into(),
            progress: None,
            review: Some(crate::vessel_client::BoardReview {
                reviewer: "bob".into(),
                head_sha: head.clone(),
                verdict: "fail".into(),
                text: "导出的文件名没转义。\n结论：要改".into(),
                at: 200,
            }),
        }],
        tasks: vec![task_of(WORK, &head)],
        note: None,
    };
    // 还没审：不动。
    assert!(!review::settle(&mut card.clone(), &team, "alice"));
    // 任务板上还是上一次交回的提交：不动。
    team.tasks[0].head_sha = "2".repeat(40);
    assert!(!review::settle(&mut card.clone(), &team, "alice"));
    team.tasks[0].head_sha = head.clone();
    // 审查要改：退回来，带着报告，推荐「让它接着改」，替你说的话里有意见。
    let review_fail = crate::vessel_client::TaskReview { verdict: "fail".into(), head_sha: head.clone() };
    team.tasks[0].reviews.insert("bob".into(), review_fail);
    let mut back = card.clone();
    assert!(review::settle(&mut back, &team, "alice"));
    assert_eq!((back.phase, back.step, back.note.as_deref()), (Phase::Failed, None, Some("bob 审查要改")));
    assert_eq!(back.review.as_ref().unwrap().text, "导出的文件名没转义。\n结论：要改");
    assert_eq!(judge(&back).1, Some(Advice::Nudge));
    let said = nudge_message(&back);
    assert!(said.starts_with("bob 审查要改") && said.contains("没转义"), "{said}");
    // 审查过了：停在交回帮忙卡之前的，接着交回（能不能合都要交）。
    team.tasks[0].reviews.insert("bob".into(), crate::vessel_client::TaskReview { verdict: "pass".into(), head_sha: head.clone() });
    team.tasks[0].ready = true;
    let mut on = card.clone();
    on.step = Some(Step::Return);
    assert!(review::settle(&mut on, &team, "alice"));
    assert_eq!((on.phase, on.step, on.awaiting), (Phase::Returning, Some(Step::Return), None));
    // 停在合并之前的、你能合：接着合。
    team.tasks[0].can_merge = vec!["alice".into(), "bob".into()];
    let mut go = card.clone();
    assert!(review::settle(&mut go, &team, "alice"));
    assert_eq!((go.phase, go.step, go.awaiting), (Phase::Returning, Some(Step::Merge), None));
    // 你不能合：等出卡人合，不动。
    team.tasks[0].can_merge = vec!["bob".into()];
    assert!(!review::settle(&mut card.clone(), &team, "alice"));
    let mut wait = card.clone();
    wait.step = None;
    assert!(!review::settle(&mut wait, &team, "alice"));
    // 别人合了：已合并。
    team.tasks[0].merged = true;
    assert!(review::settle(&mut wait, &team, "alice"));
    assert_eq!(wait.phase, Phase::Merged);
    // 审查卡和没交回的卡不动。
    let mut other = card.clone();
    other.kind = Kind::Review;
    assert!(!review::settle(&mut other, &team, "alice"));
}

fn passed_at(commit: &str) -> Checked {
    Checked {
        commit: commit.into(),
        exit_code: Some(0),
        passed: true,
        files: Vec::new(),
        output_sha256: "a".repeat(64),
        tail: String::new(),
        test_config: Vec::new(),
        at: 100,
    }
}

#[test]
fn finished_cards_leave_their_worktrees_to_clean_up() {
    let head = "1".repeat(40);
    let mut merged = run(WORK, Path::new("/repo"), &"0".repeat(40), Phase::Merged);
    merged.worktree = Some("/w/bridge-wk".into());
    merged.checked = Some(passed_at(&head));
    assert_eq!(tidy::leftover(&merged, false).map(|left| left.head), Some(head.clone()));
    // 交回了还没合并：还可能退回来改，不清。
    let mut returned = merged.clone();
    returned.phase = Phase::Returned;
    assert!(tidy::leftover(&returned, false).is_none());
    // 审查卡：交了才清；被下一轮替掉的，交没交都过时了。
    let mut review = merged.clone();
    review.kind = Kind::Review;
    review.phase = Phase::Ready;
    review.review = Some(Review {
        reviewer: "bob".into(),
        head_sha: head.clone(),
        base_sha: String::new(),
        verdict: Some(Verdict::Pass),
        text: "结论：通过".into(),
        at: 100,
        sent: false,
        refused: false,
        source_read: None,
        evidence: None,
    });
    assert!(tidy::leftover(&review, false).is_none());
    assert!(tidy::leftover(&review, true).is_some());
    review.phase = Phase::Returned;
    review.review.as_mut().unwrap().sent = true;
    assert!(tidy::leftover(&review, false).is_some());
    // 没有工作树、没有验收记录的不算。
    merged.worktree = None;
    assert!(tidy::leftover(&merged, false).is_none());
}

#[cfg(unix)]
#[tokio::test]
async fn used_up_worktrees_are_offered_for_cleanup_only_when_nothing_would_be_lost() {
    use std::os::unix::fs::PermissionsExt;
    let (dir, base) = repo();
    let state = tempfile::tempdir().unwrap();
    let tree = state.path().join("bridge-wk");
    git(dir.path(), &["worktree", "add", "-q", tree.to_str().unwrap(), "-b", "side"]);
    let tree = tree.canonicalize().unwrap();
    let log = state.path().join("orca-calls.log");
    let script = state.path().join("orca");
    // `worktree ps` 照这个文件回；有 orca-down 就当 Orca 没开。
    let ps = state.path().join("orca-ps.json");
    let down = state.path().join("orca-down");
    let idle = r#"{"ok":true,"result":{"worktrees":[]}}"#;
    std::fs::write(&ps, idle).unwrap();
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\ncase \"$1 $2\" in\n  'agent-context --json') echo '{{\"commands\":[{{\"path\":[\"worktree\",\"rm\"],\"allowedFlags\":[]}},{{\"path\":[\"worktree\",\"ps\"],\"allowedFlags\":[]}}]}}' ;;\n  'worktree ps') [ -e '{down}' ] && exit 1; cat '{ps}' ;;\n  'worktree rm') p=\"${{4#path:}}\"; git -C \"$p\" worktree remove \"$p\" >/dev/null 2>&1 && echo '{{\"ok\":true,\"result\":{{}}}}' || exit 1 ;;\nesac\n",
            log.display(),
            down = down.display(),
            ps = ps.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut desk = Desk::open(
        state.path().join("desk"),
        &state.path().join("prison"),
        Arc::new(crate::terminal::Terminals::new(|_| {})),
        format!("{}:0", std::net::Ipv4Addr::LOCALHOST),
        |_| {},
    )
    .unwrap();
    desk.orca = Arc::new(orca::Orca::with_program(state.path(), script));
    let board = CardBoard::open(state.path());
    let mut card = run(WORK, dir.path(), &base, Phase::Merged);
    card.worktree = Some(tree.clone());
    card.checked = Some(passed_at(&base));
    board.store(&card).unwrap();
    let rescan = |board: &CardBoard| board.tidy_soon();

    // 合并了、干净、提交就是交回的那一个：能清。
    assert!(board.tidy_scan(&desk).await);
    let view = board.tidy_view();
    assert_eq!((view.ready.len(), view.kept.len()), (1, 0));
    assert_eq!(view.ready[0].goal, "修好导出按钮");
    let approved = [TidyTarget {
        scope: card.scope.clone(), project: card.card.project_id.clone(), key: card.key().to_owned(),
        work_id: WORK.into(), worktree: tree.clone(), head: base.clone(),
    }];
    for changed in [
        TidyTarget { head: "0".repeat(40), ..approved[0].clone() },
        TidyTarget { scope: "changed".into(), ..approved[0].clone() },
        TidyTarget { project: "another".into(), ..approved[0].clone() },
        TidyTarget { key: "later".into(), ..approved[0].clone() },
    ] {
        assert!(board.tidy(&desk, &[changed]).await.is_err());
    }
    assert!(tree.exists());
    // 五分钟内不重核。
    assert!(!board.tidy_scan(&desk).await);
    // 忽略项也可能是机主唯一的构建产物，不能随干净工作树一起移除。
    let exclude = dir.path().join(".git/info/exclude");
    std::fs::write(&exclude, "build-cache/\n").unwrap();
    std::fs::create_dir(tree.join("build-cache")).unwrap();
    std::fs::write(tree.join("build-cache/out.bin"), "sample").unwrap();
    rescan(&board);
    board.tidy_scan(&desk).await;
    assert!(board.tidy_view().ready.is_empty(), "忽略产物仍在时，不允许清理");
    std::fs::rename(tree.join("build-cache"), state.path().join("saved")).unwrap();
    // 有没提交的改动：不动。
    std::fs::write(tree.join("scratch.txt"), "x").unwrap();
    rescan(&board);
    board.tidy_scan(&desk).await;
    assert_eq!(board.tidy_view().kept[0].kept.as_deref(), Some("有没提交的改动"));
    std::fs::remove_file(tree.join("scratch.txt")).unwrap();
    // 有只在本机的提交：不动。
    git(&tree, &["commit", "-q", "--allow-empty", "-m", "local"]);
    rescan(&board);
    board.tidy_scan(&desk).await;
    assert!(board.tidy_view().kept[0].kept.as_deref().unwrap().contains("只在本机的提交"));
    git(&tree, &["reset", "-q", "--hard", &base]);
    // 被锁住：不动。
    git(dir.path(), &["worktree", "lock", tree.to_str().unwrap()]);
    rescan(&board);
    board.tidy_scan(&desk).await;
    assert_eq!(board.tidy_view().kept[0].kept.as_deref(), Some("被锁住了"));
    assert!(board.tidy(&desk, &approved).await.is_err());
    assert!(tree.exists());
    git(dir.path(), &["worktree", "unlock", tree.to_str().unwrap()]);
    // 智能体还在跑：不动。
    let working = json!({"ok": true, "result": {"worktrees": [
        {"worktreeId": format!("repo::{}", tree.display()), "path": tree, "status": "working"}
    ]}});
    std::fs::write(&ps, working.to_string()).unwrap();
    rescan(&board);
    board.tidy_scan(&desk).await;
    assert_eq!(board.tidy_view().kept[0].kept.as_deref(), Some("智能体还在跑"));
    std::fs::write(&ps, idle).unwrap();
    // Orca 没开：看不出智能体还在不在跑，不动。
    std::fs::write(&down, "").unwrap();
    rescan(&board);
    board.tidy_scan(&desk).await;
    assert!(board.tidy_view().kept[0].kept.as_deref().unwrap().starts_with("Orca 没开"));
    std::fs::remove_file(&down).unwrap();
    // 它问你的话还没定：不动。
    let mut asked = board.get(WORK).unwrap();
    asked.asks.push(Ask {
        id: 1,
        what: AskKind::Question { text: "要不要顺手改文档？".into(), options: Vec::new() },
        at: 1,
        reply: None,
    });
    board.store(&asked).unwrap();
    rescan(&board);
    board.tidy_scan(&desk).await;
    assert_eq!(board.tidy_view().kept[0].kept.as_deref(), Some("它问你的话、想出的卡还没定"));
    asked.asks.clear();
    board.store(&asked).unwrap();

    // 清：删掉工作树，不带 --force；卡的记录里不再有它。
    rescan(&board);
    board.tidy_scan(&desk).await;
    assert!(board.tidy(&desk, &[]).await.is_err());
    // 预览后，另一棵干净的工作树也合并了。它不在用户确认的范围里。
    let later = state.path().join("later-tree");
    git(dir.path(), &["worktree", "add", "-q", "--detach", later.to_str().unwrap(), &base]);
    let mut second = card.clone();
    second.card.work_id = "wk-20261204-0100-a1b2".into();
    second.run_id = second.card.work_id.clone();
    second.worktree = Some(later.clone());
    board.store(&second).unwrap();
    let done = board.tidy(&desk, &approved).await.unwrap();
    assert_eq!((done.removed, done.kept.len()), (1, 0));
    assert!(!tree.exists());
    assert_eq!(board.get(WORK).unwrap().worktree, None);
    assert!(later.exists());
    assert_eq!(board.tidy_view().ready.len(), 1);
    assert_eq!(board.tidy_view().ready[0].worktree, later);
    second.phase = Phase::Working;
    board.store(&second).unwrap();
    let calls = std::fs::read_to_string(&log).unwrap();
    assert!(calls.contains(&format!("worktree rm --worktree path:{} --json", tree.display())), "{calls}");
    assert!(!calls.contains("--force"), "{calls}");

    // 被裁掉的卡的工作树另记下来，舰桥重开也还在；已经不在了的不再记。
    let other = state.path().join("bridge-review");
    git(dir.path(), &["worktree", "add", "-q", "--detach", other.to_str().unwrap(), &base]);
    let mut old = run("wk-20261204-0100-ffff", dir.path(), &base, Phase::Returned);
    old.kind = Kind::Review;
    old.worktree = Some(other.canonicalize().unwrap());
    old.review = Some(Review {
        reviewer: "bob".into(),
        head_sha: base.clone(),
        base_sha: base.clone(),
        verdict: Some(Verdict::Fail),
        text: "结论：要改".into(),
        at: 100,
        sent: false,
        refused: false,
        source_read: None,
        evidence: None,
    });
    board.retire(&[old], true);
    let again = CardBoard::open(state.path());
    again.tidy_soon();
    again.tidy_scan(&desk).await;
    assert_eq!(again.tidy_view().ready.len(), 1);
    std::fs::remove_dir_all(&other).unwrap();
    again.tidy_soon();
    again.tidy_scan(&desk).await;
    assert!(again.tidy_view().ready.is_empty() && again.tidy_view().kept.is_empty());
    assert!(CardBoard::open(state.path()).tidy_view().ready.is_empty());
}

async fn mock_vessel(
    endpoint: &str,
    projects: BTreeMap<String, (String, Option<PathBuf>)>,
) -> (Vessel, Arc<Session>) {
    let client = crate::vessel_client::VesselClient::with_intel(
        endpoint,
        None,
        format!("bvl_{}", "A".repeat(43)),
        Some(format!("bm_{}", "B".repeat(43))),
    )
    .unwrap();
    let who = client.whoami().await.unwrap();
    let (auth_expired_tx, _) = tokio::sync::watch::channel(false);
    let session = Arc::new(Session {
        endpoint: endpoint.to_owned(),
        member: who.member.clone(),
        launch_binding: client.help_binding(&who),
        clean: crate::local_clean::CleanLink::new(client.clone(), who, None).unwrap(),
        client,
        projects,
        clean_ops: Default::default(),
        health: Default::default(),
        health_request: Default::default(),
        inbox: Default::default(),
        team_now: Default::default(),
        auth_expired_tx,
    });
    let vessel = Vessel::default();
    let task = tokio::spawn(std::future::pending::<()>());
    *vessel.runtime.lock() = Some((session.clone(), task));
    (vessel, session)
}

#[cfg(unix)]
#[tokio::test]
async fn tidy_protects_reused_review_worktrees_blocked_waiting_truncated_and_open_asks() {
    use std::os::unix::fs::PermissionsExt;
    let (dir, base) = repo();
    let state = tempfile::tempdir().unwrap();
    let tree = state.path().join("bridge-review-wk");
    git(dir.path(), &["worktree", "add", "-q", "--detach", tree.to_str().unwrap(), &base]);
    let tree = tree.canonicalize().unwrap();
    let script = state.path().join("orca");
    let ps = state.path().join("orca-ps.json");
    let idle = r#"{"ok":true,"result":{"truncated":false,"worktrees":[]}}"#;
    std::fs::write(&ps, idle).unwrap();
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\ncase \"$1 $2\" in\n  'agent-context --json') echo '{{\"commands\":[{{\"path\":[\"worktree\",\"rm\"],\"allowedFlags\":[]}},{{\"path\":[\"worktree\",\"ps\"],\"allowedFlags\":[]}}]}}' ;;\n  'worktree ps') cat '{}' ;;\n  'worktree rm') p=\"${{4#path:}}\"; git -C \"$p\" worktree remove \"$p\" >/dev/null 2>&1 && echo '{{\"ok\":true,\"result\":{{}}}}' || exit 1 ;;\nesac\n",
            ps.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut desk = Desk::open(
        state.path().join("desk"),
        &state.path().join("prison"),
        Arc::new(crate::terminal::Terminals::new(|_| {})),
        format!("{}:0", std::net::Ipv4Addr::LOCALHOST),
        |_| {},
    )
    .unwrap();
    desk.orca = Arc::new(orca::Orca::with_program(state.path(), script));
    let board = CardBoard::open(state.path());

    // (a) Broken 审查卡被重启并复用同一棵工作树：即使此前 retire 进 leftovers，活跃运行持有它时不得被清理，且 unretire 会清掉旧记录。
    let mut broken_review = run(WORK, dir.path(), &base, Phase::Broken);
    broken_review.kind = Kind::Review;
    broken_review.worktree = Some(tree.clone());
    broken_review.review = Some(Review {
        reviewer: "bob".into(),
        head_sha: base.clone(),
        base_sha: base.clone(),
        verdict: None,
        text: String::new(),
        at: 100,
        sent: false,
        refused: false,
        source_read: None,
        evidence: None,
    });
    board.retire(&[broken_review.clone()], true);
    let mut restarted = broken_review.clone();
    restarted.phase = Phase::Working;
    board.store(&restarted).unwrap();
    board.tidy_soon();
    board.tidy_scan(&desk).await;
    assert!(board.tidy_view().ready.is_empty() && board.tidy_view().kept.is_empty());
    assert!(board.tidy(&desk, &[]).await.is_err());
    assert!(tree.exists(), "重启中的审查工作树绝不能被删");
    board.unretire(&tree);
    assert!(board.leftovers.lock().is_empty());

    // (b) blocked / waiting 状态和 truncated: true 的 ps 都必须保守保留工作树。
    let mut done = run(WORK, dir.path(), &base, Phase::Merged);
    done.worktree = Some(tree.clone());
    done.checked = Some(passed_at(&base));
    board.store(&done).unwrap();

    for state_name in ["blocked", "waiting"] {
        let payload = json!({"ok": true, "result": {"truncated": false, "worktrees": [
            {"worktreeId": format!("repo::{}", tree.display()), "path": tree, "status": "active",
             "agents": [{"paneKey": "p1", "state": state_name}]}
        ]}});
        std::fs::write(&ps, payload.to_string()).unwrap();
        board.tidy_soon();
        board.tidy_scan(&desk).await;
        assert!(board.tidy_view().ready.is_empty(), "{state_name} 不得可清");
        assert_eq!(board.tidy_view().kept[0].kept.as_deref(), Some("智能体还在跑"));
    }

    let truncated = json!({"ok": true, "result": {"truncated": true, "worktrees": []}});
    std::fs::write(&ps, truncated.to_string()).unwrap();
    board.tidy_soon();
    board.tidy_scan(&desk).await;
    assert!(board.tidy_view().ready.is_empty(), "truncated ps 不得放行清理");
    assert!(
        board.tidy_view().kept[0]
            .kept
            .as_deref()
            .is_some_and(|why| why.contains("截断"))
    );
    assert!(board.tidy(&desk, &[]).await.is_err());
    assert!(tree.exists());

    // (c) 带未决 asks 的卡不被 trim 淘汰；即便被替换 retire 进 Leftover，open_asks 也会拦住清理。
    let mut runs = BTreeMap::new();
    let oldest_id = "wk-20261204-0100-0000";
    let second_id = "wk-20261204-0100-0001";
    for n in 0..=RUN_LIMIT {
        let work = format!("wk-20261204-0100-{n:04x}");
        let mut item = run(&work, dir.path(), &base, Phase::Merged);
        item.updated_at = n as i64;
        if n == 0 {
            item.asks.push(Ask {
                id: 1,
                what: AskKind::Question { text: "要不要顺手改文档？".into(), options: Vec::new() },
                at: 1,
                reply: None,
            });
        }
        runs.insert(work, item);
    }
    let dropped = trim(&mut runs);
    assert!(runs.contains_key(oldest_id), "带未决提问的卡不能被 trim 裁掉");
    assert!(!runs.contains_key(second_id), "应淘汰最早且没有未决提问的已结束卡");
    assert_eq!(dropped.len(), 1);
    assert_eq!(dropped[0].card.work_id, second_id);

    // 被替换 retire 的旧审查卡若带未决提问，Leftover 也拦住清理。
    std::fs::write(&ps, idle).unwrap();
    let state2 = tempfile::tempdir().unwrap();
    let board2 = CardBoard::open(state2.path());
    let mut ask_review = broken_review;
    ask_review.asks.push(Ask {
        id: 1,
        what: AskKind::Question { text: "要改吗？".into(), options: Vec::new() },
        at: 1,
        reply: None,
    });
    board2.retire(&[ask_review], true);
    board2.tidy_soon();
    board2.tidy_scan(&desk).await;
    assert!(board2.tidy_view().ready.is_empty());
    assert_eq!(
        board2.tidy_view().kept[0].kept.as_deref(),
        Some("它问你的话、想出的卡还没定")
    );
}

#[tokio::test]
async fn catch_up_refuses_dirty_worktree_and_handles_rebase_base_and_receipt_reset() {
    use axum::{Json, Router, routing::{get, post}};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let (origin_dir, base) = repo();
    let origin = origin_dir.path();
    // 造一个本机 clone，带有 origin 远端，方便测试 fetch/merge。
    let clone_dir = tempfile::tempdir().unwrap();
    let work_path = clone_dir.path().join("clone");
    git(origin, &["clone", "-q", origin.to_str().unwrap(), work_path.to_str().unwrap()]);
    git(&work_path, &["config", "user.name", "tester"]);
    git(&work_path, &["config", "user.email", "tester@example.invalid"]);
    git(&work_path, &["checkout", "-q", "-b", "card"]);
    std::fs::write(work_path.join("card.txt"), "card\n").unwrap();
    git(&work_path, &["add", "-A"]);
    git(&work_path, &["commit", "-q", "-m", "card"]);
    let card_head = git(&work_path, &["rev-parse", "HEAD"]);

    // origin/work 前进一步（M1），再前进一步（M2，模拟 pod_rebase 返回 base != main）。
    std::fs::write(origin.join("main1.txt"), "m1\n").unwrap();
    git(origin, &["add", "-A"]);
    git(origin, &["commit", "-q", "-m", "main 1"]);
    let m1 = git(origin, &["rev-parse", "HEAD"]);

    // 先把 M1 拉进 clone，准备测脏工作树和正常 catch_up。
    git(&work_path, &["fetch", "-q", "origin", "refs/heads/work"]);

    std::fs::write(origin.join("main2.txt"), "m2\n").unwrap();
    git(origin, &["add", "-A"]);
    git(origin, &["commit", "-q", "-m", "main 2"]);
    let m2 = git(origin, &["rev-parse", "HEAD"]);

    let rebase_hits = Arc::new(AtomicUsize::new(0));
    let rebase_base = Arc::new(Mutex::new(m2.clone()));
    let hits_for_route = rebase_hits.clone();
    let base_for_route = rebase_base.clone();
    let tcp = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let endpoint = format!("http://{}", tcp.local_addr().unwrap());
    let app = Router::new()
        .route(
            "/api/vessel/link/whoami",
            get(|| async {
                Json(json!({"ok":true,"who":"node","member":"alice","device":"desk"}))
            }),
        )
        .route(
            "/api/vessel/pod/rebase",
            post(move || {
                let hits = hits_for_route.clone();
                let target = base_for_route.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    let sha = target.lock().clone();
                    Json(json!({"ok": true, "base_sha": sha}))
                }
            }),
        );
    let server = tokio::spawn(async move { axum::serve(tcp, app).await.unwrap() });
    let (_vessel, session) = mock_vessel(
        &endpoint,
        BTreeMap::from([("alpha".into(), ("demo".into(), Some(work_path.clone())))]),
    )
    .await;

    let state = tempfile::tempdir().unwrap();
    let board = CardBoard::open(state.path());

    // 1. 验收后工作树出现未提交脏改动：catch_up 必须拒绝自动合并/提交，清 resume，转 Verifying 等人重审。
    std::fs::write(work_path.join("unverified.txt"), "dirty\n").unwrap();
    let mut dirty_run = run(WORK, &work_path, &base, Phase::Returning);
    dirty_run.worktree = Some(work_path.clone());
    dirty_run.checked = Some(passed_at(&card_head));
    dirty_run.step = Some(Step::Merge);
    dirty_run.resume = true;
    dirty_run.receipt = true;
    board.store(&dirty_run).unwrap();
    board
        .catch_up(&session, &mut dirty_run, &work_path, "refs/heads/work", &m1)
        .await
        .unwrap();
    assert_eq!(dirty_run.phase, Phase::Verifying);
    assert!(!dirty_run.resume, "脏工作树绝对不能设 resume=true 自动交回");
    assert_eq!(dirty_run.step, None);
    assert_eq!(dirty_run.note.as_deref(), Some("验收后又有改动，重新验收"));
    assert_eq!(git(&work_path, &["rev-parse", "HEAD"]), card_head, "不得自动合并或提交");
    assert!(work_path.join("unverified.txt").exists());
    assert_eq!(rebase_hits.load(Ordering::SeqCst), 0);

    // 2. 清理脏文件后：catch_up 合入 M1，pod_rebase 返回更新的 M2 (!= M1)，应拉取并合入 M2，同时重置 receipt=false。
    std::fs::remove_file(work_path.join("unverified.txt")).unwrap();
    let mut clean_run = run(WORK, &work_path, &base, Phase::Returning);
    clean_run.worktree = Some(work_path.clone());
    clean_run.checked = Some(passed_at(&card_head));
    clean_run.step = Some(Step::Merge);
    clean_run.receipt = true;
    board.store(&clean_run).unwrap();
    board
        .catch_up(&session, &mut clean_run, &work_path, "refs/heads/work", &m1)
        .await
        .unwrap();
    assert_eq!(clean_run.phase, Phase::Verifying);
    assert!(clean_run.resume);
    assert!(!clean_run.receipt, "rebase 后必须重置 receipt=false 以便重新交回 H2 证据");
    assert_eq!(clean_run.base, m2);
    assert_eq!(clean_run.step, None);
    assert!(work_path.join("main1.txt").exists() && work_path.join("main2.txt").exists());
    assert_eq!(rebase_hits.load(Ordering::SeqCst), 1);

    // 3. 若 pod_rebase 返回的 base != main 与当前卡改动冲突：转 Phase::Failed、列出冲突文件、resume=false。
    let clash_head = git(&work_path, &["rev-parse", "HEAD"]);
    std::fs::write(origin.join("card.txt"), "conflict-from-main\n").unwrap();
    git(origin, &["add", "-A"]);
    git(origin, &["commit", "-q", "-m", "main conflict"]);
    let m3 = git(origin, &["rev-parse", "HEAD"]);
    *rebase_base.lock() = m3.clone();
    let mut conflict_run = run(WORK, &work_path, &m2, Phase::Returning);
    conflict_run.worktree = Some(work_path.clone());
    conflict_run.checked = Some(passed_at(&clash_head));
    conflict_run.step = Some(Step::Merge);
    conflict_run.receipt = true;
    board.store(&conflict_run).unwrap();
    board
        .catch_up(&session, &mut conflict_run, &work_path, "refs/heads/work", &m2)
        .await
        .unwrap();
    assert_eq!(conflict_run.phase, Phase::Failed);
    assert!(!conflict_run.resume);
    assert!(!conflict_run.receipt);
    assert!(conflict_run.note.as_deref().unwrap().contains("card.txt"));
    assert_eq!(git(&work_path, &["rev-parse", "HEAD"]), clash_head);
    assert!(git(&work_path, &["status", "--porcelain"]).is_empty());

    server.abort();
}

#[tokio::test]
async fn card_tokens_are_revoked_on_terminal_phases_and_knowledge_and_notes_honor_revocation() {
    use axum::{Json, Router, routing::{get, post}};
    use std::sync::atomic::{AtomicUsize, Ordering};

    // 1. Returned / Merged / Broken 任一阶段都必须立即撤销令牌并删掉 bridge-card.json，serve_tools 也不重新发牌。
    for phase in [Phase::Returned, Phase::Merged, Phase::Broken] {
        let (_repo, _state, tree, board) = armed(&local(9));
        let key = token(&tree);
        assert!(board.tool(WORK, &key, &tree, "card_get", json!({})).await.is_ok());

        let mut card = board.get(WORK).unwrap();
        card.phase = phase;
        board.store(&card).unwrap();
        assert!(
            crate::card_tools::read_card_file(&tree).is_none(),
            "{phase:?} 必须删除 bridge-card.json"
        );
        assert_eq!(
            board.tool(WORK, &key, &tree, "card_get", json!({})).await.unwrap_err(),
            ToolError::Unknown,
            "{phase:?} 后旧令牌必须被拒绝"
        );
        // 重启 serve_tools 也不给终态/出错卡发令牌。
        board.serve_tools(&local(9));
        assert!(
            crate::card_tools::read_card_file(&tree).is_none(),
            "serve_tools 不得给 {phase:?} 重新发牌"
        );
    }

    // 2. Broken 卡经 retry 回到 Working 后重新发牌。
    {
        let (_repo, _state, tree, board) = armed(&local(9));
        let mut card = board.get(WORK).unwrap();
        card.phase = Phase::Broken;
        board.store(&card).unwrap();
        assert!(crate::card_tools::read_card_file(&tree).is_none());
        board.retry(WORK).unwrap();
        let fresh = token(&tree);
        assert!(board.tool(WORK, &fresh, &tree, "card_get", json!({})).await.is_ok());
    }

    // 3. knowledge() 和 post_notes() 在项目撤销或令牌过期时必须 fail-closed（0 次外发 HTTP）。
    let mcp_hits = Arc::new(AtomicUsize::new(0));
    let note_hits = Arc::new(AtomicUsize::new(0));
    let m_hits = mcp_hits.clone();
    let n_hits = note_hits.clone();
    let tcp = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let endpoint = format!("http://{}", tcp.local_addr().unwrap());
    let app = Router::new()
        .route(
            "/api/vessel/link/whoami",
            get(|| async {
                Json(json!({"ok":true,"who":"node","member":"alice","device":"desk"}))
            }),
        )
        .route(
            "/mcp",
            post(move || {
                let hits = m_hits.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    Json(json!({"jsonrpc":"2.0","id":1,"result":{"contents":[{"uri":"vessel://kb-docs/alpha","mimeType":"application/json","text":"{\"documents\":[]}"}]}}))
                }
            }),
        )
        .route(
            "/v1/projects/alpha/cards/{work}/notes",
            post(move || {
                let hits = n_hits.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    Json(json!({"ok":true,"message_id":7}))
                }
            }),
        );
    let server = tokio::spawn(async move { axum::serve(tcp, app).await.unwrap() });
    let (vessel, session) = mock_vessel(
        &endpoint,
        BTreeMap::from([("alpha".into(), ("demo".into(), None))]),
    )
    .await;

    let (_repo, _state, tree, board) = armed(&local(9));
    let key = token(&tree);

    // 阶段非活跃（Returning）时 knowledge 必须拒绝。
    let mut card = board.get(WORK).unwrap();
    card.phase = Phase::Returning;
    board.store(&card).unwrap();
    assert_eq!(
        refusal(board.knowledge(&vessel, WORK, &key, &tree, json!({"op": "list"})).await),
        "这张卡已经交回了，工具停用"
    );
    card.phase = Phase::Working;
    board.store(&card).unwrap();

    // 项目被撤销：knowledge 拒绝，post_notes 不发任何 HTTP。
    board
        .tool(WORK, &key, &tree, "card_progress", json!({"text": "普通进展"}))
        .await
        .unwrap();
    session.inbox.lock().revoked_projects.insert("alpha".into());
    assert!(
        refusal(board.knowledge(&vessel, WORK, &key, &tree, json!({"op": "list"})).await)
            .contains("授权已变更")
    );
    assert!(!board.post_notes(&vessel).await);
    assert_eq!(mcp_hits.load(Ordering::SeqCst), 0);
    assert_eq!(note_hits.load(Ordering::SeqCst), 0);

    // auth_expired：knowledge 拒绝，post_notes 不发任何 HTTP。
    session.inbox.lock().revoked_projects.clear();
    session.inbox.lock().auth_expired = true;
    assert!(
        refusal(board.knowledge(&vessel, WORK, &key, &tree, json!({"op": "list"})).await)
            .contains("令牌已失效")
    );
    assert!(!board.post_notes(&vessel).await);
    assert_eq!(mcp_hits.load(Ordering::SeqCst), 0);
    assert_eq!(note_hits.load(Ordering::SeqCst), 0);

    // 恢复授权后：含敏感内容的进展本地直接标记 Share::Kept，0 次发往网络；普通进展成功外发为 Share::Posted。
    session.inbox.lock().auth_expired = false;
    let sensitive_note = ["读了 /", "home", "/alice/.env"].concat();
    board
        .tool(
            WORK,
            &key,
            &tree,
            "card_progress",
            json!({"text": sensitive_note}),
        )
        .await
        .unwrap();
    assert!(board.post_notes(&vessel).await);
    let after = board.get(WORK).unwrap();
    assert_eq!(after.progress[0].team, Share::Posted);
    assert_eq!(after.progress[1].team, Share::Kept);
    assert_eq!(note_hits.load(Ordering::SeqCst), 1, "敏感进展不得外发");

    server.abort();
}

fn utf16_bytes(text: &str, little_endian: bool, with_bom: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() * 2 + 2);
    if with_bom {
        out.extend_from_slice(if little_endian { &[0xff, 0xfe] } else { &[0xfe, 0xff] });
    }
    for unit in text.encode_utf16() {
        out.extend_from_slice(&if little_endian {
            unit.to_le_bytes()
        } else {
            unit.to_be_bytes()
        });
    }
    out
}

#[tokio::test]
async fn push_scans_git_objects_and_fails_closed() {
    let origin = tempfile::tempdir().unwrap();
    git(origin.path(), &["init", "-q", "--bare"]);

    let (dir, base) = repo();
    let root = dir.path();
    git(root, &["remote", "add", "origin", origin.path().to_str().unwrap()]);
    git(root, &["push", "-q", "origin", &format!("{base}:refs/heads/main")]);
    let branch = format!("handback/alice/{WORK}");
    let assert_no_handback_ref = || {
        assert_eq!(
            git(origin.path(), &["for-each-ref", "refs/heads/handback"]),
            "",
            "被拦截的推送不得向远端写入任何 handback 引用"
        );
    };
    let assert_blocked = |res: Result<(), PushError>, needle: &str, secret: Option<&str>| {
        match res.unwrap_err() {
            PushError::Blocked(err) => {
                assert!(err.contains(needle), "unexpected err: {err}");
                if let Some(secret) = secret {
                    assert!(!err.contains(secret), "err must not echo secret: {err}");
                }
            }
            PushError::Transient(err) => panic!("expected PushError::Blocked, got Transient({err})"),
        }
        assert_no_handback_ref();
    };

    // 1. 普通文件名正文含凭证：推送前拦下，且报错不回显原文。
    let secret_body = ["sk-", &"a".repeat(24)].concat();
    std::fs::write(root.join("src_note.txt"), format!("note = {secret_body}\n")).unwrap();
    git(root, &["add", "src_note.txt"]);
    git(root, &["commit", "-q", "-m", "add note"]);
    let bad_body = git(root, &["rev-parse", "HEAD"]);
    assert_blocked(push(root, &base, &bad_body, &branch).await, "疑似凭证", Some(&secret_body));

    // 2. UTF-16LE/BE（含 BOM 与无 BOM）正文含凭证：解码补扫拦下且不回显原文。
    for (name, sample, le, bom) in [
        ("utf16_le_bom.txt", ["sk-", &"d".repeat(24)].concat(), true, true),
        ("utf16_be_bom.txt", ["Bearer ", &"e".repeat(24)].concat(), false, true),
        ("utf16_le_nobom.txt", ["ghp_", &"f".repeat(36)].concat(), true, false),
        ("utf16_be_nobom.txt", ["api_key = \"", &"g".repeat(20), "\""].concat(), false, false),
    ] {
        git(root, &["reset", "-q", "--hard", &base]);
        let payload = format!("header line\n{sample}\n");
        std::fs::write(root.join(name), utf16_bytes(&payload, le, bom)).unwrap();
        git(root, &["add", name]);
        git(root, &["commit", "-q", "-m", "utf16 note"]);
        let head = git(root, &["rev-parse", "HEAD"]);
        assert_blocked(push(root, &base, &head, &branch).await, "疑似凭证", Some(&sample));
    }

    // 3. 早期提交含凭证、最终提交已删除：新增历史仍含该对象，必须拦下。
    git(root, &["reset", "-q", "--hard", &base]);
    let secret_hist = ["ghp_", &"b".repeat(36)].concat();
    std::fs::write(root.join("temp_leak.txt"), format!("{secret_hist}\n")).unwrap();
    git(root, &["add", "temp_leak.txt"]);
    git(root, &["commit", "-q", "-m", "temp leak"]);
    std::fs::remove_file(root.join("temp_leak.txt")).unwrap();
    std::fs::write(root.join("clean.txt"), "ok\n").unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "remove leak"]);
    let cleaned_after_leak = git(root, &["rev-parse", "HEAD"]);
    assert_blocked(
        push(root, &base, &cleaned_after_leak, &branch).await,
        "疑似凭证",
        Some(&secret_hist),
    );

    // 4. 早期提交含敏感路径（.env）、最终提交已删除：必须拦下。
    git(root, &["reset", "-q", "--hard", &base]);
    std::fs::write(root.join(".env"), "MODE=dev\n").unwrap();
    git(root, &["add", ".env"]);
    git(root, &["commit", "-q", "-m", "add env"]);
    std::fs::remove_file(root.join(".env")).unwrap();
    std::fs::write(root.join("clean.txt"), "ok\n").unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "remove env"]);
    let cleaned_after_env = git(root, &["rev-parse", "HEAD"]);
    assert_blocked(push(root, &base, &cleaned_after_env, &branch).await, "敏感路径", None);

    // 5. 提交说明含凭证与字面认证头/Cookie 键值：必须拦下且不回显原文。
    git(root, &["reset", "-q", "--hard", &base]);
    let secret_msg = ["Bearer ", &"c".repeat(24)].concat();
    std::fs::write(root.join("clean.txt"), "ok\n").unwrap();
    git(root, &["add", "clean.txt"]);
    git(root, &["commit", "-q", "-m", &format!("debug {secret_msg}")]);
    let bad_msg = git(root, &["rev-parse", "HEAD"]);
    assert_blocked(push(root, &base, &bad_msg, &branch).await, "疑似凭证", Some(&"c".repeat(24)));

    for (name, line, needle) in [
        (
            "hdr_token.txt",
            ["Authorization", ": Token ", &"h".repeat(18)].concat(),
            "h".repeat(18),
        ),
        (
            "hdr_digest.txt",
            [
                "Authorization",
                ": Digest username=\"alice\", realm=\"api\", response=\"",
                &"i".repeat(24),
                "\"",
            ]
            .concat(),
            "i".repeat(24),
        ),
        (
            "hdr_cookie.txt",
            ["Cookie", ": theme=dark; lang=en; session=", &"j".repeat(18)].concat(),
            "j".repeat(18),
        ),
        (
            "hdr_cookie_punct.txt",
            ["Cookie", ": theme=dark; sid=", "abc!def$ghi:jkl|mno"].concat(),
            "abc!def$ghi:jkl|mno".to_owned(),
        ),
        (
            "punct_pass.txt",
            ["password", " = \"P@ss!w0rd#", &"k".repeat(8), "$%\""].concat(),
            "P@ss!w0rd#".to_owned(),
        ),
        (
            "space_pass.txt",
            ["password", " = \"correct horse ", "battery staple\""].concat(),
            "correct horse".to_owned(),
        ),
        (
            "escaped_quote_pass.txt",
            ["password", " = \"pass \\\"quoted\\\" ", "12345\""].concat(),
            "quoted".to_owned(),
        ),
        (
            "punct_single.txt",
            ["api_key", " = 'a!b@c#d$e%", &"m".repeat(8), "^'"].concat(),
            "a!b@c#d$e%".to_owned(),
        ),
        (
            "adjacent_unquoted.txt",
            ["token=device_token,", "password=", "supersecret1234"].concat(),
            "supersecret1234".to_owned(),
        ),
    ] {
        git(root, &["reset", "-q", "--hard", &base]);
        std::fs::write(root.join(name), format!("{line}\n")).unwrap();
        git(root, &["add", name]);
        git(root, &["commit", "-q", "-m", "literal credential leak"]);
        let bad_head = git(root, &["rev-parse", "HEAD"]);
        assert_blocked(push(root, &base, &bad_head, &branch).await, "疑似凭证", Some(&needle));
    }

    // 6. 无法完整审查（非祖先 base、空范围 base==commit、非法 SHA）：fail-closed 拒绝推送。
    git(root, &["reset", "-q", "--hard", &base]);
    // 正常源码含授权字段类型声明、运行时令牌表达式、模板插值、普通偏好 Cookie：不得误报。
    let many_short_cookies = format!("const c = \"Cookie: {}\";", "a=1; ".repeat(500));
    let clean_source = [
        "struct Record { authorization: Option<u64>, token: String }",
        "fn build() { let token = random_token::<32>(); let mut t = grant.token.as_bytes().to_vec(); }",
        "async fn admin(cookie: &str, action: &str) {}",
        "const req = { memberToken: member.value, Authorization: `Bearer ${token}`, token: \"{device_token}\" };",
        "const pref = \"Cookie: theme=dark; lang=en\";",
        "const setc = \"Set-Cookie: pref=1; Expires=Wed, 21 Oct 2026 07:28:00 GMT; Path=/api/v1/projects/demo\";",
        many_short_cookies.as_str(),
        "password = short",
    ]
    .join("\n");
    std::fs::write(root.join("clean_code.rs"), format!("{clean_source}\n")).unwrap();
    git(root, &["add", "clean_code.rs"]);
    git(root, &["commit", "-q", "-m", "clean source change"]);
    let clean_commit = git(root, &["rev-parse", "HEAD"]);

    let unknown_base = "f".repeat(40);
    assert_blocked(push(root, &unknown_base, &clean_commit, &branch).await, "无法完整审查", None);
    assert_blocked(push(root, &clean_commit, &clean_commit, &branch).await, "无法完整审查", None);
    assert_blocked(push(root, "not-a-sha", &clean_commit, &branch).await, "交回分支无效", None);

    // 7. 开启 push.followTags 并带附注标签时：只推送目标交回分支，不外发任何 tag。
    git(root, &["config", "push.followTags", "true"]);
    let tag_note = ["annotated tag ", "extra-metadata"].concat();
    git(root, &["tag", "-a", "v-follow-test", "-m", &tag_note, &clean_commit]);
    push(root, &base, &clean_commit, &branch).await.unwrap();
    assert_eq!(
        git(origin.path(), &["rev-parse", &format!("refs/heads/{branch}")]),
        clean_commit
    );
    assert_eq!(
        git(origin.path(), &["for-each-ref", "refs/tags"]),
        "",
        "push.followTags 开启时不得顺带推送本地附注标签"
    );
}

/// 每一步在服务端写入成功后丢回执，重开桌面必须先读，再决定是否续写。
#[tokio::test]
async fn reconnect_resumes_all_five_steps_without_reposting_or_accepting_another_version() {
    use axum::{Json, Router, routing::{get, post}, extract::State, http::StatusCode};
    #[derive(Default)]
    struct Pod {
        task: Value,
        card: Value,
        writes: Vec<String>,
        offline: bool,
    }
    type Data = State<Arc<Mutex<Pod>>>;
    async fn read(State(p): Data) -> Result<Json<Value>, StatusCode> {
        let p = p.lock();
        if p.offline { return Err(StatusCode::SERVICE_UNAVAILABLE); }
        Ok(Json(json!({"project":{"project_id":"alpha","access":"owner","default_ref":"refs/heads/main"}, "tasks":[p.task]})))
    }
    async fn evidence(State(p): Data, Json(body): Json<Value>) -> StatusCode {
        let mut p = p.lock();
        let kind = body["type"].as_str().unwrap();
        p.writes.push(kind.to_string());
        if kind == "handback" {
            p.task["head_sha"] = body["head_sha"].clone();
            p.task["pow"]["checks"]["commit"] = json!(true);
        } else {
            assert_eq!(body["command_sha256"], p.task["command_sha256"]);
            assert_eq!(body["head_sha"], p.task["head_sha"]);
            p.task["output_sha256"] = body["output_sha256"].clone();
            p.task["pow"]["checks"]["test"] = json!(true);
            p.task["pow"]["ready"] = json!(true);
        }
        StatusCode::SERVICE_UNAVAILABLE
    }
    async fn receipt(State(p): Data, Json(body): Json<Value>) -> StatusCode {
        let mut p = p.lock();
        p.writes.push("return".into());
        p.card["proof"] = body;
        p.card["status"] = json!("returned");
        StatusCode::SERVICE_UNAVAILABLE
    }
    async fn merge(State(p): Data, Json(body): Json<Value>) -> StatusCode {
        let mut p = p.lock();
        for key in ["work_id", "base_sha", "head_sha", "acceptance_sha256"] { assert_eq!(body[key], p.task[key]); }
        p.writes.push("merge".into());
        p.task["merged"] = json!(true);
        p.task["pow"]["ready"] = json!(false); // 合并后主线又前进，回执丢失
        p.offline = true;
        StatusCode::SERVICE_UNAVAILABLE
    }
    let (dir, base) = repo();
    let origin = tempfile::tempdir().unwrap();
    git(origin.path(), &["init", "-q", "--bare"]);
    let root = dir.path();
    git(root, &["remote", "add", "origin", origin.path().to_str().unwrap()]);
    git(root, &["push", "-q", "origin", &format!("{base}:refs/heads/main")]);
    let state = tempfile::tempdir().unwrap();
    let board = CardBoard::open(state.path());
    std::fs::write(root.join("fixed.txt"), "verified\n").unwrap();
    let original = board.check(run(WORK, root, &base, Phase::Verifying)).await;
    let pin = original.pin().unwrap();
    let mut card = json!(&original.card);
    card["status"] = json!("accepted");
    card["card_type"] = json!("vessel-help");
    let pod = Arc::new(Mutex::new(Pod {
        task: json!({"work_id": WORK, "base_sha":base, "worker":"alice", "tier":"light", "reviewers":[],
           "command_sha256":pin.command_sha256, "acceptance":{"command_sha256":pin.command_sha256},
           "acceptance_sha256":"c".repeat(64), "pow":{"ready":false,"checks":{}}}),
        card, ..Pod::default()
    }));
    let app = Router::new()
        .route("/api/vessel/link/whoami", get(|| async { Json(json!({"ok":true,"who":"node","member":"alice","device":"desk"})) }))
        .route("/api/vessel/pod", get(read))
        .route("/api/vessel/pod/evidence", post(evidence))
        .route("/api/vessel/pod/merge", post(merge))
        .route("/api/vessel/pod/rebase", post(|State(p): Data| async move {
            let mut p = p.lock();
            p.writes.push("rebase".into());
            Json(json!({"ok":true,"base_sha":p.task["next"]}))
        }))
        .route(&format!("/v1/projects/alpha/cards/{WORK}"), get(|State(p): Data| async move { Json(p.lock().card.clone()) }))
        .route(&format!("/v1/projects/alpha/help/{WORK}/return"), post(receipt))
        .with_state(pod.clone());
    let tcp = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let endpoint = format!("http://{}", tcp.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(tcp, app).await.unwrap() });
    let (vessel, session) = mock_vessel(&endpoint, BTreeMap::from([("alpha".into(), ("demo".into(), None))])).await;
    let missing = state.path().join("offline-origin.git");
    git(root, &["remote", "set-url", "origin", missing.to_str().unwrap()]);
    for step in [Step::Push, Step::Handback, Step::Test, Step::Return, Step::Merge] {
        let board = CardBoard::open(state.path());
        let error = board.hand_back(&vessel, WORK, &pin, true).await.unwrap_err();
        let saved = board.get(WORK).unwrap();
        assert_eq!(saved.step, Some(step), "{error}");
        assert_eq!(saved.receipt, step == Step::Merge);
        assert_ne!(saved.phase, Phase::Merged);
        if step == Step::Push {
            git(root, &["remote", "set-url", "origin", origin.path().to_str().unwrap()]);
        }
        if step == Step::Return {
            // 任务号相同，回执属于上一份测试。不能收下，也不能再 POST。
            pod.lock().card["proof"]["output_sha256"] = json!("7".repeat(64));
            assert!(board.hand_back(&vessel, WORK, &pin, true).await.unwrap_err().contains("其他版本"));
            assert!(!board.get(WORK).unwrap().receipt);
            pod.lock().card["proof"]["output_sha256"] = json!(pin.output_sha256);
            let task = wire::board_tasks(&json!({"tasks":[pod.lock().task]})).pop().unwrap();
            let seen = wire::MergePin::for_task(&task).unwrap();
            for field in ["head_sha", "base_sha", "acceptance_sha256"] {
                pod.lock().task[field] = json!("f".repeat(64));
                assert!(vessel.merge_card("alpha", &session.launch_binding, &seen).await.unwrap_err().contains("已变化"));
                pod.lock().task[field] = json!(&seen)[field].clone();
            }
            session.inbox.lock().revoked_projects.insert("alpha".into());
            assert!(vessel.merge_card("alpha", &session.launch_binding, &seen).await.is_err());
            session.inbox.lock().revoked_projects.remove("alpha");
        }
    }
    pod.lock().offline = false;
    let board = CardBoard::open(state.path());
    let pending = board.get(WORK).unwrap();
    let done = board.hand_back(&vessel, WORK, &pin, true).await.unwrap();
    assert_eq!((done.phase, done.step, done.receipt), (Phase::Merged, None, true));
    assert_eq!(pod.lock().writes, ["handback", "test", "return", "merge"]);
    // 同一检查点，另一张卡先进入主线。本卡尚未合并，须重验，不能重复交回或套用旧确认。
    let next = git(root, &["commit-tree", &format!("{base}^{{tree}}"), "-p", &base, "-m", "another card"]);
    git(root, &["push", "-q", "origin", &format!("{next}:refs/heads/main")]);
    pod.lock().task["merged"] = json!(false);
    pod.lock().task["next"] = json!(next);
    let mut separate = pending.clone();
    separate.phase = Phase::Returned;
    separate.step = None;
    separate.include_merge = false;
    board.store(&separate).unwrap();
    let retry = board.verify(WORK).unwrap();
    assert_eq!((retry.step, retry.include_merge), (Some(Step::Return), false));
    let pending = board.advance(&vessel, &session, pending).await.unwrap();
    assert_eq!((pending.phase, pending.step, pending.receipt), (Phase::Verifying, None, false));
    assert_eq!(pending.base, next);
    assert_ne!(pending.pin().as_ref(), Some(&pin));
    assert_eq!(pod.lock().writes, ["handback", "test", "return", "merge", "rebase"]);
    assert_eq!(git(origin.path(), &["rev-parse", &format!("refs/heads/{}", original.card.branch)]), pin.head_sha);
    server.abort();
}

#[tokio::test]
async fn hand_back_privacy_block_returns_to_failed_for_rework_while_transient_push_retries() {
    use axum::{Json, Router, routing::get};

    let origin = tempfile::tempdir().unwrap();
    git(origin.path(), &["init", "-q", "--bare"]);

    let (dir, base) = repo();
    let root = dir.path();
    git(root, &["remote", "add", "origin", origin.path().to_str().unwrap()]);
    git(root, &["push", "-q", "origin", &format!("{base}:refs/heads/main")]);

    let tcp = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let endpoint = format!("http://{}", tcp.local_addr().unwrap());
    let app = Router::new()
        .route(
            "/api/vessel/link/whoami",
            get(|| async {
                Json(json!({"ok":true,"who":"node","member":"alice","device":"desk"}))
            }),
        )
        .route(
            "/api/vessel/pod",
            get({
                let base = base.clone();
                move || async move {
                    let command = command_hash(CardCheck::Root(pow::Suite::Python));
                    let tasks = [WORK, "wk-20261204-0100-beef"].map(|w| json!({"work_id":w, "base_sha":base,
                        "worker":"alice","command_sha256":command,"acceptance":{"command_sha256":command}}));
                    Json(json!({"project":{"project_id":"alpha","access":"handback"}, "tasks":tasks}))
                }
            }),
        );
    let server = tokio::spawn(async move { axum::serve(tcp, app).await.unwrap() });
    let (vessel, _session) = mock_vessel(
        &endpoint,
        BTreeMap::from([("alpha".into(), ("demo".into(), None))]),
    )
    .await;

    let state = tempfile::tempdir().unwrap();
    let board = CardBoard::open(state.path());
    let branch = format!("handback/alice/{WORK}");

    // 1. 先做一个能过单测但含伪凭证的提交，验收通过进入 Ready。
    let leaked = ["sk-", &"z".repeat(24)].concat();
    std::fs::write(root.join("leak.txt"), format!("{leaked}\n")).unwrap();
    let ready = board.check(run(WORK, root, &base, Phase::Verifying)).await;
    assert_eq!(ready.phase, Phase::Ready);
    assert!(ready.checked.as_ref().is_some_and(|c| c.passed));

    // 2. 点击交回：被隐私门禁拦截，回到可修复的 Failed（不留在 Returning 重试旧提交）。
    let first = ready.pin().unwrap();
    let err = board.hand_back(&vessel, WORK, &first, false).await.unwrap_err();
    assert!(err.contains("疑似凭证"), "unexpected err: {err}");
    assert!(!err.contains(&leaked));
    assert_eq!(git(origin.path(), &["for-each-ref", "refs/heads/handback"]), "");
    let blocked = board.get(WORK).unwrap();
    assert_eq!(blocked.phase, Phase::Failed);
    assert_eq!(blocked.step, None);
    assert!(blocked.checked.is_none());
    assert_eq!(blocked.tries, 0);
    assert_eq!(blocked.retry_at, 0);
    assert!(blocked.note.as_deref().is_some_and(|n| n.contains("疑似凭证")));

    // 后台 work() 不会再拿着旧提交自动重试推送。
    assert!(!board.work(&vessel).await);
    assert_eq!(board.get(WORK).unwrap().phase, Phase::Failed);
    assert_eq!(git(origin.path(), &["for-each-ref", "refs/heads/handback"]), "");

    // 3. 用户修正本地历史后，可在同一张卡上直接重新验收并重新扫描推送成功。
    git(root, &["reset", "-q", "--hard", &base]);
    std::fs::write(root.join("fixed.txt"), "clean fix\n").unwrap();
    git(root, &["add", "fixed.txt"]);
    git(root, &["commit", "-q", "-m", "clean fix"]);
    let fixed_commit = git(root, &["rev-parse", "HEAD"]);

    let verifying = board.verify(WORK).unwrap();
    assert_eq!(verifying.phase, Phase::Verifying);
    assert!(board.work(&vessel).await);
    let rechecked = board.get(WORK).unwrap();
    assert_eq!(rechecked.phase, Phase::Ready);
    assert_eq!(rechecked.checked.as_ref().map(|c| c.commit.as_str()), Some(fixed_commit.as_str()));

    // 交回时 Step::Push 通过新提交扫描并推送至远端（后续步骤不要求完整 mock）。
    let current = rechecked.pin().unwrap();
    for old in [first, ReturnPin {command_sha256:"1".repeat(64), ..current.clone()},
        ReturnPin {output_sha256:"2".repeat(64), ..current.clone()},
        ReturnPin {base_sha:"3".repeat(40), ..current.clone()}] {
        assert!(board.hand_back(&vessel, WORK, &old, true).await.unwrap_err().contains("已变化"));
        assert_eq!(board.get(WORK).unwrap().phase, Phase::Ready);
        assert_eq!(git(origin.path(), &["for-each-ref", "refs/heads/handback"]), "");
    }
    let _ = board.hand_back(&vessel, WORK, &current, false).await;
    assert_eq!(
        git(origin.path(), &["rev-parse", &format!("refs/heads/{branch}")]),
        fixed_commit
    );
    assert_ne!(board.get(WORK).unwrap().step, Some(Step::Push));

    // 4. 对比：暂时性推送故障（远端不可达）仍保留 Returning 断点进入重试流程。
    let work2 = "wk-20261204-0100-beef";
    let missing_remote = state.path().join("missing-origin.git");
    git(root, &["remote", "set-url", "origin", missing_remote.to_str().unwrap()]);
    let mut ready2 = run(work2, root, &base, Phase::Ready);
    ready2.checked = rechecked.checked.clone();
    board.store(&ready2).unwrap();
    let err2 = board.hand_back(&vessel, work2, &ready2.pin().unwrap(), false).await.unwrap_err();
    assert!(err2.contains("推不上交回分支"), "unexpected err2: {err2}");
    let retrying = board.get(work2).unwrap();
    assert_eq!(retrying.phase, Phase::Returning);
    assert_eq!(retrying.step, Some(Step::Push));
    assert_eq!(retrying.tries, 1);
    assert!(retrying.retry_at > 0);

    server.abort();
}

#[tokio::test]
async fn push_blocks_unconfirmed_remote_base_and_disables_submodule_push() {
    // 1. 始终扫描 commit 全量可达历史（无论远端是否已有 base 或切换为空 pushurl）：基线中的凭证必然被拦截。
    {
        let fetch_origin = tempfile::tempdir().unwrap();
        let empty_push_receiver = tempfile::tempdir().unwrap();
        git(fetch_origin.path(), &["init", "-q", "--bare"]);
        git(empty_push_receiver.path(), &["init", "-q", "--bare"]);

        let (dir, _) = repo();
        let root = dir.path();
        let base_secret = ["sk-", &"q".repeat(24)].concat();
        std::fs::write(root.join("legacy.txt"), format!("{base_secret}\n")).unwrap();
        git(root, &["add", "legacy.txt"]);
        git(root, &["commit", "-q", "-m", "base with legacy secret"]);
        let base_with_secret = git(root, &["rev-parse", "HEAD"]);

        git(root, &["remote", "add", "origin", fetch_origin.path().to_str().unwrap()]);
        git(
            root,
            &[
                "push",
                "-q",
                "origin",
                &format!("{base_with_secret}:refs/heads/main"),
            ],
        );

        std::fs::write(root.join("clean_child.txt"), "clean\n").unwrap();
        git(root, &["add", "clean_child.txt"]);
        git(root, &["commit", "-q", "-m", "clean child"]);
        let clean_child = git(root, &["rev-parse", "HEAD"]);
        let branch = format!("handback/alice/{WORK}");

        // 即使 origin 已有 base，全量可达扫描仍拦截基线中的凭证，origin 不得收到交回引用。
        match push(root, &base_with_secret, &clean_child, &branch).await.unwrap_err() {
            PushError::Blocked(err) => {
                assert!(err.contains("疑似凭证"), "unexpected err: {err}");
                assert!(!err.contains(&base_secret), "err must not echo secret: {err}");
            }
            PushError::Transient(err) => panic!("expected Blocked, got Transient({err})"),
        }
        assert_eq!(git(fetch_origin.path(), &["for-each-ref", "refs/heads/handback"]), "");

        // 切换实际 pushurl 到缺少 base 的空远端时同样被全量扫描拦截，接收端 0 引用。
        git(
            root,
            &[
                "remote",
                "set-url",
                "--push",
                "origin",
                empty_push_receiver.path().to_str().unwrap(),
            ],
        );
        match push(root, &base_with_secret, &clean_child, &branch).await.unwrap_err() {
            PushError::Blocked(err) => {
                assert!(err.contains("疑似凭证"), "unexpected err: {err}");
                assert!(!err.contains(&base_secret), "err must not echo secret: {err}");
            }
            PushError::Transient(err) => panic!("expected Blocked, got Transient({err})"),
        }
        assert_eq!(
            git(empty_push_receiver.path(), &["for-each-ref"]),
            "",
            "缺少基线的接收端不得收到任何对象或引用"
        );
    }

    // 2. 开启 push.recurseSubmodules=on-demand 时，交回推送显式禁用子模块推送，子模块远端引用保持原样。
    {
        let sub_origin = tempfile::tempdir().unwrap();
        git(sub_origin.path(), &["init", "-q", "--bare", "-b", "main"]);

        let sub_src = tempfile::tempdir().unwrap();
        git(sub_src.path(), &["init", "-q", "-b", "main"]);
        git(sub_src.path(), &["config", "user.name", "tester"]);
        git(sub_src.path(), &["config", "user.email", "tester@example.invalid"]);
        std::fs::write(sub_src.path().join("lib.txt"), "v1\n").unwrap();
        git(sub_src.path(), &["add", "lib.txt"]);
        git(sub_src.path(), &["commit", "-q", "-m", "sub v1"]);
        let sub_v1 = git(sub_src.path(), &["rev-parse", "HEAD"]);
        git(
            sub_src.path(),
            &["remote", "add", "origin", sub_origin.path().to_str().unwrap()],
        );
        git(sub_src.path(), &["push", "-q", "origin", "HEAD:refs/heads/main"]);

        let origin = tempfile::tempdir().unwrap();
        git(origin.path(), &["init", "-q", "--bare"]);

        let (dir, _) = repo();
        let root = dir.path();
        git(
            root,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                "-q",
                sub_origin.path().to_str().unwrap(),
                "sub",
            ],
        );
        git(root, &["commit", "-q", "-m", "add submodule"]);
        let base = git(root, &["rev-parse", "HEAD"]);
        git(root, &["remote", "add", "origin", origin.path().to_str().unwrap()]);
        git(root, &["push", "-q", "origin", &format!("{base}:refs/heads/main")]);

        // 在子模块内产生未推送的本地提交，并开启 push.recurseSubmodules=on-demand。
        let sub_dir = root.join("sub");
        git(&sub_dir, &["config", "user.name", "tester"]);
        git(&sub_dir, &["config", "user.email", "tester@example.invalid"]);
        std::fs::write(sub_dir.join("lib.txt"), "v2 unpushed\n").unwrap();
        git(&sub_dir, &["add", "lib.txt"]);
        git(&sub_dir, &["commit", "-q", "-m", "sub v2"]);
        let sub_v2 = git(&sub_dir, &["rev-parse", "HEAD"]);
        assert_ne!(sub_v1, sub_v2);

        git(root, &["add", "sub"]);
        git(root, &["commit", "-q", "-m", "bump submodule"]);
        let head = git(root, &["rev-parse", "HEAD"]);
        git(root, &["config", "push.recurseSubmodules", "on-demand"]);

        let branch = format!("handback/alice/{WORK}");
        push(root, &base, &head, &branch).await.unwrap();
        assert_eq!(
            git(origin.path(), &["rev-parse", &format!("refs/heads/{branch}")]),
            head
        );
        assert_eq!(
            git(sub_origin.path(), &["rev-parse", "refs/heads/main"]),
            sub_v1,
            "push.recurseSubmodules=on-demand 开启时子模块远端引用不得被推送修改"
        );
    }
}
