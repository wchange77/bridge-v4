#![cfg(unix)]

use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    os::unix::fs::{DirBuilderExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    sync::mpsc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde_json::{Value, json};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("vessel-init-{}-{stamp}", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        Self(root)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn bridge(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_bridge"));
        cmd.current_dir(&self.0).stdin(Stdio::null());
        for name in [
            "BRIDGE_VESSEL_STATE",
            "BRIDGE_VESSEL_GIT_ROOT",
            "BRIDGE_VESSEL_SHARED_ROOT",
            "BRIDGE_VESSEL_OWNER",
            "BRIDGE_VESSEL_OWNER_PASSWORD",
            "BRIDGE_VESSEL_PROJECT",
            "BRIDGE_VESSEL_BIND",
            "BRIDGE_VESSEL_URL",
            "VESSEL_LOCAL_LLM_URL",
            "VESSEL_LOCAL_LLM_MODEL",
        ] {
            cmd.env_remove(name);
        }
        cmd
    }

    fn init(&self) -> Command {
        self.init_as("fixture-owner")
    }

    fn init_as(&self, owner: &str) -> Command {
        let mut cmd = self.bridge();
        cmd.args(["ops", "init-vessel", "--non-interactive", "--owner", owner])
            .env("BRIDGE_VESSEL_STATE", self.path("state"))
            .env("BRIDGE_VESSEL_GIT_ROOT", self.path("git"))
            .env("BRIDGE_VESSEL_SHARED_ROOT", self.path("shared"));
        cmd
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777
}

fn json_output(out: Output) -> Value {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

const VIRTUAL_OWNER_INPUT: &str = "fixture input for join flow";

#[test]
fn bootstraps_a_shareable_join_document_and_reuses_existing_state() {
    let f = Fixture::new();
    let mut init = f.init();
    init.args(["--bind", "127.0.0.1:18791", "--project", "example-project"])
        .env("VESSEL_LOCAL_LLM_URL", "http://127.0.0.1:18080/reply")
        .env("VESSEL_LOCAL_LLM_MODEL", "example/model:v2");
    let mut child = init
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"fixture password for init\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    let hint = String::from_utf8_lossy(&output.stderr).into_owned();
    let join = json_output(output);
    assert!(hint.contains("members --state DIR link-token"));
    let key = join["clean_signing_key"].as_str().unwrap();
    assert!(key.len() == 64 && key.bytes().all(|c| c.is_ascii_hexdigit()));
    assert_eq!(
        join,
        json!({
            "schema": "bridge-vessel-join-v1",
            "vessel_url": "http://127.0.0.1:18791",
            "intel_url": "http://127.0.0.1:18791",
            "local_llm_url": "http://127.0.0.1:18080/reply",
            "local_llm_model": "example/model:v2",
            "clean_signing_key": key,
            "projects": [{"project_id": "example-project", "repo": "example-project"}],
        })
    );

    for dir in ["state", "git", "shared", "state/members"] {
        assert_eq!(mode(&f.path(dir)), 0o700);
    }
    for file in [
        "state/config.json",
        "state/clean-manifest.ed25519",
        "state/members/members.json",
    ] {
        assert_eq!(mode(&f.path(file)), 0o600);
    }
    let config_path = f.path("state/config.json");
    let config = fs::read(&config_path).unwrap();
    let cfg: Value = serde_json::from_slice(&config).unwrap();
    assert_eq!(cfg["profile"], "vessel");
    assert_eq!(cfg["port"], 18791);
    assert_eq!(cfg["members_git_root"], json!(f.path("git")));
    assert_eq!(cfg["vessel_shared_root"], json!(f.path("shared")));
    assert_eq!(cfg["local_llm_model"], "example/model:v2");
    assert!(!String::from_utf8_lossy(&config).contains("password"));
    let key_path = f.path("state/clean-manifest.ed25519");
    assert_eq!(key_path.metadata().unwrap().len(), 32);
    let registry = f.path("state/members/members.json");
    let saved = fs::read(&registry).unwrap();
    let members: Value = serde_json::from_slice(&saved).unwrap();
    assert_eq!(members["members"]["fixture-owner"]["role"], "owner");
    assert!(!String::from_utf8_lossy(&saved).contains("fixture password"));

    assert_eq!(json_output(f.init().output().unwrap()), join);
    assert_eq!(fs::read(&config_path).unwrap(), config);
    assert_eq!(fs::read(&registry).unwrap(), saved);
    let mut issue = f.bridge();
    let issued = issue
        .args(["members", "--state"])
        .arg(f.path("state"))
        .args(["link-token", "fixture-owner", "fixture-device"])
        .output()
        .unwrap();
    assert!(issued.status.success());
    assert!(issued.stdout.starts_with(b"bvl_"));

    let changed = f
        .init()
        .args(["--bind", "127.0.0.1:18792"])
        .output()
        .unwrap();
    assert!(!changed.status.success());
    assert!(changed.stdout.is_empty());
    assert_eq!(fs::read(&config_path).unwrap(), config);
    let forced = json_output(
        f.init()
            .args(["--force", "--bind", "127.0.0.1:18792"])
            .output()
            .unwrap(),
    );
    assert_eq!(forced["vessel_url"], "http://127.0.0.1:18792");
    assert_ne!(forced["clean_signing_key"], key);
    assert_eq!(fs::read(&registry).unwrap(), saved);
    let other_owner = f
        .init_as("fixture-extra")
        .env("BRIDGE_VESSEL_OWNER_PASSWORD", "fixture unused password")
        .arg("--force")
        .output()
        .unwrap();
    assert!(!other_owner.status.success());
    assert_eq!(json_output(f.init().output().unwrap()), forced);
}

#[test]
fn rejects_unsafe_paths_permissions_and_partial_model_configuration() {
    let f = Fixture::new();
    for bad in [
        f.init()
            .args(["--state", "relative/state"])
            .output()
            .unwrap(),
        f.init()
            .arg("--git-root")
            .arg(f.path("state/nested"))
            .output()
            .unwrap(),
        f.init()
            .args(["--local-llm-url", "https://model.example/api"])
            .output()
            .unwrap(),
        f.init()
            .args(["--vessel-url", "http://127.0.0.1:18791/home/fixture"])
            .output()
            .unwrap(),
    ] {
        assert!(!bad.status.success());
        assert!(bad.stdout.is_empty());
    }
    fs::DirBuilder::new()
        .mode(0o700)
        .create(f.path("elsewhere"))
        .unwrap();
    symlink(f.path("elsewhere"), f.path("redirect")).unwrap();
    for path in ["redirect/below", "redirect/."] {
        let linked = f.init().arg("--state").arg(f.path(path)).output().unwrap();
        assert!(!linked.status.success());
    }
    assert!(!f.path("elsewhere/below").exists());

    fs::DirBuilder::new()
        .mode(0o755)
        .create(f.path("open"))
        .unwrap();
    let open = f
        .init()
        .arg("--state")
        .arg(f.path("open"))
        .output()
        .unwrap();
    assert!(!open.status.success());
    assert_eq!(mode(&f.path("open")), 0o755);
    assert!(!f.path("open/config.json").exists());

    let out = f
        .init()
        .env(
            "BRIDGE_VESSEL_OWNER_PASSWORD",
            "fixture environment password",
        )
        .output()
        .unwrap();
    assert_eq!(json_output(out)["local_llm_url"], Value::Null);
    fs::set_permissions(
        f.path("state/config.json"),
        fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    let public_config = f.init().arg("--force").output().unwrap();
    assert!(!public_config.status.success());
    assert_eq!(mode(&f.path("state/config.json")), 0o644);
}

#[test]
fn concurrent_initializers_publish_one_admin_config_and_key() {
    let f = Fixture::new();
    let start = || {
        f.init()
            .env(
                "BRIDGE_VESSEL_OWNER_PASSWORD",
                "fixture concurrent password",
            )
            .args([
                "--vessel-url",
                "https://vessel.example",
                "--project",
                "example-project",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let first = start();
    let second = start();
    let info = json_output(first.wait_with_output().unwrap());
    assert_eq!(info, json_output(second.wait_with_output().unwrap()));
    assert_eq!(info["vessel_url"], "https://vessel.example");
    let cfg: Value =
        serde_json::from_slice(&fs::read(f.path("state/config.json")).unwrap()).unwrap();
    assert_eq!(cfg["members_cookie_secure"], true);
}

struct Vessel(Child, SocketAddr);

impl Vessel {
    fn start(fixture: &Fixture) -> Self {
        let mut child = fixture
            .bridge()
            .args(["--profile", "vessel", "--state"])
            .arg(fixture.path("state"))
            .args(["--port", "0"])
            .env_remove("HOME")
            .env_remove("TMPDIR")
            .env("PATH", fixture.path("empty-bin"))
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stderr = child.stderr.take().unwrap();
        let (send, receive) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let mut lines = BufReader::new(stderr);
            let mut first = String::new();
            let _ = lines.read_line(&mut first);
            let _ = send.send(first);
            let _ = std::io::copy(&mut lines, &mut std::io::sink());
        });
        let mut vessel = Self(child, "127.0.0.1:0".parse().unwrap());
        let line = receive.recv_timeout(Duration::from_secs(10)).unwrap();
        vessel.1 = line
            .strip_prefix("舰艇内核运行在 http://")
            .unwrap_or_else(|| panic!("{line}"))
            .split_whitespace()
            .next()
            .unwrap()
            .parse()
            .unwrap();
        vessel
    }

    fn request(&self, method: &str, path: &str, headers: &str, body: &str) -> (u16, String, Value) {
        let timeout = Duration::from_secs(10);
        let mut stream = TcpStream::connect_timeout(&self.1, timeout).unwrap();
        stream.set_read_timeout(Some(timeout)).unwrap();
        stream.set_write_timeout(Some(timeout)).unwrap();
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nX-Bridge: 1\r\n\
            Content-Type: application/json\r\nContent-Length: {}\r\n{headers}\r\n{body}",
            self.1,
            body.len()
        )
        .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        let (headers, body) = response.split_once("\r\n\r\n").unwrap();
        let code = headers.split_whitespace().nth(1).unwrap().parse().unwrap();
        (
            code,
            headers.to_owned(),
            serde_json::from_str(body).unwrap_or(Value::Null),
        )
    }

    fn session(&self, member: &str) -> String {
        let login = json!({"member": member, "password": VIRTUAL_OWNER_INPUT});
        let (code, headers, _) = self.request("POST", "/api/login", "", &login.to_string());
        assert_eq!(code, 200);
        let cookie = headers
            .lines()
            .find_map(|line| line.strip_prefix("set-cookie: "))
            .unwrap()
            .split(';')
            .next()
            .unwrap();
        format!("Cookie: {cookie}\r\n")
    }
}

#[test]
fn state_config_runs_vessel_apis_without_personal_runtime() {
    let fixture = Fixture::new();
    json_output(
        fixture
            .init()
            .args([
                "--project",
                "example-project",
                "--vessel-url",
                "https://vessel.example",
            ])
            .env("BRIDGE_VESSEL_OWNER_PASSWORD", VIRTUAL_OWNER_INPUT)
            .output()
            .unwrap(),
    );
    fs::write(
        fixture.path("config.example.json"),
        "broken personal template",
    )
    .unwrap();
    fs::write(
        fixture.path("config.json"),
        json!({
            "kernel_off": ["members"],
            "db_path": fixture.path("unused-personal/bridge.db"),
            "git": fixture.path("unused-personal/git"),
            "hub": {"kit": fixture.path("unused-personal")}
        })
        .to_string(),
    )
    .unwrap();
    fs::create_dir(fixture.path("shared/example-project")).unwrap();
    let vessel = Vessel::start(&fixture);
    let session = vessel.session("fixture-owner");
    let (code, _, health) = vessel.request("GET", "/api/health", "", "");
    assert_eq!(code, 200);
    assert_eq!(health["version"], env!("CARGO_PKG_VERSION"));
    for path in [
        "/api/ui",
        "/api/whoami",
        "/api/status",
        "/api/busy",
        "/api/fleet",
        "/api/decisions",
        "/api/vessel/alerts",
        "/api/vessel/pod",
        "/api/vessel/clean/public-key",
        "/api/vessel/join-info",
        "/api/vessel/files?project=example-project",
    ] {
        assert_eq!(vessel.request("GET", path, &session, "").0, 200, "{path}");
    }
    let origin = format!("{session}Origin: https://vessel.example\r\n");
    assert_eq!(
        vessel
            .request("GET", "/v1/projects/example-project/threads", &origin, "")
            .0,
        200
    );
    assert_eq!(vessel.request("GET", "/api/nodes", &session, "").0, 404);
    assert!(fixture.path("state/vessel.db").is_file());
    assert!(!fixture.path("unused-personal").exists());
}

impl Drop for Vessel {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn join_info_authenticates_devices_and_sessions_and_scopes_projects() {
    let fixture = Fixture::new();
    let info = json_output(
        fixture
            .init()
            .args([
                "--project",
                "example-first",
                "--local-llm-url",
                "http://127.0.0.1:18080/reply",
                "--local-llm-model",
                "example/model",
            ])
            .env("BRIDGE_VESSEL_OWNER_PASSWORD", VIRTUAL_OWNER_INPUT)
            .output()
            .unwrap(),
    );
    let path = fixture.path("state/members/members.json");
    let mut registry: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    for (member, project) in [
        ("fixture-reader", "example-first"),
        ("fixture-editor", "example-second"),
    ] {
        registry["members"][member] = registry["members"]["fixture-owner"].clone();
        registry["members"][member]["role"] = json!("member");
        registry["members"][member]["name"] = json!(member);
        registry["grants"][member] =
            json!({(project): "ro", "example-private": "ro", "example-restricted": "ro"});
    }
    registry["projects"]["example-second"] = json!({"repo":"example-repo"});
    registry["projects"]["example-private"] =
        json!({"repo":"example-private", "public_engineering":false});
    registry["projects"]["example-private-flag"] =
        json!({"repo":"example-private-flag", "private":true});
    registry["projects"]["example-private-vis"] =
        json!({"repo":"example-private-vis", "visibility":"private"});
    registry["projects"]["example-restricted"] = json!({"repo":"git-priv"});
    for member in ["fixture-reader", "fixture-editor"] {
        registry["grants"][member]["example-private-flag"] = json!("ro");
        registry["grants"][member]["example-private-vis"] = json!("ro");
    }
    fs::write(&path, registry.to_string()).unwrap();
    let device = fixture
        .bridge()
        .args(["members", "--state"])
        .arg(fixture.path("state"))
        .args(["link-token", "fixture-reader", "fixture-device"])
        .output()
        .unwrap();
    assert!(device.status.success());
    let device = format!(
        "Authorization: Bearer {}\r\n",
        String::from_utf8(device.stdout).unwrap().trim()
    );
    let vessel = Vessel::start(&fixture);
    let path = "/api/vessel/join-info";
    assert_eq!(vessel.request("GET", path, "", "").0, 401);
    assert_eq!(
        vessel
            .request("GET", path, "Authorization: Bearer other\r\n", "")
            .0,
        403
    );
    let owner = vessel.session("fixture-owner");
    let editor = vessel.session("fixture-editor");
    for (auth, projects) in [
        (&device, json!([{"project_id": "example-first", "repo": "example-first"}])),
        (&editor, json!([{"project_id": "example-second", "repo": "example-repo"}])),
        (
            &owner,
            json!([
                {"project_id": "example-first", "repo": "example-first"},
                {"project_id": "example-second", "repo": "example-repo"}
            ]),
        ),
    ] {
        let (code, headers, got) = vessel.request("GET", path, auth, "");
        let mut expected = info.clone();
        expected["projects"] = projects;
        assert_eq!(code, 200);
        assert!(headers.contains("cache-control: no-store"));
        assert_eq!(got, expected);
    }
    assert_eq!(vessel.request("POST", path, &device, "{}").0, 405);
    assert_eq!(
        vessel
            .request(
                "GET",
                path,
                &format!("{editor}Authorization: Bearer other\r\n"),
                ""
            )
            .0,
        403
    );
    let removal = json!({"member":"fixture-reader", "project":"example-first", "level":""});
    assert_eq!(
        vessel
            .request("POST", "/api/members/grant", &owner, &removal.to_string())
            .0,
        200
    );
    assert_eq!(
        vessel.request("GET", path, &device, "").2["projects"],
        json!([])
    );

    // Non-public projects (public_engineering:false / private:true / visibility:private)
    // must be rejected on both /mcp and /v1/projects/{id}/* even for owner or granted members.
    let (code, _, mcp_list) = vessel.request(
        "POST",
        "/mcp",
        &owner,
        &json!({"jsonrpc": "2.0", "id": 1, "method": "resources/list", "params": {}}).to_string(),
    );
    assert_eq!(code, 200);
    let listed = mcp_list.to_string();
    assert!(listed.contains("example-first"));
    for hidden in ["example-private", "example-private-flag", "example-private-vis"] {
        assert!(!listed.contains(hidden), "{hidden} must not appear in /mcp resources/list");
        assert_eq!(
            vessel
                .request("GET", &format!("/v1/projects/{hidden}/threads"), &owner, "")
                .0,
            403,
            "/v1 threads must reject {hidden}"
        );
        assert_eq!(
            vessel
                .request("GET", &format!("/v1/projects/{hidden}/help"), &editor, "")
                .0,
            403,
            "/v1 help must reject {hidden}"
        );
        assert_eq!(
            vessel
                .request(
                    "POST",
                    "/mcp",
                    &owner,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": 2,
                        "method": "resources/read",
                        "params": {"uri": format!("vessel://kb/{hidden}")}
                    })
                    .to_string(),
                )
                .0,
            403,
            "/mcp resources/read must reject {hidden}"
        );
        assert_eq!(
            vessel
                .request(
                    "POST",
                    "/mcp",
                    &owner,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": 3,
                        "method": "tools/call",
                        "params": {"name": "search_kb", "arguments": {"project_id": hidden, "query": "doc"}}
                    })
                    .to_string(),
                )
                .0,
            403,
            "/mcp search_kb must reject {hidden}"
        );
    }
}

#[test]
fn embedded_help_bvl_routes_confirm_409_via_same_member_confirm_token() {
    let fixture = Fixture::new();
    json_output(
        fixture
            .init()
            .args(["--project", "example-first"])
            .env("BRIDGE_VESSEL_OWNER_PASSWORD", VIRTUAL_OWNER_INPUT)
            .output()
            .unwrap(),
    );
    let path = fixture.path("state/members/members.json");
    let mut registry: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    registry["members"]["fixture-worker"] = registry["members"]["fixture-owner"].clone();
    registry["members"]["fixture-worker"]["role"] = json!("member");
    registry["members"]["fixture-worker"]["name"] = json!("fixture-worker");
    registry["grants"]["fixture-worker"] = json!({"example-first": "rw", "example-second": "rw"});
    // 第二个项目：工作人先读它的知识，再在第一个项目接卡，才算「读完往外送」。读第一个项目自己的知识
    // 再接它的卡留在同一个项目里，不用确认（用户 12-04 定，复测 F-P0-1 起接卡、报启动也算）。
    registry["projects"]["example-second"] = registry["projects"]["example-first"].clone();
    registry["projects"]["example-second"]["repo"] = json!("example-second");
    fs::write(&path, registry.to_string()).unwrap();

    let worker_bvl = {
        let out = fixture
            .bridge()
            .args(["members", "--state"])
            .arg(fixture.path("state"))
            .args(["link-token", "fixture-worker", "worker-device"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };

    let vessel = Vessel::start(&fixture);
    let owner_session = vessel.session("fixture-owner");
    let mint_bm = |member: &str, label: &str| -> String {
        let (code, _, resp) = vessel.request(
            "POST",
            "/api/members/token",
            &owner_session,
            &json!({"member": member, "label": label}).to_string(),
        );
        assert_eq!(code, 200, "{resp}");
        resp["token"].as_str().unwrap().to_owned()
    };
    let owner_bm = mint_bm("fixture-owner", "owner-cli");
    let worker_bm = mint_bm("fixture-worker", "worker-cli");
    let owner_hdr = format!("Authorization: Bearer {owner_bm}\r\n");
    let worker_bvl_hdr = format!("Authorization: Bearer {worker_bvl}\r\n");

    let (code, _, _) = vessel.request(
        "POST",
        "/v1/projects/example-first/threads",
        &owner_hdr,
        &json!({"title": "Help Flow", "request_id": "req-1"}).to_string(),
    );
    assert_eq!(code, 201);
    let work_id = "wk-20261203-1015-a1b2";
    let (code, _, _) = vessel.request(
        "POST",
        "/v1/projects/example-first/threads/1/help",
        &owner_hdr,
        &json!({
            "work_id": work_id,
            "repo": "example-first",
            "branch": "fix/embedded",
            "goal": "Check help confirm",
            "prompt": "Verify dual header",
            "criteria": ["test"],
            "to_member": "fixture-worker"
        })
        .to_string(),
    );
    assert_eq!(code, 201);

    // 5 MCP KB reads of another project by worker via bvl_, then a write here -> 409 Confirm.
    for i in 0..5 {
        let (code, _, _) = vessel.request(
            "POST",
            "/mcp",
            &worker_bvl_hdr,
            &json!({
                "jsonrpc": "2.0",
                "id": i + 1,
                "method": "tools/call",
                "params": {"name": "search_kb", "arguments": {"project_id": "example-second", "query": "test"}}
            })
            .to_string(),
        );
        assert_eq!(code, 200);
    }

    let accept_path = format!("/v1/projects/example-first/help/{work_id}/accept");
    // bm_ directly on bvl_-exclusive accept route -> 403 by token_domain middleware.
    assert_eq!(
        vessel
            .request(
                "POST",
                &accept_path,
                &format!("Authorization: Bearer {worker_bm}\r\nX-Bridge-Confirm: 1\r\n"),
                "{}",
            )
            .0,
        403
    );
    // bvl_ + X-Bridge-Confirm: 1 without confirm token -> 409 needs_confirm.
    let (code, _, body) = vessel.request(
        "POST",
        &accept_path,
        &format!("{worker_bvl_hdr}X-Bridge-Confirm: 1\r\n"),
        "{}",
    );
    assert_eq!(code, 409);
    assert_eq!(body["needs_confirm"], true);
    // bvl_ + wrong member bm_ OR bvl_ spoof -> 403.
    assert_eq!(
        vessel
            .request(
                "POST",
                &accept_path,
                &format!("{worker_bvl_hdr}X-Bridge-Confirm: 1\r\nX-Bridge-Confirm-Token: {owner_bm}\r\n"),
                "{}",
            )
            .0,
        403
    );
    assert_eq!(
        vessel
            .request(
                "POST",
                &accept_path,
                &format!("{worker_bvl_hdr}X-Bridge-Confirm: 1\r\nX-Bridge-Confirm-Token: {worker_bvl}\r\n"),
                "{}",
            )
            .0,
        403
    );
    // bvl_ + X-Bridge-Confirm: 1 + worker's valid bm_ -> 200 accepted.
    let (code, _, card) = vessel.request(
        "POST",
        &accept_path,
        &format!("{worker_bvl_hdr}X-Bridge-Confirm: 1\r\nX-Bridge-Confirm-Token: {worker_bm}\r\n"),
        "{}",
    );
    assert_eq!(code, 200);
    assert_eq!(card["status"], "accepted");

    // Same dual-header confirm unlocks launch.
    let launch_path = format!("/v1/projects/example-first/help/{work_id}/launch");
    assert_eq!(
        vessel
            .request(
                "POST",
                &launch_path,
                &format!("{worker_bvl_hdr}X-Bridge-Confirm: 1\r\n"),
                &json!({"launch_key": "emb-k1"}).to_string(),
            )
            .0,
        409
    );
    assert_eq!(
        vessel
            .request(
                "POST",
                &launch_path,
                &format!("{worker_bvl_hdr}X-Bridge-Confirm: 1\r\nX-Bridge-Confirm-Token: {worker_bm}\r\n"),
                &json!({"launch_key": "emb-k1"}).to_string(),
            )
            .0,
        200
    );
}

#[test]
fn init_vessel_allows_lan_and_tailscale_http_and_rejects_public_or_link_local_http() {
    for (bind, expected_url) in [
        ("10.0.0.10:8791", "http://10.0.0.10:8791"),
        ("100.64.0.10:8791", "http://100.64.0.10:8791"),
    ] {
        let f = Fixture::new();
        let join = json_output(
            f.init()
                .env("BRIDGE_VESSEL_OWNER_PASSWORD", "fixture lan tailscale pass")
                .args(["--bind", bind, "--project", "example-project"])
                .output()
                .unwrap(),
        );
        assert_eq!(join["vessel_url"], expected_url);
        assert_eq!(join["intel_url"], expected_url);
    }

    // Public bind WITHOUT --vessel-url https://... must fail and emit no JSON.
    {
        let f = Fixture::new();
        let out = f
            .init()
            .env("BRIDGE_VESSEL_OWNER_PASSWORD", "fixture public bind pass")
            .args(["--bind", "198.51.100.10:8791"])
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
        assert!(!f.path("state/config.json").exists());
    }

    // Public bind WITH explicit --vessel-url https://... succeeds and enables secure cookies.
    {
        let f = Fixture::new();
        let join = json_output(
            f.init()
                .env("BRIDGE_VESSEL_OWNER_PASSWORD", "fixture public https pass")
                .args([
                    "--bind",
                    "198.51.100.10:8791",
                    "--vessel-url",
                    "https://vessel.example",
                ])
                .output()
                .unwrap(),
        );
        assert_eq!(join["vessel_url"], "https://vessel.example");
        let cfg: Value =
            serde_json::from_slice(&fs::read(f.path("state/config.json")).unwrap()).unwrap();
        assert_eq!(cfg["members_cookie_secure"], true);
    }

    // Reject public HTTP, bare/domain HTTP, and link-local/ULA bind or HTTPS URLs.
    for args in [
        vec!["--bind", "169.254.169.254:8791", "--vessel-url", "https://vessel.example"],
        vec!["--bind", "[fe80::1]:8791", "--vessel-url", "https://vessel.example"],
        vec!["--bind", "[fc00::1]:8791", "--vessel-url", "https://vessel.example"],
        vec!["--bind", "198.51.100.10:8791", "--vessel-url", "http://10.0.0.10:8791"],
        vec!["--vessel-url", "http://198.51.100.10:8791"],
        vec!["--vessel-url", "http://vessel.lan:8791"],
        vec!["--vessel-url", "http://localhost:8791"],
        vec!["--vessel-url", "http://169.254.169.254:8791"],
        vec!["--vessel-url", "https://169.254.169.254"],
        vec!["--vessel-url", "https://[fe80::1]"],
        vec!["--vessel-url", "https://[fc00::1]"],
    ] {
        let f = Fixture::new();
        let out = f
            .init()
            .env("BRIDGE_VESSEL_OWNER_PASSWORD", "fixture bad origin pass")
            .args(&args)
            .output()
            .unwrap();
        assert!(!out.status.success(), "expected failure for {args:?}");
        assert!(out.stdout.is_empty(), "expected empty stdout for {args:?}");
    }
}
