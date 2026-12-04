use super::tools::{proposal, replies_text};
use super::*;
use serde_json::json;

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
        progress: Vec::new(),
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
        receipt: false,
        quota: None,
        kind: Kind::Work,
        review: None,
        awaiting: None,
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
    let mut card = run(WORK, dir.path(), &base, Phase::Working);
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
async fn a_card_that_caught_up_hands_back_again_once_it_passes() {
    let (dir, base) = repo();
    let root = dir.path();
    let state = tempfile::tempdir().unwrap();
    let board = CardBoard::open(state.path());
    std::fs::write(root.join("notes.txt"), "card\n").unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "card"]);

    // 新主线合进来、重验过了：接着交回，从推送开始。
    let mut caught = run(WORK, root, &base, Phase::Verifying);
    caught.resume = true;
    let passed = board.check(caught).await;
    assert_eq!((passed.phase, passed.step, passed.resume), (Phase::Returning, Some(Step::Push), false));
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
    let limit = row(root, "done", now() + 60, Some("You've hit your usage limit. Try again in 30 minutes."));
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
    });
    let lost = board.resume(&desk, lost).await;
    assert_eq!((lost.phase, lost.quota.is_none()), (Phase::Waiting, true));
    assert!(lost.note.as_deref().unwrap().contains("去 Orca 里跟它说"), "{:?}", lost.note);
    assert_eq!(judge(&lost).1, Some(Advice::OpenOrca));
}

/// 一张审查卡：审 alice 交回的 `head`，审查人是 bob。
fn reviewing(board: &CardBoard, head: &str) -> Run {
    let mut card = board.get(WORK).unwrap();
    card.kind = Kind::Review;
    card.review = Some(Review {
        reviewer: "bob".into(),
        head_sha: head.into(),
        base_sha: head.into(),
        verdict: None,
        text: String::new(),
        at: 100,
        sent: false,
        refused: false,
    });
    board.store(&card).unwrap();
    card
}

#[tokio::test]
async fn a_review_card_drafts_a_report_and_waits_for_your_call() {
    let (_repo, _state, tree, board) = armed(&local(9));
    let key = token(&tree);
    let base = board.get(WORK).unwrap().base;
    reviewing(&board, &base);
    // 审查卡上报的进展只留在本机。
    board.tool(WORK, &key, &tree, "card_progress", json!({ "text": "在看导出那段" })).await.unwrap();
    assert_eq!(board.get(WORK).unwrap().progress[0].team, Share::Local);
    // 看卡：说清楚审谁的哪个提交、只读、最后一行写结论。
    let (brief, _) = board.tool(WORK, &key, &tree, "card_get", json!({})).await.unwrap();
    let text = brief["text"].as_str().unwrap();
    assert!(text.contains("alice 交回的卡") && text.contains("只读") && text.contains("结论：通过"), "{text}");
    assert_eq!(brief["kind"], "review");

    // 交报告：不跑验收，等你定；最后一行是建议。
    let (reply, changed) = board
        .tool(WORK, &key, &tree, "submit_evidence", json!({ "summary": "看了 diff，导出按钮挪好了。\n结论：通过" }))
        .await
        .unwrap();
    assert!(changed && reply["text"].as_str().unwrap().contains("机主看过"));
    let card = board.get(WORK).unwrap();
    assert_eq!(card.phase, Phase::Ready);
    let review = card.review.clone().unwrap();
    assert_eq!((review.verdict, review.text.as_str()), (Some(Verdict::Pass), "看了 diff，导出按钮挪好了。\n结论：通过"));
    assert_eq!(card.summary.as_ref().unwrap().team, Share::Local);
    let (attention, advice, _, note) = judge(&card);
    assert_eq!((attention, advice, note.as_deref()), (Attention::You, Some(Advice::Pass), Some("它审完了，建议通过")));
    // 改了主意再交一份：读不清的算要改。
    board.tool(WORK, &key, &tree, "submit_evidence", json!({ "summary": "再看了一遍，大体可以" })).await.unwrap();
    let card = board.get(WORK).unwrap();
    assert_eq!(judge(&card).1, Some(Advice::Rework));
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
    // 工作树名带上审的提交，提示里有改动的范围。
    let prompt = review::review_prompt(&idle);
    assert!(prompt.contains(&format!("git diff {base}..{base}")) && prompt.contains("不要提交"), "{prompt}");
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
    // 五分钟内不重核。
    assert!(!board.tidy_scan(&desk).await);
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
    let held = board.tidy(&desk).await.unwrap();
    assert_eq!((held.removed, held.kept.len()), (0, 1));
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
    let done = board.tidy(&desk).await.unwrap();
    assert_eq!((done.removed, done.kept.len()), (1, 0));
    assert!(!tree.exists());
    assert_eq!(board.get(WORK).unwrap().worktree, None);
    assert!(board.tidy_view().ready.is_empty());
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
    });
    board.retire(&[broken_review.clone()], true);
    let mut restarted = broken_review.clone();
    restarted.phase = Phase::Working;
    board.store(&restarted).unwrap();
    board.tidy_soon();
    board.tidy_scan(&desk).await;
    assert!(board.tidy_view().ready.is_empty() && board.tidy_view().kept.is_empty());
    let res = board.tidy(&desk).await.unwrap();
    assert_eq!(res.removed, 0);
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
    let kept = board.tidy(&desk).await.unwrap();
    assert_eq!((kept.removed, kept.kept.len()), (0, 1));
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
                    Json(json!({"ok":true}))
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
