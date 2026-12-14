use crate::vessel::read_regular_nofollow;
use serde::Deserialize;
use serde_json::{Value, json};
#[cfg(all(unix, test))]
use std::fs;
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex,
        mpsc::{self, SyncSender},
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
};

const TTL: Duration = Duration::from_secs(30);
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_OUTPUT: u64 = 64 * 1024;
const PROBE_ENV: &str = "PATH SystemRoot WINDIR SSL_CERT_FILE SSL_CERT_DIR \
    HTTPS_PROXY HTTP_PROXY ALL_PROXY NO_PROXY https_proxy http_proxy all_proxy no_proxy";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    enabled: bool,
    worktree_id: String,
    orca_session_id: String,
    codex_home: PathBuf,
    codex_bin: PathBuf,
}

impl Binding {
    fn load(file: &Path) -> Option<Self> {
        let binding: Self = serde_json::from_str(&read_regular_nofollow(file, 4096, true)?).ok()?;
        (binding.enabled
            && binding.codex_home.is_absolute()
            && binding.codex_bin.is_absolute()
            && valid_id(&binding.worktree_id)
            && valid_id(&binding.orca_session_id))
        .then_some(binding)
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 512 && !id.chars().any(char::is_control)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Window {
    used_percent: f64,
    resets_at: Option<i64>,
}

#[derive(Clone, Copy)]
pub(crate) struct Usage {
    pub(crate) near: bool,
    pub(crate) exhausted: bool,
    // Only filled if all exhausted windows have known reset times.
    pub(crate) recovery: Option<i64>,
}

fn rate_limits(reply: Value) -> Option<Usage> {
    let base = reply
        .pointer("/rateLimitsByLimitId/codex")
        .filter(|value| !value.is_null())
        .or_else(|| reply.get("rateLimits"))?;
    if !base["limitId"].is_null() && base["limitId"].as_str()? != "codex" {
        return None;
    }
    let mut windows = Vec::new();
    for item in [&base["primary"], &base["secondary"]] {
        if !item.is_null() {
            let window: Window = serde_json::from_value(item.clone()).ok()?;
            if !(0.0..=100.0).contains(&window.used_percent) {
                return None;
            }
            windows.push(window);
        }
    }
    let highest = windows.iter().map(|window| window.used_percent).reduce(f64::max)?;
    let spent = || windows.iter().filter(|window| window.used_percent == 100.0);
    let exhausted = highest == 100.0;
    Some(Usage {
        near: (90.0..100.0).contains(&highest),
        exhausted,
        recovery: if spent().all(|window| window.resets_at.is_some()) {
            spent().filter_map(|window| window.resets_at).max()
        } else {
            None
        },
    })
}

struct Session {
    worktree: String,
    orca: String,
}

struct Sample {
    session: Session,
    usage: Option<Usage>,
    checked: Instant,
}

pub(crate) struct QuotaProbe {
    requests: SyncSender<Session>,
    sample: Arc<Mutex<Option<Sample>>>,
}

impl QuotaProbe {
    pub(crate) fn open(dir: &Path) -> Self {
        let (requests, rx) = mpsc::sync_channel::<Session>(1);
        let sample = Arc::new(Mutex::new(None));
        let output = sample.clone();
        let file = dir.join("codex-quota.json");
        let _ = std::thread::Builder::new()
            .name("bridge-codex-quota".into())
            .spawn(move || {
                let Some(binding) = Binding::load(&file) else {
                    return;
                };
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                let mut checked: Option<Instant> = None;
                while let Ok(session) = rx.recv() {
                    if session.worktree != binding.worktree_id
                        || session.orca != binding.orca_session_id
                        || checked.is_some_and(|last| last.elapsed() < TTL)
                    {
                        continue;
                    }
                    let usage = runtime.block_on(probe(&binding, PROBE_TIMEOUT));
                    let at = Instant::now();
                    checked = Some(at);
                    if let Ok(mut slot) = output.lock() {
                        *slot = Some(Sample {
                            session,
                            usage,
                            checked: at,
                        });
                    }
                }
            });
        Self { requests, sample }
    }

    pub(crate) fn sample(&self, worktree: &str, orca: Option<&str>) -> Option<Usage> {
        let orca = orca.filter(|value| valid_id(value))?;
        if !valid_id(worktree) {
            return None;
        }
        if let Ok(slot) = self.sample.try_lock()
            && let Some(last) = slot.as_ref()
            && last.session.worktree == worktree
            && last.session.orca == orca
            && last.checked.elapsed() < TTL
        {
            return last.usage;
        }
        let _ = self.requests.try_send(Session {
            worktree: worktree.into(),
            orca: orca.into(),
        });
        None
    }
}

// 额度由明示绑定的 Codex 查询。舰桥只指定原有配置目录和空工作目录，不接触登录文件。
async fn probe(binding: &Binding, limit: Duration) -> Option<Usage> {
    if !binding.codex_home.is_dir() {
        return None;
    }
    let cwd = tempfile::Builder::new()
        .prefix("bridge-codex-quota-")
        .tempdir()
        .ok()?;
    let mut command = Command::new(&binding.codex_bin);
    command
        .arg("app-server")
        .current_dir(cwd.path())
        .env_clear()
        .env("CODEX_HOME", &binding.codex_home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    for key in PROBE_ENV.split_ascii_whitespace() {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command.spawn().ok()?;
    let work = async {
        let mut stdin = child.stdin.take()?;
        let mut stdout = BufReader::new(child.stdout.take()?.take(MAX_OUTPUT));
        let initialize = json!({"id": 1, "method": "initialize", "params": {
            "clientInfo": {"name": "bridge-quota", "version": env!("CARGO_PKG_VERSION")}
        }});
        send(&mut stdin, initialize).await?;
        result(&mut stdout, 1).await?;
        send(&mut stdin, json!({"method": "initialized"})).await?;
        send(
            &mut stdin,
            json!({"id": 2, "method": "account/rateLimits/read"}),
        )
        .await?;
        rate_limits(result(&mut stdout, 2).await?)
    };
    let value = tokio::time::timeout(limit, work).await.ok().flatten();
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        // Kill the short-lived server and any children in its private process group.
        unsafe {
            libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
        }
    }
    let _ = child.kill().await;
    value
}

async fn send(stdin: &mut tokio::process::ChildStdin, data: Value) -> Option<()> {
    let mut bytes = serde_json::to_vec(&data).ok()?;
    bytes.push(b'\n');
    stdin.write_all(&bytes).await.ok()
}

async fn result(stdout: &mut (impl tokio::io::AsyncBufRead + Unpin), id: u64) -> Option<Value> {
    let mut line = Vec::new();
    loop {
        line.clear();
        if stdout.read_until(b'\n', &mut line).await.ok()? == 0 || !line.ends_with(b"\n") {
            return None;
        }
        let mut message: Value = serde_json::from_slice(&line).ok()?;
        // An unsolicited server request (including token refresh) ends the probe.
        if message.get("id").is_some() {
            if message.get("method").is_some()
                || message["id"].as_u64()? != id
                || message.get("error").is_some()
            {
                return None;
            }
            return message.as_object_mut()?.remove("result");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_allowlist_passes_proxy_and_ca_settings() {
        let keys: Vec<_> = PROBE_ENV.split_ascii_whitespace().collect();
        for upper in ["HTTPS_PROXY", "HTTP_PROXY", "ALL_PROXY", "NO_PROXY"] {
            assert!(keys.contains(&upper) && keys.contains(&upper.to_ascii_lowercase().as_str()));
        }
        assert!(keys.contains(&"SSL_CERT_FILE") && keys.contains(&"SSL_CERT_DIR"));
        assert!(!keys.contains(&"OPENAI_API_KEY") && !keys.contains(&"CODEX_HOME"));
    }

    #[test]
    fn only_uses_the_codex_windows_and_rejects_malformed_limits() {
        let usage = rate_limits(json!({
            "rateLimitsByLimitId": { "codex": {
                "primary": {"usedPercent": 100, "resetsAt": 12},
                "secondary": {"usedPercent": 100, "resetsAt": 23}
            }},
            "rateLimits": {"primary": {"usedPercent": 5}}
        }))
        .unwrap();
        assert_eq!(usage.recovery, Some(23));
        assert!(usage.exhausted);
        assert!(!usage.near);
        let sample = |used, limit_id| {
            rate_limits(json!({"rateLimits":{"limitId":limit_id,"primary":{"usedPercent":used}}}))
        };
        assert!(sample(95, None).unwrap().near);
        assert!(sample(101, None).is_none());
        assert!(sample(100, Some("other")).is_none());
    }

    #[tokio::test]
    async fn rejects_prompts_and_errors_instead_of_answering_for_the_account() {
        for reply in [
            r#"{"id":2,"method":"account/confirm"}"#,
            r#"{"id":2,"error":{"message":"not signed in"}}"#,
            r#"{"id":3,"result":{}}"#,
        ] {
            let line = format!("{reply}\n");
            assert!(result(&mut line.as_bytes(), 2).await.is_none());
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn quota_uses_bound_cli_without_login_files_and_handles_failure() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let cli = dir.path().join("codex-fixture");
        let binding = Binding {
            enabled: true,
            worktree_id: "w".into(),
            orca_session_id: "s".into(),
            codex_bin: cli.clone(),
            codex_home: dir.path().into(),
        };
        assert!(probe(&binding, PROBE_TIMEOUT).await.is_none());
        let script = r#"#!/usr/bin/python3
import json, os, pathlib, sys, time
assert sys.argv[1:] == ["app-server"]
assert pathlib.Path(os.environ["CODEX_HOME"]).resolve() == pathlib.Path(__file__).resolve().parent
assert not list(pathlib.Path.cwd().iterdir())
request = json.loads(sys.stdin.readline())
assert request["method"] == "initialize"
print(json.dumps({"id": 1, "result": {}}), flush=True)
assert json.loads(sys.stdin.readline())["method"] == "initialized"
assert json.loads(sys.stdin.readline())["method"] == "account/rateLimits/read"
__FIXTURE_ACTION__
"#;
        let write_cli = |body: &str| {
            fs::write(&cli, script.replace("__FIXTURE_ACTION__", body)).unwrap();
            fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
        };
        write_cli(
            r#"print('{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":97}}}}', flush=True)"#,
        );
        assert!(probe(&binding, PROBE_TIMEOUT).await.unwrap().near);
        write_cli(r#"print('{"id":99,"method":"account/chatgptAuthTokens/refresh"}', flush=True)"#);
        assert!(probe(&binding, PROBE_TIMEOUT).await.is_none());
        write_cli("time.sleep(10)");
        assert!(probe(&binding, Duration::from_millis(150)).await.is_none());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
