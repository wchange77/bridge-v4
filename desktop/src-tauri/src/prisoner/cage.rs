use crate::{
    egress::{self, Egress},
    process::capture,
};
use portable_pty::CommandBuilder;
use serde::Serialize;
use serde_json::Value;
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::process::Command;

pub const UPDATE_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

#[derive(Clone)]
pub struct Cage {
    program: OsString,
}

#[derive(Clone, Serialize)]
pub struct CageInfo {
    pub available: bool,
    pub update: Option<String>,
}

pub struct CageProbe {
    pub version: String,
    pub running: bool,
    pub update: Option<String>,
}

impl Cage {
    pub fn discover() -> Self {
        let explicit = std::env::var_os("BRIDGE_CAGE_CLI")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute() && path.is_file() && !crate::git::private_path(path));
        #[cfg(target_os = "linux")]
        let installed = Some(PathBuf::from("/usr/bin/claude-cage"));
        #[cfg(target_os = "macos")]
        let installed = Some(PathBuf::from(
            "/Applications/Cage.app/Contents/Resources/cage",
        ));
        #[cfg(windows)]
        let installed = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .map(|dir| dir.join(r"Programs\Cage\resources\cage.exe"));
        let program = explicit
            .or_else(|| installed.filter(|path| path.is_file()))
            .map(PathBuf::into_os_string)
            .unwrap_or_else(|| OsString::from("cage"));
        Self { program }
    }

    async fn run(&self, args: &[&str], timeout: u64, limit: usize) -> Result<Vec<u8>, String> {
        let (status, output) = capture(
            Command::new(&self.program).args(args),
            Duration::from_secs(timeout),
            limit,
        )
        .await
        .map_err(|_| "Cage 命令未完成")?;
        if !status.success() {
            return Err("Cage 拒绝操作，请在独立 Cage 工作台查看状态".into());
        }
        Ok(output)
    }

    async fn agent(&self, operation: &str) -> Result<Value, String> {
        let output = self
            .run(&["agent", "call", operation], 12, 512 * 1024)
            .await?;
        let payload: Value =
            serde_json::from_slice(&output).map_err(|_| "Cage Agent 协议不兼容")?;
        payload
            .get("data")
            .cloned()
            .ok_or_else(|| "Cage Agent 响应缺失".into())
    }

    pub async fn prepare(&self) -> Result<(), String> {
        self.run(&["version", "--min", "0.2.3"], 5, 2048).await?;
        self.run(&["agent", "capabilities"], 5, 1024 * 1024).await?;
        self.run(&["start"], 240, 32 * 1024).await?;
        self.single_account().await
    }

    async fn single_account(&self) -> Result<(), String> {
        let roster = self.agent("claude-accounts.get").await?;
        let accounts = roster
            .get("accounts")
            .and_then(Value::as_array)
            .ok_or("无法核对 Cage 账户数量")?;
        if accounts.len() != 1 || accounts[0].get("enabled").and_then(Value::as_bool) != Some(true)
        {
            return Err("个人订阅要求 Cage 只登记一个已启用账号".into());
        }
        Ok(())
    }

    pub async fn observed(&self) -> Option<Egress> {
        // The CLI's transport check alone does not prove the guest route.
        let check = self.run(&["check"], 9, 8192);
        let sample = self.run(
            &[
                "run",
                "--workdir",
                "/tmp",
                "--",
                "curl",
                "--noproxy",
                "",
                "-fsS",
                "--max-time",
                "7",
                egress::PROBE_URL,
            ],
            10,
            8192,
        );
        let ((), (), (), output) = tokio::try_join!(
            async { self.run(&["status"], 5, 8192).await.map(|_| ()) },
            async { self.single_account().await },
            async { check.await.map(|_| ()) },
            sample,
        )
        .ok()?;
        if self
            .agent("status")
            .await
            .ok()?
            .get("network_open")?
            .as_bool()
            != Some(true)
        {
            return None;
        }
        egress::decode(&output)
    }

    pub fn claude(&self, dir: &Path, prompt: &str) -> CommandBuilder {
        let mut command = CommandBuilder::new(&self.program);
        command.cwd(dir);
        command.arg("claude");
        if !prompt.is_empty() {
            command.args(["--", prompt]);
        }
        command
    }

    pub async fn stop(&self) -> Result<(), String> {
        if self.stopped().await {
            return Ok(());
        }
        let _ = self
            .run(
                &["agent", "call", "network.pause", "--wait", "5s"],
                7,
                16 * 1024,
            )
            .await;
        self.run(&["stop"], 45, 16 * 1024).await?;
        if !self.stopped().await {
            return Err("Cage 未报告已停机".into());
        }
        Ok(())
    }

    async fn stopped(&self) -> bool {
        self.run(&["status"], 5, 8192)
            .await
            .is_ok_and(|output| status_running(&String::from_utf8_lossy(&output)) == Some(false))
    }

    pub async fn read_only_probe(&self) -> Result<CageProbe, String> {
        let (version, status, update) = tokio::try_join!(
            self.run(&["version"], 5, 2048),
            self.run(&["status"], 5, 8192),
            self.run(&["update", "--check"], 30, 8192),
        )?;
        let version = std::str::from_utf8(&version)
            .map_err(|_| "Cage 版本输出无效")?
            .trim();
        if !version_number(version) {
            return Err("Cage 版本输出无效".into());
        }
        let running =
            status_running(&String::from_utf8_lossy(&status)).ok_or("Cage 状态输出无效")?;
        let text = String::from_utf8_lossy(&update);
        let update = update_available(&text);
        if update.is_none() && !text.trim_end().ends_with("已是当前更新通道的最新版本。")
        {
            return Err("Cage 更新检查输出无效".into());
        }
        Ok(CageProbe {
            version: version.into(),
            running,
            update,
        })
    }

    pub async fn info(&self) -> CageInfo {
        if self
            .run(&["version", "--min", "0.2.3"], 5, 2048)
            .await
            .is_err()
        {
            return CageInfo {
                available: false,
                update: None,
            };
        }
        let update = self
            .run(&["update", "--check"], 30, 8192)
            .await
            .ok()
            .and_then(|out| update_available(&String::from_utf8_lossy(&out)));
        CageInfo {
            available: true,
            update,
        }
    }

    pub async fn upgrade(&self, displayed: &str) -> Result<(), String> {
        let info = self.info().await;
        if info.update.as_deref() != Some(displayed) {
            return Err("Cage 可用版本已变化，请重新确认".into());
        }
        self.run(&["update", "--yes"], 600, 32 * 1024)
            .await
            .map(|_| ())
    }
}

