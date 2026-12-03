pub(super) mod transport;

use reqwest::{Client, Method, StatusCode, header};
use ring::digest::{SHA256, digest};
use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
};

pub(super) const PROJECT: &str = "wirepod";
pub(super) const MEMBER: &str = "alice";
pub(super) const DEVICE: &str = "fixture-desk";
pub(super) const INTEL_OWNER: &str = "bm_MMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMMM";
const PASS: &str = "SyntheticDesktopFixtureOnly_42";

pub(super) struct Process {
    pub(super) url: String,
    http: Client,
    _process: Child,
}

pub(super) fn command(program: impl AsRef<std::ffi::OsStr>, root: &Path) -> Command {
    let mut cmd = Command::new(program);
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "C.UTF-8")
        .env("TMPDIR", root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .current_dir(root)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    cmd
}

pub(super) fn binary(variable: &str) -> PathBuf {
    let path = PathBuf::from(env::var_os(variable).unwrap_or_else(|| panic!("supply {variable}")));
    assert!(
        path.is_absolute() && path.is_file(),
        "{variable} requires a compiled binary"
    );
    path
}

pub(super) async fn run(cmd: &mut Command) {
    assert!(
        tokio::time::timeout(Duration::from_secs(30), cmd.status())
            .await
            .expect("fixture command timed out")
            .expect("fixture command start")
            .success()
    );
}

async fn serve(cmd: &mut Command, prefix: &str) -> Process {
    let mut child = cmd
        .stderr(Stdio::piped())
        .spawn()
        .expect("start compiled server");
    let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
    let address = tokio::time::timeout(Duration::from_secs(12), async {
        while let Some(line) = lines.next_line().await.unwrap() {
            if let Some(address) = line
                .strip_prefix(prefix)
                .and_then(|text| text.split_whitespace().next())
            {
                return address
                    .parse::<std::net::SocketAddr>()
                    .expect("actual bound address");
            }
        }
        panic!("fixture exited before listening");
    })
    .await
    .expect("fixture server did not start");
    assert!(address.ip().is_loopback() && address.port() != 0);
    tokio::spawn(async move { while matches!(lines.next_line().await, Ok(Some(_))) {} });
    Process {
        url: format!("http://{address}"),
        http: bridge_v4_desktop::brain::local_client(Duration::from_secs(30)).unwrap(),
        _process: child,
    }
}

impl Process {
    fn request(&self, method: Method, path: &str) -> reqwest::RequestBuilder {
        self.http
            .request(method, format!("{}{path}", self.url))
            .header("X-Bridge", "1")
    }

    pub(super) async fn call(
        &self,
        method: Method,
        path: &str,
        token: &str,
        body: Option<Value>,
        status: u16,
    ) -> Value {
        let mut request = self.request(method, path).bearer_auth(token);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let reply = request.send().await.expect("fixture HTTP request");
        assert_eq!(reply.status().as_u16(), status, "fixture endpoint {path}");
        if reply.status().is_success() {
            reply.json().await.expect("fixture JSON")
        } else {
            Value::Null
        }
    }
}

pub(super) struct Accounts {
    pub(super) alice: String,
    pub(super) device: String,
    pub(super) owner: String,
    pub(super) tester: String,
    pub(super) review_a: String,
    pub(super) review_b: String,
}

