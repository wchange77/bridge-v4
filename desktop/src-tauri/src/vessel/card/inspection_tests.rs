use super::super::{Checked, Phase};
use super::*;
use std::fs;

const WORK: &str = "wk-20261213-0800-abcd";

fn git(root: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .current_dir(root)
        .args(["-c", "user.name=fixture", "-c", "user.email=fixture@example.invalid", "-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

fn commit(root: &Path) -> String {
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "test"]);
    git(root, &["rev-parse", "HEAD"])
}

struct Fixture {
    _dir: tempfile::TempDir,
    board: CardBoard,
    run: Run,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("project");
        fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "work"]);
        fs::write(repo.join("a 一.txt"), "first\nold\nlast\n").unwrap();
        let base = commit(&repo);
        fs::write(repo.join("a 一.txt"), "first\nnew\nlast\n").unwrap();
        let head = commit(&repo);
        let mut run: Run = serde_json::from_value(json!({
            "scope":"scope-a","run_id":"unique-run","repo":repo,"worktree":repo,"base":base,
            "agent":"codex","phase":"ready","updated_at":1,
            "card":{"project_id":"alpha","work_id":WORK,"repo":"project","task":true,
                "branch":"handback/alice/wk-20261213-0800-abcd","goal":"test","prompt":"test",
                "to_member":"alice","criteria":["npm","test"]},
        }))
        .unwrap();
        run.execution.round = 2;
        run.execution.device = "desktop-a".into();
        run.execution.round_base = Some(run.base.clone());
        run.checked = Some(Checked {
            commit: head,
            exit_code: Some(0),
            passed: true,
            files: vec![wire::ProofDiff { path: "a 一.txt".into(), insertions: 1, deletions: 1 }],
            output_sha256: "e".repeat(64),
            tail: "raw-log-not-for-view".into(),
            test_config: vec![],
            at: 31,
        });
        let board = CardBoard::open(dir.path());
        let instance = Self { _dir: dir, board, run };
        instance.store();
        instance
    }

    fn store(&self) {
        self.board.runs.lock().insert(self.run.run_id.clone(), self.run.clone());
    }
    async fn read(&self, query: Value) -> Result<Value, String> {
        self.board.card_inspect("scope-a", "alpha", WORK, "unique-run", query).await
    }
    async fn file(&self, range: &str, list: &Value, index: usize) -> Result<Value, String> {
        self.read(json!({"range":range, "file":{"version":list["version"],"index":index}})).await
    }
}

#[test]
fn hunk_positions() {
    let rows = parse_hunks("@@ -4,2 +4,2 @@ title\n-a\n+b\n context\n@@ -30 +30,2 @@\n c\n+d\n").unwrap();
    assert_eq!((rows[0].before, rows[0].after), (Some(4), None));
    assert_eq!((rows[4].before, rows[4].after), (None, Some(31)));
    assert!(parse_hunks("@@ -3 +3 @@\n-a\n").is_none());
    for line in ["+内部 /tmp/sample", &["-D:", "fixture", "machine"].join("\\"), "+/root/a", "+file:///example"] {
        assert!(!safe_text(line), "{line}");
    }
    assert!(!safe_path("../outside"));
    assert!(!safe_path("log/build.log"));
}

#[tokio::test]
async fn added_and_deleted_files_show_only_the_numbered_source_lines() {
    let mut f = Fixture::new();
    let repo = &f.run.repo;
    fs::create_dir(repo.join("src")).unwrap();
    fs::write(repo.join("src").join("hello.txt"), "hello\n").unwrap();
    git(repo, &["add", "src/hello.txt"]);
    let staged = f.read(json!({"range":"workspace"})).await.unwrap();
    let addition = f.file("workspace", &staged, 0).await.unwrap();
    let expected = json!([{"before":null,"after":1,"text":"hello"}]);
    assert_eq!(addition["detail"]["lines"], expected);
    // Only the temporary index changes. The old working file stays on disk.
    git(repo, &["update-index", "--force-remove", "--", "a 一.txt"]);
    git(repo, &["commit", "-qm", "replace file"]);
    f.run.checked.as_mut().unwrap().commit = git(repo, &["rev-parse", "HEAD"]);
    f.store();
    for range in ["round", "handback"] {
        let list = f.read(json!({"range":range})).await.unwrap();
        let deleted = f.file(range, &list, 0).await.unwrap();
        assert_eq!(deleted["detail"]["lines"][0], json!({"before":1,"after":null,"text":"first"}));
        assert_eq!(f.file(range, &list, 1).await.unwrap()["detail"]["lines"], expected);
    }
}

#[test]
fn public_code_and_machine_paths_are_distinct() {
    for scheme in ["http", "https"] {
        let url = ["", "", "example.invalid", "health"].join("/");
        assert!(safe_text(&format!("fetch('{scheme}:{url}')")));
    }
    for code in [
        r#"fetch('/api/health')"#,
        r#"const pattern = /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/"#,
        r#"line.starts_with("\\ ")"#,
        r#"let newline = "\\n""#,
    ] {
        assert!(safe_text(code), "{code}");
    }
    let drive = ["C:", "work", "a"].join("/");
    let share = ["", "", "host", "share", "file"];
    for path in [
        format!("p=\"{drive}\""),
        share.join("\\"),
        share.join("\\\\"),
        "log=/var/log/example".to_owned(),
        "path=/dev/null".to_owned(),
        "root=/mnt/storage".to_owned(),
        "input=file:///example".to_owned(),
    ] {
        assert!(!safe_text(&path), "{path}");
    }
}