fn status_running(text: &str) -> Option<bool> {
    match text.lines().next()?.trim().trim_end_matches('。') {
        "Cage 后台服务正在运行" => Some(true),
        "Cage 后台服务未运行"
        | "Cage 后台服务未在运行"
        | "Cage 后台服务没有运行"
        | "Cage 后台服务已停止" => Some(false),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PrePart {
    Numeric(u64),
    Alpha(String),
}

impl Ord for PrePart {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        match (self, other) {
            (Self::Numeric(a), Self::Numeric(b)) => a.cmp(b),
            (Self::Numeric(_), Self::Alpha(_)) => std::cmp::Ordering::Less,
            (Self::Alpha(_), Self::Numeric(_)) => std::cmp::Ordering::Greater,
            (Self::Alpha(a), Self::Alpha(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PrePart {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Clone, Debug, Eq)]
struct SemVer {
    major: u64,
    minor: u64,
    patch: u64,
    prerelease: Vec<PrePart>,
}

impl PartialEq for SemVer {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == std::cmp::Ordering::Equal
    }
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (self.prerelease.is_empty(), other.prerelease.is_empty()) {
                (true, true) => std::cmp::Ordering::Equal,
                (true, false) => std::cmp::Ordering::Greater,
                (false, true) => std::cmp::Ordering::Less,
                (false, false) => self.prerelease.cmp(&other.prerelease),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl SemVer {
    fn parse(version: &str) -> Option<Self> {
        if version.is_empty()
            || version.len() > 40
            || !version
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
        {
            return None;
        }
        let (without_build, build) = match version.split_once('+') {
            Some((head, meta)) => (head, Some(meta)),
            None => (version, None),
        };
        if let Some(meta) = build
            && (meta.is_empty()
                || meta.contains('+')
                || meta.split('.').any(|part| {
                    part.is_empty()
                        || !part
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                }))
        {
            return None;
        }
        let (core, pre_raw) = match without_build.split_once('-') {
            Some((head, pre)) => (head, Some(pre)),
            None => (without_build, None),
        };
        let mut core_parts = core.split('.');
        let parse_core = |part: Option<&str>| -> Option<u64> {
            let part = part?;
            if part.is_empty()
                || (part.len() > 1 && part.starts_with('0'))
                || !part.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            part.parse::<u64>().ok()
        };
        let major = parse_core(core_parts.next())?;
        let minor = parse_core(core_parts.next())?;
        let patch = parse_core(core_parts.next())?;
        if core_parts.next().is_some() {
            return None;
        }
        let mut prerelease = Vec::new();
        if let Some(pre) = pre_raw {
            if pre.is_empty() {
                return None;
            }
            for part in pre.split('.') {
                if part.is_empty()
                    || !part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                {
                    return None;
                }
                if part.bytes().all(|b| b.is_ascii_digit()) {
                    if part.len() > 1 && part.starts_with('0') {
                        return None;
                    }
                    prerelease.push(PrePart::Numeric(part.parse::<u64>().ok()?));
                } else {
                    prerelease.push(PrePart::Alpha(part.to_owned()));
                }
            }
        }
        Some(Self {
            major,
            minor,
            patch,
            prerelease,
        })
    }
}

fn version_number(version: &str) -> bool {
    SemVer::parse(version).is_some()
}

fn update_available(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.contains('\n') || trimmed.contains('\r') {
        return None;
    }
    let (prefix, raw_target) = trimmed.split_once(" 可升级到 ")?;
    let target_str = raw_target.trim().trim_end_matches('。');
    let target = SemVer::parse(target_str)?;
    if let Some(current_raw) = prefix.trim().strip_prefix("Cage ") {
        let current = SemVer::parse(current_raw.trim())?;
        if target <= current {
            return None;
        }
    }
    Some(target_str.to_owned())
}

#[cfg(test)]
mod tests {
    #[test]
    fn status_parser_ignores_detail_lines_and_requires_a_known_banner() {
        use super::status_running;
        assert_eq!(
            status_running("Cage 后台服务正在运行。\nfixture details"),
            Some(true)
        );
        assert_eq!(status_running("Cage 后台服务未在运行。"), Some(false));
        assert_eq!(status_running("Cage 日志说后台在运行。"), None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn read_only_probe_has_a_bounded_process_timeout() {
        use tokio::process::Command;
        let mut command = Command::new(if cfg!(target_os = "macos") {
            "/bin/sleep"
        } else {
            "/usr/bin/sleep"
        });
        command.arg("2");
        let time = std::time::Instant::now();
        let error =
            crate::process::capture(&mut command, std::time::Duration::from_millis(50), 256)
                .await
                .unwrap_err();
        assert!(error.contains("超时"));
        assert!(time.elapsed() < std::time::Duration::from_secs(2));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    #[ignore = "read-only check of the installed /usr/bin/claude-cage"]
    async fn real_cage_read_only() {
        let cage = super::Cage {
            program: "/usr/bin/claude-cage".into(),
        };
        let before = cage.run(&["status"], 5, 8192).await.unwrap();
        let start = std::time::Instant::now();
        let got = cage.read_only_probe().await.unwrap();
        let after = cage.run(&["status"], 5, 8192).await.unwrap();
        assert_eq!(
            super::status_running(&String::from_utf8_lossy(&before)),
            Some(got.running)
        );
        assert_eq!(
            super::status_running(&String::from_utf8_lossy(&after)),
            Some(got.running)
        );
        println!(
            "Cage version={}, running={}, update={}, elapsed_ms={}",
            got.version,
            got.running,
            got.update.as_deref().unwrap_or("up-to-date"),
            start.elapsed().as_millis()
        );
    }

    #[test]
    fn update_notice_accepts_only_available_versions() {
        assert_eq!(
            super::update_available("Cage 0.2.3 可升级到 0.2.4。\n").as_deref(),
            Some("0.2.4")
        );
        assert_eq!(
            super::update_available("Cage 0.2.3 已是当前更新通道的最新版本。"),
            None
        );
        assert_eq!(
            super::update_available("Cage 0.2.3 可升级到 /tmp/evil"),
            None
        );
    }

    #[test]
    fn update_check_enforces_strict_semver_precedence_and_rejects_edge_cases() {
        use super::{update_available, version_number};

        // Valid upgrades (numeric precedence, prerelease -> release, prerelease numeric order)
        for (line, expected) in [
            ("Cage 0.2.3 可升级到 0.2.10。\n", "0.2.10"),
            ("Cage 0.9.9 可升级到 0.10.0。", "0.10.0"),
            ("Cage 0.2.4-rc.1 可升级到 0.2.4。", "0.2.4"),
            ("Cage 0.2.4-rc.2 可升级到 0.2.4-rc.10。", "0.2.4-rc.10"),
            ("Cage 0.2.4-alpha.1 可升级到 0.2.4-beta.1。", "0.2.4-beta.1"),
            ("Cage 0.2.4-1 可升级到 0.2.4-alpha。", "0.2.4-alpha"),
            ("Cage 0.2.3 可升级到 0.2.4+arm64.20261203。", "0.2.4+arm64.20261203"),
        ] {
            assert_eq!(
                update_available(line).as_deref(),
                Some(expected),
                "expected upgrade for {line:?}"
            );
        }

        // Same version, build-metadata-only delta, and downgrades must not trigger an upgrade.
        for non_upgrade in [
            "Cage 0.2.4 可升级到 0.2.4。",
            "Cage 0.2.4 可升级到 0.2.3。",
            "Cage 0.2.4 可升级到 0.2.4-rc.1。",
            "Cage 0.2.4-rc.10 可升级到 0.2.4-rc.2。",
            "Cage 0.2.4+build.1 可升级到 0.2.4+build.2。",
            "Cage 0.2.3 可升级到 0.2.4。\nextra-injected-line",
            "Cage badver 可升级到 0.2.4。",
        ] {
            assert_eq!(
                update_available(non_upgrade),
                None,
                "expected None for {non_upgrade:?}"
            );
        }

        // Malformed SemVer strings rejected
        for invalid in [
            "",
            "v0.2.4",
            "0.2",
            "0.2.4.1",
            "01.2.4",
            "0.02.4",
            "0.2.04",
            "0.2.4-",
            "0.2.4-rc..1",
            "0.2.4-.rc1",
            "0.2.4-rc1.",
            "0.2.4-01",
            "0.2.4+",
            "0.2.4+a..b",
            "0.2.4+a+b",
            "0.2.4;rm -rf /",
            "0.2.4-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        ] {
            assert!(!version_number(invalid), "expected invalid semver: {invalid}");
        }
    }
}
