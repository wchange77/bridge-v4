#![cfg(unix)]

use std::{
    fs,
    io::Write,
    os::unix::fs::{DirBuilderExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::{SystemTime, UNIX_EPOCH},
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
            "clean_signing_key": key,
            "projects": ["example-project"],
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