#[tokio::test]
async fn ranges_check_old_and_new_heads_and_baseline_without_retargeting() {
    let mut f = Fixture::new();
    let round = f.read(json!({"range":"round"})).await.unwrap();
    assert_eq!(round["base"], f.run.base);
    assert_eq!(round["files"][0]["path"], "a 一.txt");
    assert!(round["detail"].is_null());
    assert!(!round.to_string().contains("raw-log-not-for-view"));
    assert!(!round.to_string().contains(f.run.repo.to_str().unwrap()));
    let detail = f.file("round", &round, 0).await.unwrap();
    assert_eq!(detail["detail"]["lines"][2], json!({"before":null,"after":2,"text":"new"}));
    assert_eq!(detail["check"]["command"], json!(["npm", "test"]));
    assert_eq!(detail["check"]["selected"], true);
    assert_eq!(detail["check"]["receipt"], false);
    fs::write(f.run.repo.join("a 一.txt"), "first\ninserted\nnew\nlast\n").unwrap();
    let end = commit(&f.run.repo);
    assert!(f.file("round", &round, 0).await.is_err());
    let latest = f.read(json!({"range":"round"})).await.unwrap();
    assert_eq!(latest["head"], end);
    assert_eq!(latest["check"]["selected"], false);
    let handback = f.read(json!({"range":"handback"})).await.unwrap();
    assert_eq!(handback["head"], round["head"]);
    assert_eq!(handback["check"]["selected"], true);
    assert_eq!(handback["check"]["current"], false);
    f.run.execution.round_base = Some(round["head"].as_str().unwrap().into());
    f.store();
    assert!(f.file("round", &latest, 0).await.is_err());
    f.run.execution.round_base = None;
    f.store();
    assert!(f.read(json!({"range":"round"})).await.is_err());
    assert!(f.read(json!({"range":"handback"})).await.is_ok());
}

#[tokio::test]
async fn workspace_is_separate_untracked_not_read_and_unsafe_names_omitted() {
    let f = Fixture::new();
    fs::write(f.run.repo.join("untracked"), "must-not-open").unwrap();
    fs::write(f.run.repo.join("private-fixture.txt"), "ignored").unwrap();
    fs::write(f.run.repo.join("a 一.txt"), "edited\n").unwrap();
    let page = f.read(json!({"range":"workspace"})).await.unwrap();
    assert!(page["head"].is_null());
    assert_eq!(page["partial"], true);
    assert_eq!(page["check"]["selected"], false);
    assert_eq!(page["files"].as_array().unwrap().len(), 2);
    assert!(!page.to_string().contains("private-fixture"));
    let changed = f.file("workspace", &page, 0).await.unwrap();
    assert!(changed["detail"]["lines"].as_array().unwrap().len() > 1);
    let new = f.file("workspace", &page, 1).await.unwrap();
    assert!(new["detail"]["reason"].is_string());
    assert!(!new.to_string().contains("must-not-open"));
    assert!(f.file("workspace", &page, 9).await.is_err());
    assert!(f.read(json!({"range":"workspace","path":"other"})).await.is_err());
}

#[tokio::test]
async fn binary_large_or_sensitive_content_never_reaches_lines() {
    let f = Fixture::new();
    fs::write(f.run.repo.join("b.dat"), [0u8, 1, 2, 3]).unwrap();
    fs::write(f.run.repo.join("c.dat"), vec![b'x'; 1024 * 1024 + 1]).unwrap();
    let home = ["", "home", "fixture"].join("/");
    fs::write(f.run.repo.join("d.txt"), format!("private fixture at {home}/folder")).unwrap();
    commit(&f.run.repo);
    let list = f.read(json!({"range":"round"})).await.unwrap();
    assert_eq!(list["files"].as_array().unwrap().len(), 4);
    for index in 1..4 {
        let detail = f.file("round", &list, index).await.unwrap();
        assert!(detail["detail"]["reason"].is_string());
        assert!(detail["detail"]["lines"].is_null());
        assert!(!detail.to_string().contains(&home));
    }
}

#[tokio::test]
async fn action_guard_and_receipt_are_not_borrowed_from_other_cards() {
    let mut f = Fixture::new();
    for (scope, project, work, id) in [
        ("other", "alpha", WORK, "unique-run"),
        ("scope-a", "beta", WORK, "unique-run"),
        ("scope-a", "alpha", "other", "unique-run"),
        ("scope-a", "alpha", WORK, "other"),
    ] {
        assert!(f.board.card_inspect(scope, project, work, id, json!({"range":"round"})).await.is_err());
    }
    f.run.approval = f.run.pin();
    f.run.receipt = true;
    f.run.phase = Phase::Returned;
    f.store();
    let page = f.read(json!({"range":"handback"})).await.unwrap();
    assert_eq!(page["check"]["receipt"], true);
    f.run.checked.as_mut().unwrap().output_sha256 = "3".repeat(64);
    f.store();
    assert!(f.file("handback", &page, 0).await.is_err());
    assert_eq!(f.read(json!({"range":"handback"})).await.unwrap()["check"]["receipt"], false);
    f.run.card.criteria = vec!["untrusted".into()];
    f.store();
    assert!(f.read(json!({"range":"handback"})).await.unwrap()["check"].is_null());
    let other = Fixture::new();
    f.run.worktree = Some(other.run.repo.clone());
    f.store();
    assert!(f.read(json!({"range":"workspace"})).await.is_err());
    assert!(f.read(json!({"range":"round"})).await.is_err());
}