pub(super) async fn kernel(binary: &Path, root: &Path) -> (Process, PathBuf, PathBuf, Accounts) {
    let state = root.join("kernel-state");
    let repo = root.join("repo");
    let bare = root.join("git/wirepod.git");
    fs::create_dir(&state).unwrap();
    fs::create_dir(root.join("git")).unwrap();
    fs::create_dir(root.join("shared")).unwrap();
    run(command("git", root)
        .args(["init", "-q", "--initial-branch=main"])
        .arg(&repo))
    .await;
    run(command("git", &repo).args(["config", "--local", "user.name", "Desktop Fixture"])).await;
    run(command("git", &repo).args(["config", "--local", "user.email", "fixture@example.org"]))
        .await;
    fs::write(repo.join("check.txt"), "baseline\n").unwrap();
    run(command("git", &repo).args(["add", "check.txt"])).await;
    run(command("git", &repo).args(["commit", "-qm", "baseline"])).await;
    run(command("git", root)
        .args(["clone", "-q", "--bare"])
        .arg(&repo)
        .arg(&bare))
    .await;

    let settings = json!({
        "profile":"vessel", "bind":"127.0.0.1",
        "members_git_root":root.join("git"), "vessel_shared_root":root.join("shared"),
        "members_enabled":true, "room_roster":[],
    });
    fs::write(root.join("config.json"), settings.to_string()).unwrap();
    let mut owner = command(binary, root)
        .args(["members", "--state"])
        .arg(&state)
        .args(["add-owner", "owner", "Fixture Owner"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = owner.stdin.take().unwrap();
    input
        .write_all(format!("{PASS}\n").as_bytes())
        .await
        .unwrap();
    drop(input);
    assert!(
        tokio::time::timeout(Duration::from_secs(20), owner.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );

    let proc = serve(
        command(binary, root)
            .args(["--app"])
            .arg(root)
            .args(["--profile", "vessel", "--state"])
            .arg(&state)
            .args(["--port", "0"]),
        "舰艇内核运行在 http://",
    )
    .await;
    let login = proc
        .request(Method::POST, "/api/login")
        .json(&json!({"member":"owner","password":PASS}))
        .send()
        .await
        .unwrap();
    assert_eq!(login.status(), StatusCode::OK);
    let cookie = login.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    for id in [MEMBER, "tester", "review-a", "review-b"] {
        admin(
            &proc,
            &cookie,
            "add",
            json!({"id":id,"name":id,"password":PASS,"role":"member"}),
        )
        .await;
    }
    admin(&proc, &cookie, "project", json!({"name":PROJECT})).await;
    for (id, level) in [
        (MEMBER, "handback"),
        ("tester", "ro"),
        ("review-a", "ro"),
        ("review-b", "ro"),
    ] {
        admin(
            &proc,
            &cookie,
            "grant",
            json!({"member":id,"project":PROJECT,"level":level}),
        )
        .await;
    }
    let mut link = String::new();
    for _ in 0..8 {
        link = admin(
            &proc,
            &cookie,
            "link-token",
            json!({"member":MEMBER,"device":DEVICE}),
        )
        .await["token"]
            .as_str()
            .unwrap()
            .to_owned();
        if link
            .as_bytes()
            .get(4)
            .is_some_and(u8::is_ascii_alphanumeric)
        {
            break;
        }
    }
    assert!(
        link.as_bytes()
            .get(4)
            .is_some_and(u8::is_ascii_alphanumeric)
    );
    let accounts = Accounts {
        alice: member_token(&proc, &cookie, MEMBER).await,
        device: link,
        owner: member_token(&proc, &cookie, "owner").await,
        tester: member_token(&proc, &cookie, "tester").await,
        review_a: member_token(&proc, &cookie, "review-a").await,
        review_b: member_token(&proc, &cookie, "review-b").await,
    };
    (proc, repo, bare, accounts)
}

async fn admin(proc: &Process, cookie: &str, action: &str, data: Value) -> Value {
    let reply = proc
        .request(Method::POST, &format!("/api/members/{action}"))
        .header(header::COOKIE, cookie)
        .json(&data)
        .send()
        .await
        .unwrap();
    assert_eq!(reply.status(), StatusCode::OK, "admin action {action}");
    reply.json().await.unwrap()
}

async fn member_token(proc: &Process, cookie: &str, name: &str) -> String {
    admin(proc, cookie, "token", json!({"member":name})).await["token"]
        .as_str()
        .unwrap()
        .into()
}

pub(super) async fn standalone(binary: &Path, root: &Path, bvl: &str) -> (Process, PathBuf) {
    let db = root.join("intel.db");
    let acl = root.join("acl.json");
    let attest = root.join("proof");
    fs::create_dir(&attest).unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&attest, fs::Permissions::from_mode(0o700)).unwrap();
    let shas = |token: &str| hex::encode(digest(&SHA256, token.as_bytes()));
    fs::write(
        &acl,
        json!({
            "projects":{(PROJECT):{"public_engineering":true,"repos":["demo/wire"]},
                        "elsewhere":{"public_engineering":true,"repos":["demo/elsewhere"]}},
            "grants":{(MEMBER):{(PROJECT):"write"},"owner":{(PROJECT):"write"}},
            "tokens":[{"kind":"link","member":MEMBER,"sha256":shas(bvl)},
                      {"kind":"member","member":"owner","sha256":shas(INTEL_OWNER)}]
        })
        .to_string(),
    )
    .unwrap();
    let guide = root.join("guide.md");
    let skill = root.join("skill.md");
    fs::write(
        &guide,
        "# Deployment\n\n## Checklist\nVerify the harbour release with the compass test.\n",
    )
    .unwrap();
    fs::write(&skill, "# Review\n\nInspect the public checklist.\n").unwrap();
    let radar = root.join("radar.json");
    fs::write(&radar, json!({"upstream":{"ubuntu":{"feed_items":[
        {"title":"Public dependency release","summary":"Verified fixture bulletin","url":"https://example.org/release",
         "project_id":PROJECT,"visibility":"public"}
    ]}}}).to_string()).unwrap();
    let imports = root.join("imports.json");
    fs::write(
        &imports,
        json!([
            {"kind":"markdown","project_id":PROJECT,"path":"docs/guide.md","from":guide},
            {"kind":"skill","id":"wire-review","version":"1.0.0","license":"MIT","from":skill},
            {"kind":"radar","project_id":PROJECT,"from":radar}
        ])
        .to_string(),
    )
    .unwrap();
    run(command(binary, root)
        .arg("import")
        .arg(&db)
        .arg(&acl)
        .arg(&imports))
    .await;
    let process = serve(
        command(binary, root)
            .arg("serve")
            .arg(&db)
            .arg(&acl)
            .arg("127.0.0.1:0")
            .env("VESSEL_PROOF_DIR", &attest),
        "vessel-intel listening on ",
    )
    .await;
    (process, attest)
}
