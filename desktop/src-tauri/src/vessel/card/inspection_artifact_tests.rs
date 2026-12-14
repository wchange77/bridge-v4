use super::*;
use std::fs;
use std::path::PathBuf;

const WORK: &str = "wk-20261213-0800-abcd";
const REPORT: &str = r#"{"schema":1,"tests":6,"failed":0,"skipped":1,"exit_code":0}"#;
const PACKAGE: &[u8] = b"!<arch>\nfixture-package";

fn git(path: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .current_dir(path)
        .args(["-c", "user.name=fixture", "-c", "user.email=fixture@example.invalid", "-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

fn commit(root: &Path) -> String {
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "test"]);
    git(root, &["rev-parse", "HEAD"])
}

fn artifact(kind: &str, name: &str, bytes: &[u8]) -> Value {
    json!({"name":name,"kind":kind,"device":"fixture-device","sha256":hash(bytes),"visibility":"details"})
}

struct Fixture {
    _tmp: tempfile::TempDir,
    board: CardBoard,
    root: PathBuf,
    folder: PathBuf,
    base: String,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        let folder = root.join(".bridge/artifacts").join(WORK);
        fs::create_dir_all(&folder).unwrap();
        git(&root, &["init", "-q", "-b", "work"]);
        fs::write(folder.join("old.png"), b"prior screenshot").unwrap();
        let base = commit(&root);
        let board = CardBoard::open(dir.path());
        Self { _tmp: dir, board, root, folder, base }
    }

    fn manifest(&self, items: Vec<Value>) {
        fs::write(
            self.folder.join("manifest.json"),
            json!({"schema":1,"project":"alpha","work_id":WORK,
            "artifacts":items})
            .to_string(),
        )
        .unwrap();
        self.record();
    }

    fn record(&self) {
        let head = commit(&self.root);
        let run: Run = serde_json::from_value(json!({
            "scope":"scope-a","run_id":"run-1","repo":self.root,"worktree":self.root,"base":self.base,
            "agent":"codex","phase":"ready","updated_at":1,"receipt":true,
            "execution":{"device":"fixture-device","round":1,"round_base":self.base},
            "card":{"project_id":"alpha","work_id":WORK,"repo":"project","task":true,
                "branch":"handback/alice/wk-20261213-0800-abcd","goal":"test","prompt":"test",
                "to_member":"alice","criteria":["npm","test"]},
            "checked":{"commit":head,"passed":true,"exit_code":0,"at":12,"tail":"not visible raw report",
                "files":[{"path":"app.ts","insertions":1,"deletions":0}],"output_sha256":"f".repeat(64),
                "test_config":[]}
        }))
        .unwrap();
        self.board.runs.lock().insert(run.run_id.clone(), run);
    }

    async fn read(&self, args: Value) -> Result<Value, String> {
        self.board.card_artifacts("scope-a", "alpha", WORK, "run-1", args).await
    }

    async fn open(&self, page: &Value, index: usize) -> Result<Value, String> {
        self.read(json!({"file":{"index":index,"version":page["version"]}})).await
    }
}

#[tokio::test]
async fn package_report_missing_old_screenshot_and_bad_checksum_are_distinct() {
    let f = Fixture::new();
    fs::write(f.folder.join("Bridge.deb"), PACKAGE).unwrap();
    fs::write(f.folder.join("passed.json"), REPORT).unwrap();
    fs::write(f.folder.join("changed.json"), REPORT).unwrap();
    let zero = REPORT.replace("\"tests\":6", "\"tests\":1");
    fs::write(f.folder.join("empty.json"), &zero).unwrap();
    f.manifest(vec![
        artifact("installer", "Bridge.deb", PACKAGE),
        artifact("report", "passed.json", REPORT.as_bytes()),
        artifact("report", "missing.json", REPORT.as_bytes()),
        artifact("screenshot", "old.png", b"prior screenshot"),
        artifact("report", "changed.json", b"not this report"),
        artifact("report", "empty.json", zero.as_bytes()),
    ]);
    let page = f.read(json!({})).await.unwrap();
    assert_eq!(page["source"], "manifest");
    assert_eq!(page["items"][2]["status"], "missing");
    assert!(page["detail"].is_null());
    assert_eq!(page["check"]["receipt"], false);
    assert!(!page.to_string().contains("not visible"));
    assert!(!page.to_string().contains(f.root.to_str().unwrap()));
    let package = f.open(&page, 0).await.unwrap();
    assert_eq!(package["detail"]["status"], "matched");
    assert!(!package.to_string().contains("fixture-package"));
    assert_eq!(f.open(&page, 1).await.unwrap()["detail"]["report"]["tests"], 6);
    assert!(f.open(&page, 2).await.is_err());
    let old = f.open(&page, 3).await.unwrap();
    assert_eq!(old["detail"]["status"], "older");
    assert_eq!(old["detail"]["recorded"], f.base);
    assert!(old["detail"]["png_hex"].is_null());
    assert_eq!(f.open(&page, 4).await.unwrap()["detail"]["status"], "mismatch");
    assert_eq!(f.open(&page, 5).await.unwrap()["detail"]["status"], "failed");
    fs::write(f.root.join("later"), "another revision").unwrap();
    commit(&f.root);
    assert!(f.open(&page, 0).await.is_err());
    let newer = f.read(json!({})).await.unwrap();
    assert_eq!(f.open(&newer, 0).await.unwrap()["detail"]["status"], "older");
}

