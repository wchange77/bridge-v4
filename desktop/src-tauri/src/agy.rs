use crate::{
    brain::shareable_hint,
    desk::Desk,
    git,
    guard::LocalRecall,
    orca::{Partner, WorkRequest, Worktree},
    pow::Suite,
    vessel_client::private_marker,
};
use serde::{Deserialize, Serialize};
use std::{
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncReadExt, process::Command, sync::oneshot};

pub const DELEGATE_TIMEOUT: Duration = Duration::from_secs(120);
pub const DELEGATE_MAX_OUTPUT_BYTES: usize = 512 * 1024;
const MAX_DRAIN_AFTER_TRUNCATE: usize = 2 * 1024 * 1024;
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_PROMPT_BYTES: usize = 8192;

const BASELINE_STRIPPED_ENV: &[&str] = &[
    "SSH_AUTH_SOCK",
    "BRIDGE_MAILBOX_URL",
    "BRIDGE_MAILBOX_TOKEN",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_BASE_URL",
    "OPENAI_API_KEY",
    "OPENAI_BASE_URL",
    "DEEPSEEK_API_KEY",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "AGY_SYSTEM_PROMPT",
    "CLOUD_CODE_ENDPOINT",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgyMode {
    ThinShellAcp,
    SubagentHeadless,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgyProbe {
    pub installed: bool,
    pub version: Option<String>,
    pub acp_supported: bool,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgyAcpRequest {
    pub repo: PathBuf,
    pub base: String,
    #[serde(default)]
    pub prompt: String,
    pub suite: Suite,
    #[serde(default)]
    pub scopes: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgyDelegateResult {
    pub ok: bool,
    pub summary: String,
    pub recall_id: Option<String>,
    pub total_bytes: usize,
    pub truncated: bool,
    pub exit_code: Option<i32>,
}

fn safe_cli_path(file: &Path) -> bool {
    if !file.is_file() || git::private_path(file) {
        return false;
    }
    file.canonicalize()
        .is_ok_and(|canonical| canonical.is_file() && !git::private_path(&canonical))
}

pub fn agy_program() -> OsString {
    let explicit = std::env::var_os("BRIDGE_AGY_CLI")
        .map(PathBuf::from)
        .filter(|file| file.is_absolute() && safe_cli_path(file));
    let home_var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    let installed = std::env::var_os(home_var)
        .map(PathBuf::from)
        .map(|home| {
            if cfg!(windows) {
                home.join(".local").join("bin").join("agy.exe")
            } else {
                home.join(".local/bin/agy")
            }
        })
        .filter(|file| safe_cli_path(file));
    explicit
        .or(installed)
        .map(PathBuf::into_os_string)
        .unwrap_or_else(|| OsString::from("agy"))
}

pub async fn probe() -> AgyProbe {
    probe_program(&agy_program()).await
}

pub async fn probe_program(program: &OsStr) -> AgyProbe {
    probe_program_with_controls(program, PROBE_TIMEOUT, None).await
}

pub(crate) async fn probe_program_with_controls(
    program: &OsStr,
    timeout: Duration,
    mut cancel: Option<oneshot::Receiver<()>>,
) -> AgyProbe {
    let mut version_cmd = Command::new(program);
    strip_sensitive_env(&mut version_cmd);
    version_cmd.arg("--version");
    let version = match run_bounded(&mut version_cmd, timeout, 4096, cancel.as_mut()).await {
        Ok(CapturedOutput { status, bytes, .. }) if status.success() => {
            String::from_utf8_lossy(&bytes)
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .map(|line| line.chars().take(64).collect::<String>())
        }
        _ => None,
    };
    let Some(version) = version else {
        return AgyProbe {
            installed: false,
            version: None,
            acp_supported: false,
        };
    };

    let mut acp_cmd = Command::new(program);
    strip_sensitive_env(&mut acp_cmd);
    acp_cmd.args(["acp", "--help"]);
    let acp_supported = matches!(
        run_bounded(&mut acp_cmd, timeout, 16 * 1024, cancel.as_mut()).await,
        Ok(CapturedOutput { status, .. }) if status.success()
    );
    AgyProbe {
        installed: true,
        version: Some(version),
        acp_supported,
    }
}

pub(crate) fn is_forbidden_env_key(key: &str) -> bool {
    let upper = key.trim().to_ascii_uppercase();
    upper.is_empty()
        || [
            "OAUTH",
            "API_KEY",
            "APIKEY",
            "API_BASE",
            "BASE_URL",
            "TOKEN",
            "SECRET",
            "COOKIE",
            "CREDENTIAL",
            "PASSWORD",
            "PASSWD",
            "AUTH",
            "PROXY",
            "REVERSE_PROXY",
            "GEMINI_API",
            "GOOGLE_API",
            "ANTHROPIC",
            "OPENAI",
            "DEEPSEEK",
            "BRIDGE_MAILBOX",
            "PI_ANTIGRAVITY",
            "PI_AGY",
            "CLOUD_CODE",
            "MCP_PORT",
            "MCP_CONFIG",
            "LOOPBACK",
            "SYSTEM_PROMPT",
            "STUBBY",
            "OVERRIDE_USER_AGENT",
        ]
        .iter()
        .any(|mark| upper.contains(mark))
}

pub fn validate_agy_invocation(
    mode: AgyMode,
    args: &[&str],
    env_keys: &[&str],
    repo: &Path,
) -> Result<(), String> {
    if !repo.is_absolute() || git::private_path(repo) {
        return Err("拒绝在受保护或非绝对公开路径运行 agy".into());
    }

    for key in env_keys {
        if is_forbidden_env_key(key) {
            return Err(format!("拒绝向 agy 传递敏感或代理环境变量：{key}"));
        }
    }

    for arg in args {
        if arg.contains('\0') {
            return Err("agy 参数包含非法空字节".into());
        }
        let lower = arg.to_ascii_lowercase();
        let flag = lower.split_once('=').map_or(lower.as_str(), |(k, _)| k);
        if [
            "--system",
            "--system-prompt",
            "--override-system-prompt",
            "--append-system-prompt",
            "--system_prompt",
            "--override_system_prompt",
            "--append_system_prompt",
            "--system-prompt-file",
            "--override-system-prompt-file",
            "--prompt-file",
            "--instructions",
            "--ide-mcp-port",
            "--ide_mcp_port",
            "--mcp-config",
            "--mcp_config",
            "--mcp-server",
            "--mcp_server",
            "--cloud-code-endpoint",
            "--cloud_code_endpoint",
            "--custom-endpoint",
            "--custom_endpoint",
            "--endpoint",
            "--base-url",
            "--base_url",
            "--api-base",
            "--api_base",
            "--override_user_agent_name",
            "--use_stubby_auth",
            "--dangerously-skip-permissions",
            "--settings",
            "--remote-control",
            "--remote-agent",
            "--proxy",
            "--http-proxy",
            "--https-proxy",
            "--socks-proxy",
            "--reverse-proxy",
            "--reverse_proxy",
            "--raw-proxy",
            "--raw_proxy",
            "--api-key",
            "--api_key",
            "--oauth-token",
            "--oauth_token",
            "--token",
            "--credentials",
            "--auth-file",
        ]
        .contains(&flag)
        {
            return Err(format!("违反 agy 合规红线：禁止参数 {flag}"));
        }
        if [
            "pi-antigravity",
            "pi_antigravity",
            "pi-agy-bridge",
            "pi_agy_bridge",
            "raw-proxy",
            "raw_proxy",
            "reverse-proxy",
            "reverse_proxy",
            "base-url",
            "base_url",
            "cloud-code",
            "cloud_code",
            "ide-mcp-port",
            "ide_mcp_port",
            "use_stubby_auth",
            "loopback-mcp",
            "loopback_mcp",
            "oauth_creds",
            "-----begin",
            "--system-prompt",
            "--override-system-prompt",
            "--append-system-prompt",
            "override_system_prompt",
            "append_system_prompt",
            "bvl_",
            "bm_",
            "brf_",
            "ghp_",
            "sk-",
        ]
        .iter()
        .any(|banned| lower.contains(banned))
        {
            return Err("违反 agy 合规红线：禁止系统提示注入、反代或桥接劫持参数".into());
        }
    }

    match mode {
        AgyMode::ThinShellAcp => {
            if args.first().copied() != Some("acp") {
                return Err("agy 轻外壳模式必须以原版 `agy acp` 启动".into());
            }
            for extra in &args[1..] {
                if !matches!(*extra, "--stdio" | "--sandbox") {
                    return Err(format!("agy 轻外壳不允许额外参数：{extra}"));
                }
            }
        }
        AgyMode::SubagentHeadless => {
            let [flag, prompt] = args else {
                return Err("agy 整机子代理外包仅允许 `agy -p <prompt>`".into());
            };
            if *flag != "-p" {
                return Err("agy 整机子代理外包仅允许 `-p` 参数".into());
            }
            let trimmed = prompt.trim();
            if trimmed.is_empty() || prompt.len() > MAX_PROMPT_BYTES {
                return Err("agy 子代理任务指令为空或超过 8 KiB 上限".into());
            }
            if trimmed.starts_with("--") {
                return Err("agy 子代理任务指令不可伪装为 CLI 参数".into());
            }
        }
    }

    Ok(())
}

pub async fn start_acp_shell(
    desk: &Desk,
    request: AgyAcpRequest,
) -> Result<Vec<Worktree>, String> {
    if request.scopes.len() > 1 {
        return Err("agy 轻外壳模式仅支持单个隔离工作树".into());
    }
    if request.prompt.contains('\0')
        || request.prompt.len() > MAX_PROMPT_BYTES
        || private_marker(&request.prompt)
        || prompt_has_forbidden_path(&request.prompt)
    {
        return Err("agy 任务描述超过上限或包含受保护标记".into());
    }
    let repo = git::project_root(&request.repo).await?;
    validate_agy_invocation(
        AgyMode::ThinShellAcp,
        &["acp"],
        &["GIT_CONFIG_COUNT", "GIT_CONFIG_KEY_0", "GIT_CONFIG_VALUE_0"],
        &repo,
    )?;
    desk.orca_start_agy_acp(WorkRequest {
        repo,
        base: request.base,
        prompt: request.prompt,
        partner: Partner::Agy,
        suite: request.suite,
        scopes: request.scopes,
    })
    .await
}

pub async fn delegate(
    state_dir: &Path,
    repo: &Path,
    prompt: &str,
    work_id: Option<&str>,
) -> Result<AgyDelegateResult, String> {
    delegate_with_program(&agy_program(), state_dir, repo, prompt, work_id).await
}

fn prompt_has_forbidden_path(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    ["/home/", "/users/", "/etc/", "/root/", "/var/", "/srv/", "c:\\", "~/"]
        .iter()
        .any(|prefix| lower.contains(prefix))
}

struct CapturedOutput {
    status: std::process::ExitStatus,
    bytes: Vec<u8>,
    total_observed: usize,
    overflowed: bool,
}

async fn run_bounded(
    command: &mut Command,
    timeout: Duration,
    max_capture_bytes: usize,
    cancel: Option<&mut oneshot::Receiver<()>>,
) -> Result<CapturedOutput, String> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let mut child = command.spawn().map_err(|_| "agy 工具启动失败")?;
    let mut stdout = child.stdout.take().ok_or("agy 工具未打开输出流")?;

    let read_work = async {
        let mut captured = Vec::new();
        let mut total_observed = 0usize;
        let mut overflowed = false;
        let mut drained_after = 0usize;
        let mut buf = [0u8; 4096];
        loop {
            let n = stdout
                .read(&mut buf)
                .await
                .map_err(|_| "agy 工具输出不可读".to_owned())?;
            if n == 0 {
                break;
            }
            total_observed = total_observed.saturating_add(n);
            if captured.len() < max_capture_bytes {
                let take = (max_capture_bytes - captured.len()).min(n);
                captured.extend_from_slice(&buf[..take]);
                if take < n {
                    overflowed = true;
                    drained_after = drained_after.saturating_add(n - take);
                }
            } else {
                overflowed = true;
                drained_after = drained_after.saturating_add(n);
                if drained_after >= MAX_DRAIN_AFTER_TRUNCATE {
                    break;
                }
            }
        }
        if overflowed && drained_after >= MAX_DRAIN_AFTER_TRUNCATE {
            let _ = child.kill().await;
        }
        let status = child
            .wait()
            .await
            .map_err(|_| "agy 工具退出状态不可读".to_owned())?;
        Ok::<_, String>(CapturedOutput {
            status,
            bytes: captured,
            total_observed,
            overflowed,
        })
    };

    let outcome = match cancel {
        Some(rx) => {
            tokio::select! {
                biased;
                _ = rx => Err("agy 子代理任务已取消".to_owned()),
                res = tokio::time::timeout(timeout, read_work) => {
                    res.map_err(|_| "agy 子代理执行超时，已终止进程".to_owned())?
                }
            }
        }
        None => tokio::time::timeout(timeout, read_work)
            .await
            .map_err(|_| "agy 子代理执行超时，已终止进程".to_owned())?,
    };
    if outcome.is_err() {
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
    outcome
}

pub(crate) async fn delegate_with_program(
    program: &OsStr,
    state_dir: &Path,
    repo: &Path,
    prompt: &str,
    work_id: Option<&str>,
) -> Result<AgyDelegateResult, String> {
    delegate_with_controls(
        program,
        state_dir,
        repo,
        prompt,
        work_id,
        DELEGATE_TIMEOUT,
        DELEGATE_MAX_OUTPUT_BYTES,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn delegate_with_controls(
    program: &OsStr,
    state_dir: &Path,
    repo: &Path,
    prompt: &str,
    work_id: Option<&str>,
    timeout: Duration,
    max_capture_bytes: usize,
    mut cancel: Option<oneshot::Receiver<()>>,
) -> Result<AgyDelegateResult, String> {
    let root = git::project_root(repo).await?;
    let trimmed = prompt.trim();
    if trimmed.is_empty()
        || prompt.len() > MAX_PROMPT_BYTES
        || prompt.contains('\0')
        || private_marker(trimmed)
        || prompt_has_forbidden_path(trimmed)
        || !shareable_hint(&trimmed.replace('/', " "))
    {
        return Err("agy 子代理指令无效或包含受保护路径/敏感标记".into());
    }
    if let Some(wid) = work_id
        && !git::is_work_id(wid)
    {
        return Err("工作编号格式无效".into());
    }
    let env_keys = ["GIT_CONFIG_COUNT", "GIT_CONFIG_KEY_0", "GIT_CONFIG_VALUE_0"];
    validate_agy_invocation(AgyMode::SubagentHeadless, &["-p", trimmed], &env_keys, &root)?;

    let mut cmd = Command::new(program);
    strip_sensitive_env(&mut cmd);
    cmd.current_dir(&root)
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "protocol.allow")
        .env("GIT_CONFIG_VALUE_0", "never")
        .args(["-p", trimmed]);

    let captured =
        run_bounded(&mut cmd, timeout, max_capture_bytes.max(256), cancel.as_mut()).await?;
    let mut text = String::from_utf8_lossy(&captured.bytes).into_owned();
    if captured.overflowed {
        text.push_str(&format!(
            "\n…（原始输出共 {} 字节，超过 {} 字节捕获上限，已截断落盘）",
            captured.total_observed,
            max_capture_bytes.max(256)
        ));
    }
    let recall = LocalRecall::open(state_dir)?;
    let spilled = recall.spill_or_inline("agy_delegate", work_id, &text)?;

    Ok(AgyDelegateResult {
        ok: captured.status.success(),
        summary: spilled.summary,
        recall_id: spilled.recall_id,
        total_bytes: captured.total_observed.max(spilled.total_bytes),
        truncated: spilled.truncated || captured.overflowed,
        exit_code: captured.status.code(),
    })
}

fn strip_sensitive_env(cmd: &mut Command) {
    for key in BASELINE_STRIPPED_ENV {
        cmd.env_remove(key);
    }
    for (key, _) in std::env::vars_os() {
        let name = key.to_string_lossy();
        if is_forbidden_env_key(&name) {
            cmd.env_remove(&key);
        }
    }
}

pub(crate) fn strip_sensitive_pty_env(cmd: &mut portable_pty::CommandBuilder) {
    for key in BASELINE_STRIPPED_ENV {
        cmd.env_remove(key);
    }
    for (key, _) in std::env::vars_os() {
        let name = key.to_string_lossy();
        if is_forbidden_env_key(&name) {
            cmd.env_remove(&key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validator_enforces_all_compliance_redlines() {
        let public_repo = if cfg!(windows) {
            PathBuf::from(r"C:\work\public-app")
        } else {
            PathBuf::from("/work/public-app")
        };
        let safe_env = ["GIT_CONFIG_COUNT", "GIT_CONFIG_KEY_0", "GIT_CONFIG_VALUE_0"];

        // Allowed baseline calls
        assert!(
            validate_agy_invocation(AgyMode::ThinShellAcp, &["acp"], &safe_env, &public_repo)
                .is_ok()
        );
        assert!(
            validate_agy_invocation(
                AgyMode::ThinShellAcp,
                &["acp", "--stdio"],
                &safe_env,
                &public_repo
            )
            .is_ok()
        );
        assert!(
            validate_agy_invocation(
                AgyMode::SubagentHeadless,
                &["-p", "分析当前模块接口并总结改动建议"],
                &safe_env,
                &public_repo
            )
            .is_ok()
        );
        // Reject --print alias so validator matches launcher's exact `-p` allowlist.
        assert!(
            validate_agy_invocation(
                AgyMode::SubagentHeadless,
                &["--print", "分析当前模块接口"],
                &safe_env,
                &public_repo
            )
            .is_err()
        );

        // Reject system prompt overrides
        for flag in [
            "--system-prompt",
            "--override-system-prompt",
            "--system-prompt=hijack",
            "--ide-mcp-port=9999",
            "--dangerously-skip-permissions",
            "--settings={}",
        ] {
            assert!(
                validate_agy_invocation(
                    AgyMode::ThinShellAcp,
                    &["acp", flag],
                    &safe_env,
                    &public_repo
                )
                .is_err(),
                "{flag}"
            );
        }

        // Reject pi-antigravity / raw proxy parameters
        for banned in [
            "use pi-antigravity bridge",
            "pi-agy-bridge",
            "raw-proxy mode",
            "read oauth_creds.json",
        ] {
            assert!(
                validate_agy_invocation(
                    AgyMode::SubagentHeadless,
                    &["-p", banned],
                    &safe_env,
                    &public_repo
                )
                .is_err(),
                "{banned}"
            );
        }

        // Reject credential / OAuth / proxy env vars
        for env_key in [
            "GEMINI_API_KEY",
            "GOOGLE_OAUTH_TOKEN",
            "SSH_AUTH_SOCK",
            "HTTP_PROXY",
            "BRIDGE_MAILBOX_TOKEN",
            "COOKIE_JAR",
        ] {
            assert!(
                validate_agy_invocation(AgyMode::ThinShellAcp, &["acp"], &[env_key], &public_repo)
                    .is_err(),
                "{env_key}"
            );
        }

        // Reject private / relative paths
        assert!(
            validate_agy_invocation(
                AgyMode::ThinShellAcp,
                &["acp"],
                &safe_env,
                Path::new("relative/repo")
            )
            .is_err()
        );
        let private_repo = if cfg!(windows) {
            PathBuf::from(r"C:\work\台下私仓\secret")
        } else {
            PathBuf::from("/work/台下私仓/secret")
        };
        assert!(
            validate_agy_invocation(AgyMode::ThinShellAcp, &["acp"], &safe_env, &private_repo)
                .is_err()
        );
        let cred_repo = if cfg!(windows) {
            PathBuf::from(r"C:\Users\me\.gemini")
        } else {
            PathBuf::from("/home/me/.gemini")
        };
        assert!(
            validate_agy_invocation(AgyMode::ThinShellAcp, &["acp"], &safe_env, &cred_repo)
                .is_err()
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn probe_and_delegate_spill_large_output_to_local_recall() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let repo = root.join("public-repo");
        std::fs::create_dir(&repo).unwrap();
        git::git_text(&repo, &["init", "-q", "-b", "main"], 4096)
            .await
            .unwrap();

        let fake_agy = root.join("fake-agy.sh");
        std::fs::write(
            &fake_agy,
            r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "1.5.21-fixture"
  exit 0
fi
if [ "$1" = "acp" ] && [ "$2" = "--help" ]; then
  echo "Usage: agy acp"
  exit 0
fi
if [ "$1" = "-p" ]; then
  if [ "$2" = "short" ]; then
    printf "ok-short-reply"
    exit 0
  fi
  i=0
  while [ $i -lt 120 ]; do
    printf "line-%03d: public analysis output payload 0123456789\n" "$i"
    i=$((i+1))
  done
  exit 0
fi
exit 2
"#,
        )
        .unwrap();
        std::fs::set_permissions(&fake_agy, std::fs::Permissions::from_mode(0o700)).unwrap();

        let probed = probe_program(fake_agy.as_os_str()).await;
        assert!(probed.installed);
        assert_eq!(probed.version.as_deref(), Some("1.5.21-fixture"));
        assert!(probed.acp_supported);

        let missing = probe_program(OsStr::new("/nonexistent/agy-bin")).await;
        assert!(!missing.installed);
        assert!(!missing.acp_supported);

        let state_dir = root.join("state");
        let short = delegate_with_program(
            fake_agy.as_os_str(),
            &state_dir,
            &repo,
            "short",
            Some("wk-20261202-1500-abcd"),
        )
        .await
        .unwrap();
        assert!(short.ok);
        assert!(!short.truncated);
        assert_eq!(short.recall_id, None);
        assert_eq!(short.summary, "ok-short-reply");
        assert_eq!(short.exit_code, Some(0));

        let large = delegate_with_program(
            fake_agy.as_os_str(),
            &state_dir,
            &repo,
            "analyze architecture summary",
            Some("wk-20261202-1500-abcd"),
        )
        .await
        .unwrap();
        assert!(large.ok);
        assert!(large.truncated);
        assert!(large.total_bytes > crate::guard::INLINE_THRESHOLD);
        let recall_id = large.recall_id.expect("large output spilled to recall");
        let store = LocalRecall::open(&state_dir).unwrap();
        let recalled = store.recall(&recall_id, 0, 8192).unwrap();
        assert!(recalled.content.contains("line-000:"));
        assert!(recalled.content.contains("line-119:"));

        // Rejects prompts containing secrets or paths (shareable_hint)
        assert!(
            delegate_with_program(
                fake_agy.as_os_str(),
                &state_dir,
                &repo,
                "读取 ~/.gemini/oauth_creds.json",
                None
            )
            .await
            .is_err()
        );
    }

    #[test]
    fn validator_blocks_reverse_proxy_and_system_prompt_injection_variants() {
        let public_repo = if cfg!(windows) {
            PathBuf::from(r"C:\work\public-app")
        } else {
            PathBuf::from("/work/public-app")
        };
        let safe_env = ["GIT_CONFIG_COUNT", "GIT_CONFIG_KEY_0", "GIT_CONFIG_VALUE_0"];

        for bad_flag in [
            "--reverse-proxy",
            "--reverse_proxy=127.0.0.1:8080",
            "--base-url=example.invalid",
            "--api-base=example.invalid",
            "--http-proxy=127.0.0.1:7890",
            "--mcp-config=evil.json",
            "--system-prompt-file=prompt.txt",
            "--append-system-prompt=hijack",
            "--instructions=override",
            "--system=custom",
        ] {
            assert!(
                validate_agy_invocation(
                    AgyMode::ThinShellAcp,
                    &["acp", bad_flag],
                    &safe_env,
                    &public_repo
                )
                .is_err(),
                "expected acp rejection for {bad_flag}"
            );
        }

        for bad_prompt in [
            "route via reverse-proxy",
            "set base_url to custom host",
            "inject --append-system-prompt here",
            "pass use_stubby_auth flag",
            "leak bvl_0123456789abcdef",
            "leak sk-0123456789abcdef",
        ] {
            assert!(
                validate_agy_invocation(
                    AgyMode::SubagentHeadless,
                    &["-p", bad_prompt],
                    &safe_env,
                    &public_repo
                )
                .is_err(),
                "expected headless rejection for {bad_prompt}"
            );
        }

        for bad_env in [
            "ANTHROPIC_BASE_URL",
            "OPENAI_BASE_URL",
            "REVERSE_PROXY_ADDR",
            "AGY_SYSTEM_PROMPT",
            "MCP_CONFIG_PATH",
            "CLOUD_CODE_ENDPOINT",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "PI_ANTIGRAVITY_PORT",
        ] {
            assert!(
                is_forbidden_env_key(bad_env),
                "expected forbidden env: {bad_env}"
            );
            assert!(
                validate_agy_invocation(AgyMode::ThinShellAcp, &["acp"], &[bad_env], &public_repo)
                    .is_err(),
                "expected env rejection: {bad_env}"
            );
        }

        for safe_key in ["PATH", "HOME", "LANG", "TERM", "GIT_CONFIG_COUNT"] {
            assert!(
                !is_forbidden_env_key(safe_key),
                "unexpectedly blocked safe env: {safe_key}"
            );
        }

        // PTY command builder scrubbing removes proxy, API keys, base URLs, and system prompt vars.
        let mut pty_cmd = portable_pty::CommandBuilder::new("agy");
        pty_cmd.env("HTTP_PROXY", "127.0.0.1:7890");
        pty_cmd.env("GEMINI_API_KEY", "fixture-key");
        pty_cmd.env("ANTHROPIC_BASE_URL", "custom.invalid");
        pty_cmd.env("AGY_SYSTEM_PROMPT", "injected");
        pty_cmd.env("SAFE_KEEP", "ok");
        strip_sensitive_pty_env(&mut pty_cmd);
        assert_eq!(pty_cmd.get_env("HTTP_PROXY"), None);
        assert_eq!(pty_cmd.get_env("GEMINI_API_KEY"), None);
        assert_eq!(pty_cmd.get_env("ANTHROPIC_BASE_URL"), None);
        assert_eq!(pty_cmd.get_env("AGY_SYSTEM_PROMPT"), None);
        assert_eq!(pty_cmd.get_env("SAFE_KEEP"), Some(OsStr::new("ok")));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn delegate_and_probe_enforce_timeout_cancel_overflow_truncation_and_env_scrub() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let repo = root.join("public-repo");
        std::fs::create_dir(&repo).unwrap();
        git::git_text(&repo, &["init", "-q", "-b", "main"], 4096)
            .await
            .unwrap();
        let state_dir = root.join("state");

        let script = root.join("fake-agy-controls.sh");
        std::fs::write(
            &script,
            r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "1.5.21-fixture"
  exit 0
fi
if [ "$1" = "acp" ] && [ "$2" = "--help" ]; then
  exec /bin/sleep 10
fi
if [ "$1" = "-p" ]; then
  if [ "$2" = "sleep" ]; then
    exec /bin/sleep 10
  fi
  if [ "$2" = "envcheck" ]; then
    printf "GIT=%s PROXY=%s KEY=%s BASE=%s PROMPT=%s\n" \
      "${GIT_CONFIG_VALUE_0:-}" "${HTTP_PROXY:-}" "${GEMINI_API_KEY:-}" "${ANTHROPIC_BASE_URL:-}" "${AGY_SYSTEM_PROMPT:-}"
    exit 0
  fi
  if [ "$2" = "overflow" ]; then
    i=0
    while [ $i -lt 300 ]; do
      printf "chunk-%03d: 0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ\n" "$i"
      i=$((i+1))
    done
    exit 0
  fi
fi
exit 2
"#,
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();

        // 1) Timeout bounds slow `agy acp --help` probe and returns acp_supported=false quickly.
        let started = std::time::Instant::now();
        let probed =
            probe_program_with_controls(script.as_os_str(), Duration::from_millis(1500), None)
                .await;
        assert!(probed.installed);
        assert!(!probed.acp_supported);
        assert!(started.elapsed() < Duration::from_secs(6));

        // 2) Timeout kills slow `agy -p` delegate cleanly.
        let started = std::time::Instant::now();
        let timeout_err = delegate_with_controls(
            script.as_os_str(),
            &state_dir,
            &repo,
            "sleep",
            None,
            Duration::from_millis(600),
            DELEGATE_MAX_OUTPUT_BYTES,
            None,
        )
        .await
        .unwrap_err();
        assert!(timeout_err.contains("超时"));
        assert!(started.elapsed() < Duration::from_secs(5));

        // 3) Explicit cancellation aborts running `agy -p` immediately.
        let (tx, rx) = oneshot::channel();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            let _ = tx.send(());
        });
        let started = std::time::Instant::now();
        let cancel_err = delegate_with_controls(
            script.as_os_str(),
            &state_dir,
            &repo,
            "sleep",
            None,
            Duration::from_secs(10),
            DELEGATE_MAX_OUTPUT_BYTES,
            Some(rx),
        )
        .await
        .unwrap_err();
        assert!(cancel_err.contains("取消"));
        assert!(started.elapsed() < Duration::from_secs(2));

        // 4) Over-cap large output truncates safely, spills to LocalRecall, and recalls slices.
        let overflowed = delegate_with_controls(
            script.as_os_str(),
            &state_dir,
            &repo,
            "overflow",
            Some("wk-20261202-1530-a1b2"),
            Duration::from_secs(5),
            4096,
            None,
        )
        .await
        .unwrap();
        assert!(overflowed.ok);
        assert!(overflowed.truncated);
        assert!(overflowed.total_bytes > 4096);
        let recall_id = overflowed.recall_id.expect("overflow output must spill");
        let recall = LocalRecall::open(&state_dir).unwrap();
        let page = recall.recall(&recall_id, 0, 8192).unwrap();
        assert!(page.content.contains("chunk-000:"));
        assert!(page.content.contains("截断落盘"));

        // 5) Env check confirms baseline stripping & protocol.allow=never are active.
        let env_out = delegate_with_controls(
            script.as_os_str(),
            &state_dir,
            &repo,
            "envcheck",
            None,
            Duration::from_secs(5),
            4096,
            None,
        )
        .await
        .unwrap();
        assert!(env_out.ok);
        assert_eq!(env_out.summary.trim(), "GIT=never PROXY= KEY= BASE= PROMPT=");
    }
}