#[tokio::test]
async fn existence_only_and_malformed_reports_cannot_open_paths_or_leak_private_details() {
    let f = Fixture::new();
    fs::write(f.folder.join("package.json"), REPORT).unwrap();
    let mut restricted = artifact("report", "package.json", REPORT.as_bytes());
    restricted["visibility"] = json!("presence");
    let report = r#"{"schema":1,"log":"do not expose"}"#;
    fs::write(f.folder.join("bad.json"), report).unwrap();
    f.manifest(vec![restricted, artifact("report", "bad.json", report.as_bytes())]);
    let page = f.read(json!({})).await.unwrap();
    assert_eq!(page["items"][0], json!({"visibility":"presence","kind":"report","status":"present"}));
    assert!(f.open(&page, 0).await.is_err());
    let path = format!(".bridge/artifacts/{WORK}/package.json");
    {
        let mut runs = f.board.runs.lock();
        let c = runs.get_mut("run-1").unwrap().checked.as_mut().unwrap();
        c.test_config.push(path.clone());
        c.files.push(super::super::super::ProofDiff {path, insertions:1, deletions:0});
    }
    let cards = f.board.views();
    assert!(!serde_json::to_string(&cards).unwrap().contains("package.json"));
    assert_eq!(cards[0].reason.as_deref(), Some("验收通过，改了 1 个文件"));
    assert!(cards[0].pin.is_some());
    let diff = f.board.card_inspect("scope-a","alpha",WORK,"run-1",json!({"range":"handback"})).await.unwrap();
    assert!(!diff.to_string().contains("package.json"));
    let bad = f.open(&page, 1).await.unwrap();
    assert_eq!(bad["detail"]["status"], "unavailable");
    assert!(!bad.to_string().contains("do not expose"));
    assert!(f.read(json!({"file":{"path":"../other","index":1,"version":page["version"]}})).await.is_err());
    assert!(f.board.card_artifacts("scope-a", "beta", WORK, "run-1", json!({})).await.is_err());
    f.board.runs.lock().get_mut("run-1").unwrap().scope = "other".into();
    assert!(f.open(&page, 1).await.is_err());
}

#[tokio::test]
async fn reads_release_metadata_without_using_directory_or_claiming_installation() {
    let f = Fixture::new();
    fs::write(f.folder.join("Bridge_0.4.3_linux.deb"), PACKAGE).unwrap();
    let sums = format!("{}  Bridge_0.4.3_linux.deb\n", hash(PACKAGE));
    fs::write(f.folder.join("SHA256SUMS"), &sums).unwrap();
    let release = json!({"schema":1,"passed":true,"host":"x86_64-unknown-linux-gnu","build_commit":f.base,
    "directory":"/do/not/expose","manifest_sha256":hash(sums.as_bytes()),"artifacts":[{
        "name":"Bridge_0.4.3_linux.deb","sha256":hash(PACKAGE),"bytes":PACKAGE.len()
    }]});
    fs::write(f.folder.join("release-evidence.json"), release.to_string()).unwrap();
    f.record();
    let page = f.read(json!({})).await.unwrap();
    assert_eq!(page["source"], "release");
    assert!(!page.to_string().contains("/do/not/expose"));
    assert_eq!(page["items"][0]["status"], "older");
    assert_eq!(f.open(&page, 0).await.unwrap()["detail"]["status"], "older");
    fs::write(f.folder.join("SHA256SUMS"), "different").unwrap();
    f.record();
    assert_eq!(f.read(json!({})).await.unwrap()["source"], "invalid");
}

#[test]
fn rejects_untrusted_names_urls_devices_and_images() {
    for name in [
        "../a.deb",
        "nested/path.deb",
        "/etc/example.deb",
        "file:///artifacts/f.deb",
        &["C:", "docs", "artifact.deb"].join("\\"),
        "unknown.txt",
        "private.deb",
        "install.sh",
        "a.deb\n",
    ] {
        let parsed: Item = serde_json::from_value(artifact("installer", name, PACKAGE)).unwrap();
        assert!(!valid_item(&parsed));
    }
    let mut body = artifact("installer", "package.deb", PACKAGE);
    body["device"] = json!("/machine/other");
    assert!(!valid_item(&serde_json::from_value(body).unwrap()));
    assert!(png_preview(b"not png").is_none());
}

#[cfg(unix)]
#[tokio::test]
async fn never_follows_a_file_link() {
    let f = Fixture::new();
    std::os::unix::fs::symlink("old.png", f.folder.join("alias.png")).unwrap();
    f.manifest(vec![artifact("screenshot", "alias.png", b"prior screenshot")]);
    let page = f.read(json!({})).await.unwrap();
    assert!(f.open(&page, 0).await.is_err());
}

#[tokio::test]
async fn preview_is_current_and_drops_ancillary_metadata() {
    let f = Fixture::new();
    let original = "89504e470d0a1a0a0000000d4948445200000001000000010804000000b51c0c020000000b4944415478da6364f80f00010501012718e3660000000049454e44ae426082";
    let mut bytes = hex::decode(original).unwrap();
    let before_end = bytes.len() - 12;
    bytes.splice(before_end..before_end, *b"\x00\x00\x00\x06tEXtsample\0\0\0\0");
    fs::write(f.folder.join("checked.png"), &bytes).unwrap();
    f.manifest(vec![artifact("screenshot", "checked.png", &bytes)]);
    let page = f.read(json!({})).await.unwrap();
    assert!(!page.to_string().contains("png_hex"));
    let checked = f.open(&page, 0).await.unwrap();
    assert_eq!(checked["detail"]["status"], "matched");
    assert_eq!(checked["detail"]["png_hex"], original);
    bytes[16] = 0x7f;
    assert!(png_preview(&bytes).is_none());
}
