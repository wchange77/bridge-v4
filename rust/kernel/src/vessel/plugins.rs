//! 自研常驻插件审批、二进制哈希校验、常驻进程看护、回环反向代理与运行时令牌管理。
//!
//! 安全红线：
//! - 插件二进制固定位于 `<state>/plugins/<id>/<entrypoint>`；
//! - Unix 逐级 `openat(O_NOFOLLOW | O_DIRECTORY)` 校验同属主（`geteuid()`）且无组/其他写权限（`mode & 0o022 == 0`）、普通单硬链文件、<= 128 MiB、SHA-256 精确匹配；
//! - 启动/重启前边校验 SHA-256 边写入宿主独占 `0700` 私有执行副本 `<state>/plugin-exec/<id>/gen-<gen>-<hex>.bin`，仅从该已验副本 `Command::spawn`（消除 TOCTOU 替换窗口）；
//! - 子进程启动 `env_clear()` 仅注入最小安全环境变量，Unix 独立进程组（`process_group(0)`）并在停止/撤销/超时中止时清理整组进程；仅当具备 `dispatch_subtasks` 能力时注入内存态 `bvp_` 运行时令牌；
//! - 反向代理目标硬编码 `127.0.0.1:<assigned_port>`（防 SSRF），先做严格 `%XX` 与解码路径穿越校验，过滤 Cookie/Authorization/Set-Cookie，拒绝 1xx，204/304 不附 Content-Length，响应强制 `nosniff`、`no-store` 与严格 CSP。

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock, RwLockReadGuard};
use std::time::{Duration, Instant};

use axum::body::{Body, to_bytes};
use axum::response::Response;
use http::{HeaderValue, Method, StatusCode};
use http_body_util::BodyExt;
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use rusqlite::{Connection, OptionalExtension, params, params_from_iter};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::watch;
use vessel_intel::Privacy;

use crate::members::registry::valid_project;
use crate::{kitcall, platform, pow, sign};
use super::{db, intel_bridge::other_project_labels, paths::sensitive_component};

const MAX_BINARY_BYTES: u64 = 128 * 1024 * 1024;
const MAX_PLUGINS: i64 = 64;
/// 常驻插件受控回环高端口段（严格避开 Linux `ip_local_port_range` 32768-60999 与常见敏感端口）。
pub(crate) const DEFAULT_PLUGIN_PORT_MIN: u16 = 61100;
pub(crate) const DEFAULT_PLUGIN_PORT_MAX: u16 = 61199;
const MIN_CONTROLLED_PLUGIN_PORT: u16 = 20000;
const PROXY_MAX_REQ_BYTES: usize = 128 * 1024;
const PROXY_MAX_RESP_BYTES: usize = 2 * 1024 * 1024;
const PROXY_TIMEOUT: Duration = Duration::from_secs(15);
const HEALTH_POLL_INTERVAL: Duration = Duration::from_millis(80);
const HEALTH_STARTUP_TIMEOUT: Duration = Duration::from_secs(10);
const HEALTH_PERIODIC_INTERVAL: Duration = Duration::from_secs(30);
const STARTUP_WAIT_BUDGET: Duration = Duration::from_secs(3);
const FAST_CRASH_WINDOW: Duration = Duration::from_secs(60);
const FAST_CRASH_LIMIT: usize = 5;
const MAX_PORT_REALLOC_RETRIES: u32 = 3;
const MAX_BUSY_EXEC_RETRIES: u32 = 3;
const DISPATCH_RATE_WINDOW: Duration = Duration::from_secs(60);
const DISPATCH_RATE_LIMIT: usize = 20;

const RESERVED_IDS: &[&str] = &[
    "weekly", "daily", "radar", "chat", "knowledge", "cards", "core", "pod", "files",
];

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS vessel_plugins (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    version TEXT NOT NULL,
    description TEXT NOT NULL,
    author TEXT NOT NULL,
    entrypoint TEXT NOT NULL,
    sha256 TEXT NOT NULL,
    capabilities TEXT NOT NULL,
    projects TEXT NOT NULL,
    resident INTEGER NOT NULL CHECK(resident IN (0,1)),
    status TEXT NOT NULL CHECK(status IN ('pending','approved','running','stopped','crashed','rejected','revoked')),
    approved_by TEXT,
    approved_at INTEGER,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS vessel_plugin_dispatches (
    id TEXT PRIMARY KEY,
    plugin_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    work_id TEXT NOT NULL,
    goal TEXT NOT NULL,
    to_member TEXT NOT NULL,
    dispatched_by TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS vessel_plugin_dispatches_recent ON vessel_plugin_dispatches(created_at DESC, id DESC);
";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PluginStatus {
    Pending,
    Approved,
    Running,
    Stopped,
    Crashed,
    Rejected,
    Revoked,
}

impl PluginStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Running => "running",
            Self::Stopped => "stopped",
            Self::Crashed => "crashed",
            Self::Rejected => "rejected",
            Self::Revoked => "revoked",
        }
    }

    pub(crate) fn parse(s: &str) -> Option<Self> {
        match s {
            "pending" => Some(Self::Pending),
            "approved" => Some(Self::Approved),
            "running" => Some(Self::Running),
            "stopped" => Some(Self::Stopped),
            "crashed" => Some(Self::Crashed),
            "rejected" => Some(Self::Rejected),
            "revoked" => Some(Self::Revoked),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Capability {
    UiPanel,
    ProjectRead,
    DispatchSubtasks,
    WeeklyContrib,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PluginError {
    Invalid(String),
    Forbidden(String),
    NotFound(String),
    Conflict(String),
    Limit(String),
    BadGateway(String),
    TimedOut(String),
    Unavailable(String),
}

impl PluginError {
    pub(crate) fn status_and_message(&self) -> (u16, &str) {
        match self {
            Self::Invalid(m) => (400, m),
            Self::Forbidden(m) => (403, m),
            Self::NotFound(m) => (404, m),
            Self::Conflict(m) => (409, m),
            Self::Limit(m) => (413, m),
            Self::BadGateway(m) => (502, m),
            Self::TimedOut(m) => (504, m),
            Self::Unavailable(m) => (503, m),
        }
    }
}

impl From<rusqlite::Error> for PluginError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Unavailable(format!("插件数据库错误：{e}"))
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SubmitDraft {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) version: String,
    #[serde(default)]
    pub(crate) description: String,
    pub(crate) entrypoint: String,
    pub(crate) sha256: String,
    #[serde(default)]
    pub(crate) capabilities: Vec<Capability>,
    #[serde(default)]
    pub(crate) projects: Vec<String>,
    #[serde(default)]
    pub(crate) resident: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct PluginRecord {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) description: String,
    pub(crate) author: String,
    pub(crate) entrypoint: String,
    pub(crate) sha256: String,
    pub(crate) capabilities: Vec<Capability>,
    pub(crate) projects: Vec<String>,
    pub(crate) resident: bool,
    pub(crate) status: PluginStatus,
    pub(crate) approved_by: Option<String>,
    pub(crate) approved_at: Option<i64>,
    pub(crate) created_at: i64,
    pub(crate) updated_at: i64,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct PluginView {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) description: String,
    pub(crate) author: String,
    pub(crate) entrypoint: String,
    pub(crate) sha256: String,
    pub(crate) capabilities: Vec<Capability>,
    pub(crate) projects: Vec<String>,
    pub(crate) resident: bool,
    pub(crate) status: PluginStatus,
    pub(crate) approved_by: Option<String>,
    pub(crate) approved_at: Option<i64>,
    pub(crate) pid: Option<u32>,
    pub(crate) restarts: u32,
    pub(crate) last_error: Option<String>,
    pub(crate) created_at: i64,
    pub(crate) updated_at: i64,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct DispatchRecord {
    pub(crate) id: String,
    pub(crate) plugin_id: String,
    pub(crate) project_id: String,
    pub(crate) work_id: String,
    pub(crate) goal: String,
    pub(crate) to_member: String,
    pub(crate) dispatched_by: String,
    pub(crate) created_at: i64,
}

#[derive(Clone, Debug)]
pub(crate) struct RunningPluginGrant {
    pub(crate) plugin_id: String,
    pub(crate) generation: u64,
    pub(crate) capabilities: Vec<Capability>,
    pub(crate) projects: Vec<String>,
    pub(crate) approved_by: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StartupState {
    Starting,
    Running,
    Failed,
}

#[derive(Clone, Debug)]
struct RuntimeSlot {
    generation: u64,
    port: Option<u16>,
    pid: Option<u32>,
    restarts: u32,
    last_error: Option<String>,
    token: Option<String>,
    capabilities: Vec<Capability>,
    projects: Vec<String>,
    approved_by: String,
    healthy: bool,
}

struct SupervisedTask {
    stop_tx: watch::Sender<bool>,
    handle: tokio::task::JoinHandle<()>,
}

/// 已验 SHA-256 的私有执行副本；退出时自动删除，消除 verify→spawn TOCTOU。
struct StagedBinary(PathBuf);

impl StagedBinary {
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for StagedBinary {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// 保证任务被 `abort()` 时也立即清理 Unix 进程组，不留孤儿子孙进程。
struct ChildGroupGuard(Option<u32>);

impl ChildGroupGuard {
    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for ChildGroupGuard {
    fn drop(&mut self) {
        if let Some(pid) = self.0.take() {
            force_kill_pgid(pid);
        }
    }
}

#[cfg(unix)]
fn send_signal_pgid(pid: u32, sig: libc::c_int) {
    if pid > 0 && pid <= i32::MAX as u32 {
        // SAFETY: `pid` is a process group leader created via `process_group(0)`.
        unsafe {
            let _ = libc::killpg(pid as libc::pid_t, sig);
        }
    }
}

#[cfg(unix)]
fn force_kill_pgid(pid: u32) {
    send_signal_pgid(pid, libc::SIGKILL);
}

#[cfg(not(unix))]
fn force_kill_pgid(_pid: u32) {}

async fn kill_child_group(child: &mut tokio::process::Child, guard: &mut ChildGroupGuard) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        send_signal_pgid(pid, libc::SIGTERM);
        if tokio::time::timeout(Duration::from_millis(500), child.wait()).await.is_ok() {
            guard.disarm();
            return;
        }
        send_signal_pgid(pid, libc::SIGKILL);
    }
    let _ = child.start_kill();
    let _ = tokio::time::timeout(Duration::from_secs(3), child.wait()).await;
    guard.disarm();
}

pub(crate) struct PluginManager {
    db: PathBuf,
    state: PathBuf,
    vessel_url: String,
    bind_ips: Vec<IpAddr>,
    port_min: u16,
    port_max: u16,
    next_port: AtomicUsize,
    privacy: Privacy,
    client: Client<HttpConnector, Body>,
    next_gen: AtomicU64,
    runtime: Arc<Mutex<HashMap<String, RuntimeSlot>>>,
    dispatch_window: Arc<Mutex<HashMap<String, VecDeque<Instant>>>>,
    dispatch_gate: Arc<RwLock<()>>,
    tasks: Arc<tokio::sync::Mutex<HashMap<String, SupervisedTask>>>,
    lifecycle: Arc<tokio::sync::Mutex<()>>,
    #[cfg(test)]
    after_port_probe: Arc<Mutex<Option<Box<dyn FnMut(u16) + Send>>>>,
}

fn parse_env_port_range(raw: &str) -> Result<(u16, u16), String> {
    let trimmed = raw.trim();
    let (a, b) = trimmed
        .split_once('-')
        .filter(|(_, rest)| !rest.contains('-'))
        .ok_or_else(|| "VESSEL_PLUGIN_PORT_RANGE 须为 MIN-MAX 格式（例如 61100-61199）".to_owned())?;
    let min = a
        .trim()
        .parse::<u16>()
        .map_err(|_| "VESSEL_PLUGIN_PORT_RANGE 起始端口无效".to_owned())?;
    let max = b
        .trim()
        .parse::<u16>()
        .map_err(|_| "VESSEL_PLUGIN_PORT_RANGE 结束端口无效".to_owned())?;
    validate_port_range(min, max).map_err(|e| e.status_and_message().1.to_owned())?;
    Ok((min, max))
}

pub(crate) fn parse_plugin_port_range(cfg: &crate::config::Config) -> Result<(u16, u16), String> {
    parse_plugin_port_range_with(cfg, |key| std::env::var(key).ok())
}

pub(crate) fn parse_plugin_port_range_with<F>(
    cfg: &crate::config::Config,
    mut env: F,
) -> Result<(u16, u16), String>
where
    F: FnMut(&str) -> Option<String>,
{
    let locked = match env("VESSEL_PLUGIN_PORT_RANGE") {
        Some(raw) if !raw.trim().is_empty() => Some(parse_env_port_range(&raw)?),
        _ => None,
    };
    let configured = match cfg.get("vessel_plugin_port_range") {
        None | Some(Value::Null) => None,
        Some(raw) => {
            let Some(items) = raw.as_array().filter(|a| a.len() == 2) else {
                return Err("vessel_plugin_port_range 须为两元数组 [min, max]".into());
            };
            let min = items[0]
                .as_u64()
                .and_then(|v| u16::try_from(v).ok())
                .ok_or_else(|| "vessel_plugin_port_range 起始端口无效".to_owned())?;
            let max = items[1]
                .as_u64()
                .and_then(|v| u16::try_from(v).ok())
                .ok_or_else(|| "vessel_plugin_port_range 结束端口无效".to_owned())?;
            validate_port_range(min, max).map_err(|e| e.status_and_message().1.to_owned())?;
            Some((min, max))
        }
    };
    if let Some(fixed) = locked {
        if let Some(got) = configured
            && got != fixed
        {
            return Err(format!(
                "B 档已通过 VESSEL_PLUGIN_PORT_RANGE 固定常驻插件端口段为 {}-{}，拒绝 config.json 中不一致的 vessel_plugin_port_range（{}-{}）",
                fixed.0, fixed.1, got.0, got.1
            ));
        }
        return Ok(fixed);
    }
    Ok(configured.unwrap_or((DEFAULT_PLUGIN_PORT_MIN, DEFAULT_PLUGIN_PORT_MAX)))
}

fn validate_port_range(min: u16, max: u16) -> Result<(), PluginError> {
    if min < MIN_CONTROLLED_PLUGIN_PORT || min > max {
        return Err(PluginError::Invalid(format!(
            "插件回环端口段须满足 {MIN_CONTROLLED_PLUGIN_PORT} <= min <= max <= 65535"
        )));
    }
    Ok(())
}

pub(crate) fn initialize(db_path: &Path) -> rusqlite::Result<()> {
    db::initialize_schema(db_path, SCHEMA)
}

pub(crate) fn valid_plugin_id(id: &str) -> bool {
    let b = id.as_bytes();
    if !(2..=40).contains(&b.len()) || !b[0].is_ascii_lowercase() {
        return false;
    }
    if !b[1..].iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(*c, b'_' | b'-')) {
        return false;
    }
    !RESERVED_IDS.contains(&id) && !sensitive_component(id)
}

pub(crate) fn valid_entrypoint(ep: &str) -> bool {
    if ep.is_empty() || ep.len() > 240 || ep.starts_with('/') || ep.ends_with('/') || ep.contains('\\') {
        return false;
    }
    if ep.chars().any(char::is_control) {
        return false;
    }
    ep.split('/').all(|seg| !seg.is_empty() && !matches!(seg, "." | "..") && !sensitive_component(seg))
}

fn normalize_sha256(raw: &str) -> Option<String> {
    let low = raw.trim().to_ascii_lowercase();
    pow::sha256(&low).then_some(low)
}

fn fresh_plugin_token() -> String {
    format!("bvp_{}", kitcall::b64url(&sign::random(32)))
}

fn valid_plugin_token_shape(token: &str) -> bool {
    token.strip_prefix("bvp_").is_some_and(|body| {
        body.len() == 43 && body.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    })
}

#[cfg(unix)]
fn check_unix_owner_and_mode(meta: &fs::Metadata, label: &str) -> Result<(), PluginError> {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: `geteuid()` has no preconditions and always succeeds.
    let my_uid = unsafe { libc::geteuid() };
    if meta.uid() != my_uid {
        return Err(PluginError::Forbidden(format!("插件路径属主与服务用户不一致：{label}")));
    }
    if meta.mode() & 0o022 != 0 {
        return Err(PluginError::Forbidden(format!(
            "插件路径不可对组或其他用户可写（须去除 g+w/o+w，如 chmod 700）：{label}"
        )));
    }
    Ok(())
}

#[cfg(unix)]
fn open_dir_nofollow(path: &Path, label: &str) -> Result<File, PluginError> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)
        .map_err(|e| match e.raw_os_error() {
            Some(libc::ELOOP) => PluginError::Forbidden(format!("插件路径禁止符号链接：{label}")),
            Some(libc::ENOENT | libc::ENOTDIR) => PluginError::NotFound(format!("插件目录不存在：{label}")),
            _ => PluginError::Unavailable(format!("打开目录失败（{label}）：{e}")),
        })?;
    Ok(file)
}

#[cfg(unix)]
fn open_at_nofollow(dir: &File, name: &str, flags: libc::c_int) -> io::Result<File> {
    use std::ffi::CString;
    use std::os::fd::{AsRawFd, FromRawFd};
    let c = CString::new(name)?;
    let flags = flags | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK;
    // SAFETY: `dir` holds a live descriptor and `c` is NUL-terminated.
    let fd = unsafe { libc::openat(dir.as_raw_fd(), c.as_ptr(), flags, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `openat` returned a fresh owned file descriptor.
    Ok(unsafe { File::from_raw_fd(fd) })
}

#[cfg(unix)]
fn fchmod_fd(file: &File, mode: libc::mode_t, label: &str) -> Result<(), PluginError> {
    use std::os::fd::AsRawFd;
    // SAFETY: `file` holds a live owned file descriptor.
    if unsafe { libc::fchmod(file.as_raw_fd(), mode) } != 0 {
        return Err(PluginError::Unavailable(format!(
            "设置宿主私有权限失败（{label}）：{}",
            io::Error::last_os_error()
        )));
    }
    Ok(())
}

#[cfg(unix)]
fn open_verified_source(state: &Path, id: &str, entrypoint: &str) -> Result<File, PluginError> {
    let state_dir = open_dir_nofollow(state, "state")?;
    check_unix_owner_and_mode(&state_dir.metadata().map_err(|e| PluginError::Unavailable(e.to_string()))?, "state")?;
    let map_open_err = |seg: &str, e: io::Error| -> PluginError {
        match e.raw_os_error() {
            Some(libc::ELOOP) => PluginError::Forbidden(format!("插件路径禁止符号链接：{seg}")),
            Some(libc::ENOENT | libc::ENOTDIR) => PluginError::NotFound(format!("插件二进制不存在：{seg}")),
            _ => PluginError::Unavailable(format!("打开插件路径失败（{seg}）：{e}")),
        }
    };
    let mut dir = open_at_nofollow(&state_dir, "plugins", libc::O_RDONLY | libc::O_DIRECTORY)
        .map_err(|e| map_open_err("plugins", e))?;
    check_unix_owner_and_mode(&dir.metadata().map_err(|e| PluginError::Unavailable(e.to_string()))?, "plugins")?;

    dir = open_at_nofollow(&dir, id, libc::O_RDONLY | libc::O_DIRECTORY)
        .map_err(|e| map_open_err(id, e))?;
    check_unix_owner_and_mode(&dir.metadata().map_err(|e| PluginError::Unavailable(e.to_string()))?, id)?;

    let segments: Vec<&str> = entrypoint.split('/').collect();
    let (file_name, parents) = segments.split_last()
        .ok_or_else(|| PluginError::Invalid("插件入口路径为空".into()))?;
    for seg in parents {
        dir = open_at_nofollow(&dir, seg, libc::O_RDONLY | libc::O_DIRECTORY)
            .map_err(|e| map_open_err(seg, e))?;
        check_unix_owner_and_mode(&dir.metadata().map_err(|e| PluginError::Unavailable(e.to_string()))?, seg)?;
    }
    let file = open_at_nofollow(&dir, file_name, libc::O_RDONLY)
        .map_err(|e| map_open_err(file_name, e))?;
    let meta = file.metadata().map_err(|e| PluginError::Conflict(format!("读取插件二进制元数据失败：{e}")))?;
    if !meta.is_file() {
        return Err(PluginError::Forbidden("插件入口不是普通文件".into()));
    }
    use std::os::unix::fs::MetadataExt;
    if meta.nlink() != 1 {
        return Err(PluginError::Forbidden("插件入口不允许存在硬链接".into()));
    }
    check_unix_owner_and_mode(&meta, file_name)?;
    if meta.len() == 0 {
        return Err(PluginError::Forbidden("插件二进制为空文件".into()));
    }
    if meta.len() > MAX_BINARY_BYTES {
        return Err(PluginError::Limit("插件二进制超过 128 MiB 上限".into()));
    }
    Ok(file)
}

#[cfg(not(unix))]
fn open_verified_source(state: &Path, id: &str, entrypoint: &str) -> Result<File, PluginError> {
    let mut cur = state.to_path_buf();
    let state_meta = fs::symlink_metadata(&cur)
        .map_err(|_| PluginError::NotFound("状态目录不存在".into()))?;
    if state_meta.file_type().is_symlink() || !state_meta.is_dir() {
        return Err(PluginError::Forbidden("状态目录非法或为符号链接".into()));
    }
    let mut parts = vec!["plugins", id];
    parts.extend(entrypoint.split('/'));
    let (last, parents) = parts.split_last()
        .ok_or_else(|| PluginError::Invalid("插件入口路径为空".into()))?;
    for seg in parents {
        cur.push(seg);
        let meta = fs::symlink_metadata(&cur)
            .map_err(|_| PluginError::NotFound(format!("插件目录不存在：{seg}")))?;
        if meta.file_type().is_symlink() {
            return Err(PluginError::Forbidden(format!("插件路径禁止符号链接：{seg}")));
        }
        if !meta.is_dir() {
            return Err(PluginError::NotFound(format!("插件路径不是目录：{seg}")));
        }
    }
    cur.push(last);
    let meta = fs::symlink_metadata(&cur)
        .map_err(|_| PluginError::NotFound(format!("插件二进制不存在：{last}")))?;
    if meta.file_type().is_symlink() {
        return Err(PluginError::Forbidden(format!("插件路径禁止符号链接：{last}")));
    }
    let file = platform::open_readonly_nofollow(&cur)
        .map_err(|e| PluginError::Forbidden(format!("无法安全打开插件二进制：{e}")))?;
    let fmeta = file.metadata().map_err(|e| PluginError::Conflict(format!("读取插件二进制元数据失败：{e}")))?;
    if !fmeta.is_file() {
        return Err(PluginError::Forbidden("插件入口不是普通文件".into()));
    }
    if fmeta.len() == 0 {
        return Err(PluginError::Forbidden("插件二进制为空文件".into()));
    }
    if fmeta.len() > MAX_BINARY_BYTES {
        return Err(PluginError::Limit("插件二进制超过 128 MiB 上限".into()));
    }
    Ok(file)
}

fn stream_hash_and_maybe_copy(
    mut src: File,
    mut dst: Option<&mut File>,
    expected_sha256: &str,
) -> Result<(), PluginError> {
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0_u64;
    loop {
        let n = src.read(&mut buf).map_err(|e| PluginError::Conflict(format!("读取插件二进制失败：{e}")))?;
        if n == 0 {
            break;
        }
        total = total.checked_add(n as u64).ok_or_else(|| PluginError::Limit("插件二进制超过 128 MiB 上限".into()))?;
        if total > MAX_BINARY_BYTES {
            return Err(PluginError::Limit("插件二进制超过 128 MiB 上限".into()));
        }
        hasher.update(&buf[..n]);
        if let Some(ref mut out) = dst {
            out.write_all(&buf[..n])
                .map_err(|e| PluginError::Unavailable(format!("写入私有执行副本失败：{e}")))?;
        }
    }
    if total == 0 {
        return Err(PluginError::Forbidden("插件二进制为空文件".into()));
    }
    let actual = sign::hex(&hasher.finalize());
    if !sign::same(&actual, expected_sha256) {
        return Err(PluginError::Conflict(format!(
            "插件二进制 SHA-256 不匹配（期望 {expected_sha256}，实际 {actual}）"
        )));
    }
    if let Some(out) = dst {
        out.sync_all().map_err(|e| PluginError::Unavailable(format!("同步私有执行副本失败：{e}")))?;
    }
    Ok(())
}

pub(crate) fn verify_binary(state: &Path, id: &str, entrypoint: &str, expected_sha256: &str) -> Result<PathBuf, PluginError> {
    if !valid_plugin_id(id) || !valid_entrypoint(entrypoint) {
        return Err(PluginError::Invalid("插件 ID 或入口路径不合法".into()));
    }
    let expected = normalize_sha256(expected_sha256)
        .ok_or_else(|| PluginError::Invalid("SHA-256 须为 64 位十六进制".into()))?;
    let file = open_verified_source(state, id, entrypoint)?;
    stream_hash_and_maybe_copy(file, None, &expected)?;
    Ok(state.join("plugins").join(id).join(entrypoint))
}

fn ensure_host_private_dir(parent: &Path, child: &str) -> Result<PathBuf, PluginError> {
    let dir = parent.join(child);
    match platform::create_dir_0700(&dir, false) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(PluginError::Unavailable(format!("创建宿主私有目录失败（{child}）：{e}"))),
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let f = open_dir_nofollow(&dir, child)?;
        let meta = f.metadata().map_err(|e| PluginError::Unavailable(e.to_string()))?;
        // SAFETY: `geteuid()` always succeeds.
        if meta.uid() != unsafe { libc::geteuid() } {
            return Err(PluginError::Forbidden(format!("宿主私有目录属主与服务用户不一致：{child}")));
        }
        fchmod_fd(&f, 0o700, child)?;
        check_unix_owner_and_mode(&f.metadata().map_err(|e| PluginError::Unavailable(e.to_string()))?, child)?;
    }
    #[cfg(not(unix))]
    {
        let meta = fs::symlink_metadata(&dir)
            .map_err(|e| PluginError::Unavailable(format!("读取宿主私有目录失败（{child}）：{e}")))?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(PluginError::Forbidden(format!("宿主私有目录非法或为符号链接：{child}")));
        }
        platform::set_mode(&dir, 0o700)
            .map_err(|e| PluginError::Unavailable(format!("设置宿主私有目录权限失败（{child}）：{e}")))?;
    }
    Ok(dir)
}

fn ensure_plugin_data_dir(state: &Path, id: &str) -> Result<PathBuf, PluginError> {
    let base = ensure_host_private_dir(state, "plugin-data")?;
    ensure_host_private_dir(&base, id)
}

fn create_private_exec_file(path: PathBuf) -> Result<(StagedBinary, File), PluginError> {
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(windows)]
    platform::private_options(&mut opts);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o700).custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    let file = opts.open(&path)
        .map_err(|e| PluginError::Unavailable(format!("创建私有执行副本失败：{e}")))?;
    // create_new 后立即由 StagedBinary 守卫接管，确保 fchmod / set_mode 失败时自动 unlink 零残留。
    let staged = StagedBinary(path);
    #[cfg(unix)]
    fchmod_fd(&file, 0o700, "plugin-exec-file")?;
    #[cfg(windows)]
    if let Err(e) = platform::private_handle(&file) {
        drop(file);
        return Err(PluginError::Unavailable(format!("设置私有执行副本权限失败：{e}")));
    }
    Ok((staged, file))
}

/// 边读源句柄算 SHA-256 边落盘到宿主独占 `0700` 目录，返回仅含已验字节的私有可执行副本。
fn stage_verified_binary(
    state: &Path,
    id: &str,
    entrypoint: &str,
    expected_sha256: &str,
    generation: u64,
) -> Result<StagedBinary, PluginError> {
    if !valid_plugin_id(id) || !valid_entrypoint(entrypoint) {
        return Err(PluginError::Invalid("插件 ID 或入口路径不合法".into()));
    }
    let expected = normalize_sha256(expected_sha256)
        .ok_or_else(|| PluginError::Invalid("SHA-256 须为 64 位十六进制".into()))?;
    let src = open_verified_source(state, id, entrypoint)?;
    let exec_base = ensure_host_private_dir(state, "plugin-exec")?;
    let exec_dir = ensure_host_private_dir(&exec_base, id)?;
    let ext = if cfg!(windows) {
        Path::new(entrypoint)
            .extension()
            .and_then(|e| e.to_str())
            .filter(|e| e.len() <= 8 && e.bytes().all(|b| b.is_ascii_alphanumeric()))
            .unwrap_or("exe")
    } else {
        "bin"
    };
    let dest_path = exec_dir.join(format!("gen-{generation}-{}.{ext}", sign::hex(&sign::random(4))));
    let (staged, mut dst) = create_private_exec_file(dest_path)?;
    stream_hash_and_maybe_copy(src, Some(&mut dst), &expected)?;
    // 先关闭可写句柄，避免 Linux execve 报 ETXTBSY。
    drop(dst);
    Ok(staged)
}

fn parse_staged_generation(fname: &str) -> Option<u64> {
    let rest = fname.strip_prefix("gen-")?;
    let (num, _) = rest.split_once('-')?;
    if num.is_empty() || !num.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    num.parse::<u64>().ok()
}

fn cleanup_stale_exec_dir(state: &Path, active_generations: &HashMap<String, u64>) {
    let base = state.join("plugin-exec");
    if let Ok(meta) = fs::symlink_metadata(&base)
        && !meta.file_type().is_symlink()
        && meta.is_dir()
    {
        if let Ok(entries) = fs::read_dir(&base) {
            for entry in entries.flatten() {
                let p = entry.path();
                let Ok(m) = fs::symlink_metadata(&p) else { continue; };
                if m.file_type().is_symlink() {
                    continue;
                }
                if m.is_dir() {
                    let plugin_id = entry.file_name().to_string_lossy().into_owned();
                    let active_gen = active_generations.get(&plugin_id).copied();
                    let mut kept_any = false;
                    if let Ok(files) = fs::read_dir(&p) {
                        for item in files.flatten() {
                            let fp = item.path();
                            let fname = item.file_name().to_string_lossy().into_owned();
                            if let Some(active) = active_gen
                                && parse_staged_generation(&fname).is_some_and(|n| n >= active)
                            {
                                kept_any = true;
                                continue;
                            }
                            if let Ok(fm) = fs::symlink_metadata(&fp) && !fm.file_type().is_symlink() {
                                if fm.is_dir() {
                                    let _ = fs::remove_dir_all(&fp);
                                } else {
                                    let _ = fs::remove_file(&fp);
                                }
                            }
                        }
                    }
                    if !kept_any && active_gen.is_none() {
                        let _ = fs::remove_dir(&p);
                    }
                } else {
                    let _ = fs::remove_file(&p);
                }
            }
        }
    }
}

fn decode_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<PluginRecord> {
    let caps_json: String = row.get(7)?;
    let projs_json: String = row.get(8)?;
    let resident_i: i64 = row.get(9)?;
    let status_s: String = row.get(10)?;
    let capabilities: Vec<Capability> = serde_json::from_str(&caps_json).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(7, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let projects: Vec<String> = serde_json::from_str(&projs_json).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(8, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let status = PluginStatus::parse(&status_s).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            10,
            rusqlite::types::Type::Text,
            Box::new(io::Error::other(format!("invalid plugin status: {status_s}"))),
        )
    })?;
    Ok(PluginRecord {
        id: row.get(0)?,
        name: row.get(1)?,
        version: row.get(2)?,
        description: row.get(3)?,
        author: row.get(4)?,
        entrypoint: row.get(5)?,
        sha256: row.get(6)?,
        capabilities,
        projects,
        resident: resident_i != 0,
        status,
        approved_by: row.get(11)?,
        approved_at: row.get(12)?,
        created_at: row.get(13)?,
        updated_at: row.get(14)?,
    })
}

const SELECT_COLS: &str = "id, name, version, description, author, entrypoint, sha256, capabilities, projects, resident, status, approved_by, approved_at, created_at, updated_at";

fn fetch_record(conn: &Connection, id: &str) -> Result<Option<PluginRecord>, PluginError> {
    let sql = format!("SELECT {SELECT_COLS} FROM vessel_plugins WHERE id=?1");
    Ok(conn.query_row(&sql, [id], decode_row).optional()?)
}

fn set_db_status_if_active(db_path: &Path, id: &str, new_status: PluginStatus) {
    if let Ok(conn) = db::open(db_path) {
        let now = sign::now() as i64;
        let _ = conn.execute(
            "UPDATE vessel_plugins SET status=?1, updated_at=?2 WHERE id=?3 AND status IN ('approved','running','crashed')",
            params![new_status.as_str(), now, id],
        );
    }
}

/// Linux 下经 `/proc/net/tcp` 与 `/proc/<pid>/fd` 核验 `127.0.0.1:<port>` 的监听套接字确由
/// 本插件子进程或其进程组（`process_group(0)`）持有，防止端口释放到子进程绑定窗口内被他进程抢占并通过探活。
#[cfg(target_os = "linux")]
fn verify_loopback_listener_owner(port: u16, expected_pgid: u32) -> bool {
    let want_v4 = format!("0100007F:{port:04X}");
    let want_v6 = format!("0000000000000000FFFF00000100007F:{port:04X}");
    let mut inodes: Vec<String> = Vec::new();
    for (proc_path, want) in [("/proc/net/tcp", want_v4.as_str()), ("/proc/net/tcp6", want_v6.as_str())] {
        let Ok(text) = fs::read_to_string(proc_path) else {
            continue;
        };
        for line in text.lines().skip(1) {
            let mut cols = line.split_whitespace();
            let _slot = cols.next();
            let Some(local) = cols.next() else { continue };
            let _rem = cols.next();
            let Some(state) = cols.next() else { continue };
            if state != "0A" || !local.eq_ignore_ascii_case(want) {
                continue;
            }
            if let Some(inode) = cols.nth(5) && inode != "0" {
                let tag = format!("socket:[{inode}]");
                if !inodes.contains(&tag) {
                    inodes.push(tag);
                }
            }
        }
    }
    if inodes.is_empty() {
        return false;
    }
    let pid_owns_any = |pid: u32| -> bool {
        let Ok(entries) = fs::read_dir(format!("/proc/{pid}/fd")) else {
            return false;
        };
        for entry in entries.flatten() {
            if let Ok(target) = fs::read_link(entry.path())
                && let Some(s) = target.to_str()
                && inodes.iter().any(|want| want == s)
            {
                return true;
            }
        }
        false
    };
    if pid_owns_any(expected_pgid) {
        return true;
    }
    let Ok(proc_entries) = fs::read_dir("/proc") else {
        return false;
    };
    for entry in proc_entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else { continue };
        let Ok(pid) = name.parse::<u32>() else { continue };
        if pid == expected_pgid {
            continue;
        }
        let Ok(stat_text) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        let Some((_, rest)) = stat_text.rsplit_once(") ") else { continue };
        // After ") ", fields are: state(0), ppid(1), pgrp(2)
        if rest.split_whitespace().nth(2).and_then(|s| s.parse::<u32>().ok()) == Some(expected_pgid)
            && pid_owns_any(pid)
        {
            return true;
        }
    }
    false
}

#[cfg(not(target_os = "linux"))]
fn verify_loopback_listener_owner(_port: u16, _expected_pgid: u32) -> bool {
    true
}

async fn probe_health(
    client: &Client<HttpConnector, Body>,
    port: u16,
    expected_nonce: &str,
    timeout: Duration,
) -> bool {
    let uri = format!("http://127.0.0.1:{port}/health");
    let Ok(req) = http::Request::builder()
        .method(Method::GET)
        .uri(&uri)
        .header("x-bridge-health-nonce", expected_nonce)
        .body(Body::empty())
    else {
        return false;
    };
    match tokio::time::timeout(timeout, client.request(req)).await {
        Ok(Ok(resp)) if resp.status().is_success() => {
            if let Some(got) = resp.headers().get("x-bridge-plugin-nonce") {
                return got.to_str().ok().is_some_and(|s| sign::same(s, expected_nonce));
            }
            true
        }
        _ => false,
    }
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn check_percent_escapes(raw: &str, is_path: bool) -> Result<(), PluginError> {
    let b = raw.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            if i + 2 >= b.len() {
                return Err(PluginError::Invalid("插件代理路径含非法百分号编码".into()));
            }
            let (Some(hi), Some(lo)) = (hex_val(b[i + 1]), hex_val(b[i + 2])) else {
                return Err(PluginError::Invalid("插件代理路径含非法百分号编码".into()));
            };
            let byte = (hi << 4) | lo;
            if byte < 0x20 || byte == 0x7f || byte == b'#' {
                return Err(PluginError::Invalid("插件代理路径含受禁控制字符编码".into()));
            }
            if is_path && matches!(byte, b'%' | b'/' | b'\\' | b'?' | b'@') {
                return Err(PluginError::Invalid("插件代理路径禁止编码斜杠、反斜杠或双重编码".into()));
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    Ok(())
}

fn validate_proxy_path(rest_path: &str, query: &str) -> Result<String, PluginError> {
    let trimmed = rest_path.trim_start_matches('/');
    if trimmed.len() > 2048 || query.len() > 4096 {
        return Err(PluginError::Invalid("插件代理路径过长".into()));
    }
    if trimmed.contains(['\\', '?', '#', '@']) || trimmed.chars().any(char::is_control) {
        return Err(PluginError::Invalid("插件代理路径不合规".into()));
    }
    if query.chars().any(char::is_control) || query.contains('#') {
        return Err(PluginError::Invalid("插件代理查询串不合规".into()));
    }
    check_percent_escapes(trimmed, true)?;
    check_percent_escapes(query, false)?;

    let decoded = percent_encoding::percent_decode_str(trimmed)
        .decode_utf8()
        .map_err(|_| PluginError::Invalid("插件代理路径含非法 UTF-8 编码".into()))?;
    if decoded.contains(['\\', '?', '#', '@']) || decoded.chars().any(char::is_control) {
        return Err(PluginError::Invalid("插件代理路径解码后含非法字符".into()));
    }
    if !trimmed.is_empty()
        && (trimmed.split('/').any(|seg| matches!(seg, "." | ".."))
            || decoded.split('/').any(|seg| matches!(seg, "." | "..")))
    {
        return Err(PluginError::Invalid("插件代理路径禁止相对跳转".into()));
    }
    let path = if trimmed.is_empty() { "/".to_owned() } else { format!("/{trimmed}") };
    if query.is_empty() {
        Ok(path)
    } else {
        Ok(format!("{path}?{query}"))
    }
}

impl PluginManager {
    pub(crate) fn new(
        db_path: PathBuf,
        state: PathBuf,
        vessel_url: String,
        bind_ips: Vec<IpAddr>,
        port_range: (u16, u16),
        privacy: Privacy,
    ) -> Result<Arc<Self>, PluginError> {
        validate_port_range(port_range.0, port_range.1)?;
        initialize(&db_path)?;
        let span = usize::from(port_range.1 - port_range.0) + 1;
        let rand = sign::random(2);
        let seed = usize::from(u16::from_be_bytes([rand[0], rand[1]])) % span;
        let client = Client::builder(TokioExecutor::new()).build_http::<Body>();
        Ok(Arc::new(Self {
            db: db_path,
            state,
            vessel_url,
            bind_ips,
            port_min: port_range.0,
            port_max: port_range.1,
            next_port: AtomicUsize::new(seed),
            privacy,
            client,
            next_gen: AtomicU64::new(0),
            runtime: Arc::new(Mutex::new(HashMap::new())),
            dispatch_window: Arc::new(Mutex::new(HashMap::new())),
            dispatch_gate: Arc::new(RwLock::new(())),
            tasks: Arc::new(tokio::sync::Mutex::new(HashMap::new())),
            lifecycle: Arc::new(tokio::sync::Mutex::new(())),
            #[cfg(test)]
            after_port_probe: Arc::new(Mutex::new(None)),
        }))
    }

    /// 在 `runtime` 互斥锁保护下原子选口、本地探活并预占 `slot.port`，避免并发拉起多个插件撞口。
    fn allocate_and_reserve_port(
        &self,
        plugin_id: &str,
        generation: u64,
        excluded: &BTreeSet<u16>,
    ) -> io::Result<u16> {
        let span = usize::from(self.port_max - self.port_min) + 1;
        let start = self.next_port.fetch_add(1, Ordering::Relaxed) % span;
        let mut rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
        let active_gen = rt
            .get(plugin_id)
            .is_some_and(|slot| slot.generation == generation);
        if !active_gen {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "插件代次已变更，取消端口预占",
            ));
        }
        let reserved: BTreeSet<u16> = rt
            .iter()
            .filter(|(id, _)| id.as_str() != plugin_id)
            .filter_map(|(_, slot)| slot.port)
            .collect();
        for offset in 0..span {
            let port = self.port_min + ((start + offset) % span) as u16;
            if reserved.contains(&port) || excluded.contains(&port) {
                continue;
            }
            if let Ok(listener) = std::net::TcpListener::bind(("127.0.0.1", port)) {
                let bound = listener.local_addr()?.port();
                drop(listener);
                debug_assert!((self.port_min..=self.port_max).contains(&bound));
                if let Some(slot) = rt.get_mut(plugin_id).filter(|s| s.generation == generation) {
                    slot.port = Some(bound);
                }
                drop(rt);
                #[cfg(test)]
                if let Some(cb) = self.after_port_probe.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                    cb(bound);
                }
                return Ok(bound);
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AddrInUse,
            format!("受控回环端口段 {}..={} 已无可用端口", self.port_min, self.port_max),
        ))
    }

    fn release_reserved_port(&self, plugin_id: &str, generation: u64) {
        let mut rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(slot) = rt.get_mut(plugin_id).filter(|s| s.generation == generation) {
            slot.port = None;
            slot.pid = None;
            slot.healthy = false;
        }
    }

    pub(crate) fn read_dispatch_gate(&self) -> RwLockReadGuard<'_, ()> {
        self.dispatch_gate.read().unwrap_or_else(|e| e.into_inner())
    }

    #[cfg(test)]
    pub(crate) fn dispatch_gate_busy(&self) -> bool {
        self.dispatch_gate.try_write().is_err()
    }

    async fn drain_in_flight_dispatches(&self) {
        let gate = self.dispatch_gate.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let _write_barrier = gate.write().unwrap_or_else(|e| e.into_inner());
        })
        .await;
    }

    pub(crate) fn check_dispatch_rate(&self, plugin_id: &str) -> bool {
        let now = Instant::now();
        let mut map = self.dispatch_window.lock().unwrap_or_else(|e| e.into_inner());
        let q = map.entry(plugin_id.to_owned()).or_default();
        while q.front().is_some_and(|t| now.duration_since(*t) >= DISPATCH_RATE_WINDOW) {
            q.pop_front();
        }
        if q.len() >= DISPATCH_RATE_LIMIT {
            return false;
        }
        q.push_back(now);
        true
    }

    pub(crate) fn allows_token_source_ip(&self, ip: &str) -> bool {
        let cleaned = ip.trim().trim_start_matches('[').trim_end_matches(']');
        let Ok(addr) = cleaned.parse::<IpAddr>() else { return false; };
        addr.is_loopback() || self.bind_ips.iter().any(|bound| !bound.is_unspecified() && addr == *bound)
    }

    fn decorate(&self, rec: PluginRecord, slot: Option<&RuntimeSlot>) -> PluginView {
        let (pid, restarts, last_error) = match slot {
            Some(s) => (s.pid, s.restarts, s.last_error.clone()),
            None => (None, 0, None),
        };
        PluginView {
            id: rec.id,
            name: rec.name,
            version: rec.version,
            description: rec.description,
            author: rec.author,
            entrypoint: rec.entrypoint,
            sha256: rec.sha256,
            capabilities: rec.capabilities,
            projects: rec.projects,
            resident: rec.resident,
            status: rec.status,
            approved_by: rec.approved_by,
            approved_at: rec.approved_at,
            pid,
            restarts,
            last_error,
            created_at: rec.created_at,
            updated_at: rec.updated_at,
        }
    }

    pub(crate) fn get(&self, id: &str) -> Result<Option<PluginRecord>, PluginError> {
        if !valid_plugin_id(id) {
            return Err(PluginError::Invalid("插件 ID 格式不合法".into()));
        }
        let conn = db::open(&self.db)?;
        fetch_record(&conn, id)
    }

    pub(crate) fn list(&self, member_id: &str, owner: bool, allowed_projects: Option<&BTreeSet<String>>) -> Result<Vec<PluginView>, PluginError> {
        let conn = db::open(&self.db)?;
        let sql = format!("SELECT {SELECT_COLS} FROM vessel_plugins ORDER BY created_at DESC, id ASC");
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], decode_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        let runtime = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::with_capacity(rows.len());
        for mut rec in rows {
            if !owner {
                if let Some(allowed) = allowed_projects {
                    let had_projects = !rec.projects.is_empty();
                    rec.projects.retain(|p| allowed.contains(&p.to_ascii_lowercase()));
                    if had_projects && rec.projects.is_empty() && rec.author != member_id {
                        continue;
                    }
                }
            }
            let slot = runtime.get(&rec.id);
            out.push(self.decorate(rec, slot));
        }
        Ok(out)
    }

    pub(crate) fn list_dispatches(
        &self,
        owner: bool,
        allowed_projects: Option<&BTreeSet<String>>,
        registry_data: &Value,
    ) -> Result<Vec<DispatchRecord>, PluginError> {
        let conn = db::open(&self.db)?;
        let map_row = |r: &rusqlite::Row<'_>| {
            Ok(DispatchRecord {
                id: r.get(0)?,
                plugin_id: r.get(1)?,
                project_id: r.get(2)?,
                work_id: r.get(3)?,
                goal: r.get(4)?,
                to_member: r.get(5)?,
                dispatched_by: r.get(6)?,
                created_at: r.get(7)?,
            })
        };
        let mut rows = if owner {
            let mut stmt = conn.prepare(
                "SELECT id, plugin_id, project_id, work_id, goal, to_member, dispatched_by, created_at
                 FROM vessel_plugin_dispatches ORDER BY created_at DESC, id DESC LIMIT 100",
            )?;
            stmt.query_map([], map_row)?.collect::<rusqlite::Result<Vec<_>>>()?
        } else {
            let Some(allowed) = allowed_projects else { return Ok(Vec::new()); };
            if allowed.is_empty() {
                return Ok(Vec::new());
            }
            let lowered: Vec<String> = allowed.iter().map(|p| p.to_ascii_lowercase()).collect();
            let placeholders = vec!["?"; lowered.len()].join(",");
            let sql = format!(
                "SELECT id, plugin_id, project_id, work_id, goal, to_member, dispatched_by, created_at
                 FROM vessel_plugin_dispatches
                 WHERE lower(project_id) IN ({placeholders})
                 ORDER BY created_at DESC, id DESC LIMIT 100"
            );
            let mut stmt = conn.prepare(&sql)?;
            stmt.query_map(params_from_iter(lowered.iter()), map_row)?.collect::<rusqlite::Result<Vec<_>>>()?
        };
        for row in &mut rows {
            let foreign = other_project_labels(registry_data, Some(&row.project_id));
            if self.privacy.check(&row.goal, &foreign).is_err() {
                row.goal = "[已按隐私规则隐藏]".to_owned();
            }
        }
        Ok(rows)
    }

    pub(crate) fn submit(&self, draft: SubmitDraft, author: &str, foreign_labels: &[String]) -> Result<PluginView, PluginError> {
        if !valid_plugin_id(&draft.id) {
            return Err(PluginError::Invalid("插件 ID 须为 2–40 位小写字母开头（仅小写字母、数字、-、_），且不可与内置组件重名".into()));
        }
        let name = draft.name.trim();
        if name.is_empty() || name.chars().count() > 80 || name.chars().any(char::is_control) {
            return Err(PluginError::Invalid("插件名称须为 1–80 字符且不含控制字符".into()));
        }
        let version = draft.version.trim();
        if version.is_empty() || version.chars().count() > 40 || version.chars().any(char::is_control) {
            return Err(PluginError::Invalid("插件版本须为 1–40 字符且不含控制字符".into()));
        }
        let description = draft.description.trim();
        if description.chars().count() > 500 || description.chars().any(|c| c.is_control() && c != '\n') {
            return Err(PluginError::Invalid("插件说明最多 500 字且不含非法控制字符".into()));
        }
        if !valid_entrypoint(&draft.entrypoint) {
            return Err(PluginError::Invalid("插件入口路径不合法或含敏感文件名".into()));
        }
        let sha256 = normalize_sha256(&draft.sha256)
            .ok_or_else(|| PluginError::Invalid("插件 SHA-256 须为 64 位十六进制".into()))?;
        let combined = format!("{}\n{name}\n{version}\n{description}\n{}", draft.id, draft.entrypoint);
        if self.privacy.check(&combined, foreign_labels).is_err() {
            return Err(PluginError::Forbidden("插件元数据命中隐私保护或包含未授权项目名".into()));
        }
        let capabilities: Vec<Capability> = draft.capabilities.into_iter().collect::<BTreeSet<_>>().into_iter().collect();
        if draft.projects.len() > 100 {
            return Err(PluginError::Invalid("插件授权项目数量不能超过 100 个".into()));
        }
        let mut projects = Vec::new();
        let mut seen = BTreeSet::new();
        for p in draft.projects {
            let p = p.trim().to_owned();
            if !valid_project(&p) || sensitive_component(&p) {
                return Err(PluginError::Invalid(format!("插件项目名不合法：{p}")));
            }
            if seen.insert(p.to_ascii_lowercase()) {
                projects.push(p);
            }
        }
        let caps_json = serde_json::to_string(&capabilities).map_err(|e| PluginError::Unavailable(e.to_string()))?;
        let projs_json = serde_json::to_string(&projects).map_err(|e| PluginError::Unavailable(e.to_string()))?;
        let now = sign::now() as i64;
        let conn = db::open(&self.db)?;
        let total: i64 = conn.query_row("SELECT count(*) FROM vessel_plugins", [], |r| r.get(0))?;
        if total >= MAX_PLUGINS {
            return Err(PluginError::Limit(format!("插件登记总数已达上限（{MAX_PLUGINS}）")));
        }
        if fetch_record(&conn, &draft.id)?.is_some() {
            return Err(PluginError::Conflict("该插件 ID 已提交过".into()));
        }
        conn.execute(
            "INSERT INTO vessel_plugins (id, name, version, description, author, entrypoint, sha256, capabilities, projects, resident, status, approved_by, approved_at, created_at, updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,'pending',NULL,NULL,?11,?11)",
            params![
                draft.id, name, version, description, author, draft.entrypoint, sha256,
                caps_json, projs_json, if draft.resident { 1 } else { 0 }, now
            ],
        ).map_err(|e| match e {
            rusqlite::Error::SqliteFailure(err, _) if err.code == rusqlite::ErrorCode::ConstraintViolation => {
                PluginError::Conflict("该插件 ID 已提交过".into())
            }
            other => PluginError::from(other),
        })?;
        let rec = fetch_record(&conn, &draft.id)?.ok_or_else(|| PluginError::Unavailable("写入插件记录失败".into()))?;
        Ok(self.decorate(rec, None))
    }

    pub(crate) async fn approve(
        self: &Arc<Self>, id: &str, expected_sha256: &str, owner_id: &str, start_now: bool,
    ) -> Result<PluginView, PluginError> {
        if !valid_plugin_id(id) {
            return Err(PluginError::Invalid("插件 ID 格式不合法".into()));
        }
        let confirmed = normalize_sha256(expected_sha256)
            .ok_or_else(|| PluginError::Invalid("确认的 SHA-256 须为 64 位十六进制".into()))?;
        let _guard = self.lifecycle.lock().await;

        let rec = {
            let db_path = self.db.clone();
            let id = id.to_owned();
            tokio::task::spawn_blocking(move || {
                let conn = db::open(&db_path)?;
                fetch_record(&conn, &id)
            }).await.map_err(|_| PluginError::Unavailable("插件任务异常".into()))??
        }.ok_or_else(|| PluginError::NotFound("没有这个插件".into()))?;

        if rec.status != PluginStatus::Pending {
            return Err(PluginError::Conflict(format!("插件当前状态为 {}，不可审批", rec.status.as_str())));
        }
        if !sign::same(&rec.sha256, &confirmed) {
            return Err(PluginError::Conflict("确认的 SHA-256 与提交记录不一致".into()));
        }
        // 三方校验：提交值 == 管理员确认值 == 磁盘实际二进制哈希与权限/属主
        let state = self.state.clone();
        let rec_id = rec.id.clone();
        let rec_ep = rec.entrypoint.clone();
        let rec_sha = rec.sha256.clone();
        tokio::task::spawn_blocking(move || verify_binary(&state, &rec_id, &rec_ep, &rec_sha))
            .await.map_err(|_| PluginError::Unavailable("校验任务异常".into()))??;

        let now = sign::now() as i64;
        let updated = {
            let db_path = self.db.clone();
            let id = rec.id.clone();
            let owner = owner_id.to_owned();
            tokio::task::spawn_blocking(move || -> Result<PluginRecord, PluginError> {
                let conn = db::open(&db_path)?;
                let changed = conn.execute(
                    "UPDATE vessel_plugins SET status='approved', approved_by=?1, approved_at=?2, updated_at=?2 WHERE id=?3 AND status='pending'",
                    params![owner, now, id],
                )?;
                if changed == 0 {
                    return Err(PluginError::Conflict("插件状态已变化".into()));
                }
                fetch_record(&conn, &id)?.ok_or_else(|| PluginError::NotFound("没有这个插件".into()))
            }).await.map_err(|_| PluginError::Unavailable("写入审批状态失败".into()))??
        };

        // 严格遵循 start_now：仅当管理员勾选立即启动时才拉起进程
        if start_now {
            self.spawn_supervised_locked(updated, true).await?;
        } else {
            let generation = self.next_gen.fetch_add(1, Ordering::Relaxed) + 1;
            let mut rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
            rt.insert(updated.id.clone(), RuntimeSlot {
                generation,
                port: None,
                pid: None,
                restarts: 0,
                last_error: None,
                token: None,
                capabilities: updated.capabilities.clone(),
                projects: updated.projects.clone(),
                approved_by: owner_id.to_owned(),
                healthy: false,
            });
        }
        self.view_of(id)
    }

    pub(crate) async fn reject(self: &Arc<Self>, id: &str, _owner_id: &str) -> Result<PluginView, PluginError> {
        if !valid_plugin_id(id) {
            return Err(PluginError::Invalid("插件 ID 格式不合法".into()));
        }
        let _guard = self.lifecycle.lock().await;
        let db_path = self.db.clone();
        let id_owned = id.to_owned();
        tokio::task::spawn_blocking(move || -> Result<(), PluginError> {
            let conn = db::open(&db_path)?;
            let rec = fetch_record(&conn, &id_owned)?.ok_or_else(|| PluginError::NotFound("没有这个插件".into()))?;
            if rec.status != PluginStatus::Pending {
                return Err(PluginError::Conflict(format!("插件当前状态为 {}，不可驳回", rec.status.as_str())));
            }
            let now = sign::now() as i64;
            conn.execute("UPDATE vessel_plugins SET status='rejected', updated_at=?1 WHERE id=?2", params![now, id_owned])?;
            Ok(())
        }).await.map_err(|_| PluginError::Unavailable("操作任务异常".into()))??;
        self.view_of(id)
    }

    pub(crate) async fn start(self: &Arc<Self>, id: &str) -> Result<PluginView, PluginError> {
        if !valid_plugin_id(id) {
            return Err(PluginError::Invalid("插件 ID 格式不合法".into()));
        }
        let _guard = self.lifecycle.lock().await;
        let rec = {
            let db_path = self.db.clone();
            let id = id.to_owned();
            tokio::task::spawn_blocking(move || {
                let conn = db::open(&db_path)?;
                fetch_record(&conn, &id)
            }).await.map_err(|_| PluginError::Unavailable("读取插件失败".into()))??
        }.ok_or_else(|| PluginError::NotFound("没有这个插件".into()))?;

        if matches!(rec.status, PluginStatus::Pending | PluginStatus::Rejected | PluginStatus::Revoked) {
            return Err(PluginError::Conflict(format!("插件状态为 {}，不可启动", rec.status.as_str())));
        }
        let already_alive = {
            let tasks = self.tasks.lock().await;
            tasks.get(id).is_some_and(|t| !t.handle.is_finished())
        };
        if already_alive {
            return self.view_of(id);
        }
        self.stop_task_locked(id, None).await;

        let state = self.state.clone();
        let rec_id = rec.id.clone();
        let rec_ep = rec.entrypoint.clone();
        let rec_sha = rec.sha256.clone();
        if let Err(err) = tokio::task::spawn_blocking(move || verify_binary(&state, &rec_id, &rec_ep, &rec_sha))
            .await.map_err(|_| PluginError::Unavailable("校验任务异常".into()))?
        {
            let mut rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(slot) = rt.get_mut(id) {
                slot.last_error = Some(err.status_and_message().1.to_owned());
            }
            return Err(err);
        }

        let db_path = self.db.clone();
        let id_owned = id.to_owned();
        let updated = tokio::task::spawn_blocking(move || -> Result<PluginRecord, PluginError> {
            let conn = db::open(&db_path)?;
            let now = sign::now() as i64;
            conn.execute("UPDATE vessel_plugins SET status='approved', updated_at=?1 WHERE id=?2", params![now, id_owned])?;
            fetch_record(&conn, &id_owned)?.ok_or_else(|| PluginError::NotFound("没有这个插件".into()))
        }).await.map_err(|_| PluginError::Unavailable("更新插件状态失败".into()))??;

        self.spawn_supervised_locked(updated, true).await?;
        self.view_of(id)
    }

    pub(crate) async fn stop(self: &Arc<Self>, id: &str) -> Result<PluginView, PluginError> {
        if !valid_plugin_id(id) {
            return Err(PluginError::Invalid("插件 ID 格式不合法".into()));
        }
        let _guard = self.lifecycle.lock().await;
        let rec = {
            let db_path = self.db.clone();
            let id = id.to_owned();
            tokio::task::spawn_blocking(move || {
                let conn = db::open(&db_path)?;
                fetch_record(&conn, &id)
            }).await.map_err(|_| PluginError::Unavailable("读取插件失败".into()))??
        }.ok_or_else(|| PluginError::NotFound("没有这个插件".into()))?;

        if matches!(rec.status, PluginStatus::Pending | PluginStatus::Rejected | PluginStatus::Revoked) {
            return Err(PluginError::Conflict(format!("插件状态为 {}，不可停止", rec.status.as_str())));
        }
        // 先立刻撤销内存令牌并等待在途 bvp_ 派发退出读锁，再落盘状态并停进程。
        let pid = self.take_pid_and_revoke(id);
        self.drain_in_flight_dispatches().await;
        let db_path = self.db.clone();
        let id_owned = id.to_owned();
        tokio::task::spawn_blocking(move || -> Result<(), PluginError> {
            let conn = db::open(&db_path)?;
            let now = sign::now() as i64;
            conn.execute("UPDATE vessel_plugins SET status='stopped', updated_at=?1 WHERE id=?2", params![now, id_owned])?;
            Ok(())
        }).await.map_err(|_| PluginError::Unavailable("更新插件状态失败".into()))??;

        self.stop_task_locked(id, pid).await;
        self.view_of(id)
    }

    pub(crate) async fn revoke(self: &Arc<Self>, id: &str, _owner_id: &str) -> Result<PluginView, PluginError> {
        if !valid_plugin_id(id) {
            return Err(PluginError::Invalid("插件 ID 格式不合法".into()));
        }
        let _guard = self.lifecycle.lock().await;
        let exists = {
            let db_path = self.db.clone();
            let id = id.to_owned();
            tokio::task::spawn_blocking(move || -> Result<bool, PluginError> {
                let conn = db::open(&db_path)?;
                Ok(fetch_record(&conn, &id)?.is_some())
            }).await.map_err(|_| PluginError::Unavailable("读取插件失败".into()))??
        };
        if !exists {
            return Err(PluginError::NotFound("没有这个插件".into()));
        }

        // 先立刻撤销内存令牌并等待全部在途 bvp_ 派发结束，再持久化 revoked 并停进程。
        let pid = self.take_pid_and_revoke(id);
        self.drain_in_flight_dispatches().await;
        let db_path = self.db.clone();
        let id_owned = id.to_owned();
        tokio::task::spawn_blocking(move || -> Result<(), PluginError> {
            let conn = db::open(&db_path)?;
            let now = sign::now() as i64;
            conn.execute("UPDATE vessel_plugins SET status='revoked', updated_at=?1 WHERE id=?2", params![now, id_owned])?;
            Ok(())
        }).await.map_err(|_| PluginError::Unavailable("撤销插件失败".into()))??;

        self.stop_task_locked(id, pid).await;
        self.view_of(id)
    }

    pub(crate) async fn start_resident_plugins(self: &Arc<Self>) {
        let _guard = self.lifecycle.lock().await;
        let state_clean = self.state.clone();
        let active_tasks: BTreeSet<String> = {
            let tasks = self.tasks.lock().await;
            tasks.iter().filter(|(_, t)| !t.handle.is_finished()).map(|(id, _)| id.clone()).collect()
        };
        let active_gens: HashMap<String, u64> = {
            let rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
            rt.iter()
                .filter(|(id, slot)| slot.pid.is_some() || slot.healthy || active_tasks.contains(*id))
                .map(|(id, slot)| (id.clone(), slot.generation))
                .collect()
        };
        let db_path = self.db.clone();
        let rows = match tokio::task::spawn_blocking(move || -> Result<Vec<PluginRecord>, PluginError> {
            cleanup_stale_exec_dir(&state_clean, &active_gens);
            let conn = db::open(&db_path)?;
            let now = sign::now() as i64;
            // 非驻留插件在宿主重启后不再运行，复位其陈旧的 running 状态为 stopped。
            conn.execute(
                "UPDATE vessel_plugins SET status='stopped', updated_at=?1 WHERE resident = 0 AND status = 'running'",
                params![now],
            )?;
            let sql = format!(
                "SELECT {SELECT_COLS} FROM vessel_plugins WHERE resident = 1 AND status IN ('approved','running') ORDER BY created_at ASC"
            );
            let mut stmt = conn.prepare(&sql)?;
            let list = stmt.query_map([], decode_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(list)
        }).await {
            Ok(Ok(rows)) => rows,
            Ok(Err(e)) => {
                eprintln!("常驻插件读取失败：{}", e.status_and_message().1);
                return;
            }
            Err(_) => return,
        };

        for rec in rows {
            if active_tasks.contains(&rec.id) {
                continue;
            }
            let id = rec.id.clone();
            let state = self.state.clone();
            let ep = rec.entrypoint.clone();
            let sha = rec.sha256.clone();
            let check = tokio::task::spawn_blocking(move || verify_binary(&state, &id, &ep, &sha)).await;
            match check {
                Ok(Ok(_)) => {
                    if let Err(e) = self.spawn_supervised_locked(rec, false).await {
                        eprintln!("常驻插件拉起失败：{}", e.status_and_message().1);
                    }
                }
                Ok(Err(e)) => {
                    let msg = e.status_and_message().1.to_owned();
                    eprintln!("常驻插件 {} 启动前校验失败，已置 crashed：{msg}", rec.id);
                    set_db_status_if_active(&self.db, &rec.id, PluginStatus::Crashed);
                    let generation = self.next_gen.fetch_add(1, Ordering::Relaxed) + 1;
                    let mut rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
                    rt.insert(rec.id.clone(), RuntimeSlot {
                        generation,
                        port: None,
                        pid: None,
                        restarts: 0,
                        last_error: Some(msg),
                        token: None,
                        capabilities: rec.capabilities,
                        projects: rec.projects,
                        approved_by: rec.approved_by.unwrap_or_default(),
                        healthy: false,
                    });
                }
                Err(_) => {}
            }
        }
    }

    pub(crate) async fn shutdown_all(self: &Arc<Self>) {
        let _guard = self.lifecycle.lock().await;
        let drained: Vec<(String, SupervisedTask)> = {
            let mut tasks = self.tasks.lock().await;
            tasks.drain().collect()
        };
        let mut pids = Vec::new();
        for (id, task) in &drained {
            if let Some(pid) = self.take_pid_and_revoke(id) {
                pids.push(pid);
            }
            let _ = task.stop_tx.send(true);
        }
        self.drain_in_flight_dispatches().await;
        for (_, mut task) in drained {
            if tokio::time::timeout(Duration::from_secs(5), &mut task.handle).await.is_err() {
                task.handle.abort();
                let _ = task.handle.await;
            }
        }
        for pid in pids {
            force_kill_pgid(pid);
        }
    }

    pub(crate) fn authenticate_plugin_token(&self, token: &str) -> Option<RunningPluginGrant> {
        if !valid_plugin_token_shape(token) {
            return None;
        }
        let runtime = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
        for (plugin_id, slot) in runtime.iter() {
            if !slot.healthy {
                continue;
            }
            if let Some(expected) = slot.token.as_deref() && sign::same(expected, token) {
                return Some(RunningPluginGrant {
                    plugin_id: plugin_id.clone(),
                    generation: slot.generation,
                    capabilities: slot.capabilities.clone(),
                    projects: slot.projects.clone(),
                    approved_by: slot.approved_by.clone(),
                });
            }
        }
        None
    }

    /// 返回当前常驻插件内存态运行时令牌（只读副本），仅供顶层出站 503 熔断层防泄露拦截。
    pub(crate) fn active_runtime_tokens(&self) -> Vec<String> {
        let runtime = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
        let mut tokens: Vec<String> = runtime
            .values()
            .filter_map(|slot| slot.token.as_deref())
            .map(str::trim)
            .filter(|tok| tok.len() >= 12)
            .map(str::to_owned)
            .collect();
        tokens.sort();
        tokens.dedup();
        tokens
    }

    pub(crate) async fn proxy(
        &self,
        plugin_id: &str,
        method: Method,
        rest_path: &str,
        query: &str,
        body: Body,
        content_type: Option<&str>,
        member_id: &str,
        project_id: Option<&str>,
        role: &str,
    ) -> Result<Response<Body>, PluginError> {
        if !valid_plugin_id(plugin_id) {
            return Err(PluginError::Invalid("插件 ID 格式不合法".into()));
        }
        if !matches!(method, Method::GET | Method::HEAD | Method::POST) {
            return Err(PluginError::Forbidden("插件代理仅支持 GET/HEAD/POST".into()));
        }
        let db_path = self.db.clone();
        let pid_owned = plugin_id.to_owned();
        let rec = tokio::task::spawn_blocking(move || {
            let conn = db::open(&db_path)?;
            fetch_record(&conn, &pid_owned)
        }).await.map_err(|_| PluginError::Unavailable("读取插件状态失败".into()))??
            .ok_or_else(|| PluginError::NotFound("没有这个插件".into()))?;
        if !rec.capabilities.contains(&Capability::UiPanel) {
            return Err(PluginError::Forbidden("该插件未获 ui_panel 权限".into()));
        }
        if rec.status != PluginStatus::Running {
            return Err(PluginError::Unavailable("插件未运行或已停用".into()));
        }
        let (port, pid) = {
            let rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
            rt.get(plugin_id)
                .and_then(|s| s.healthy.then(|| Some((s.port?, s.pid?))).flatten())
        }.ok_or_else(|| PluginError::Unavailable("插件未运行或尚未就绪".into()))?;

        if !(self.port_min..=self.port_max).contains(&port) {
            return Err(PluginError::Forbidden("插件端口超出受控回环范围".into()));
        }
        if !verify_loopback_listener_owner(port, pid) {
            return Err(PluginError::BadGateway("插件回环监听端点归属核验失败".into()));
        }
        let suffix = validate_proxy_path(rest_path, query)?;
        let raw_uri = format!("http://127.0.0.1:{port}{suffix}");
        let uri: http::Uri = raw_uri.parse().map_err(|_| PluginError::Invalid("插件代理 URI 无效".into()))?;
        if uri.host() != Some("127.0.0.1") || uri.port_u16() != Some(port) {
            return Err(PluginError::Forbidden("禁止非回环目标代理".into()));
        }

        let body_bytes = if method == Method::POST {
            to_bytes(body, PROXY_MAX_REQ_BYTES).await
                .map_err(|_| PluginError::Limit("插件代理请求体超过 128 KB 上限".into()))?
        } else {
            bytes::Bytes::new()
        };

        let mut req_builder = http::Request::builder()
            .method(method.clone())
            .uri(uri)
            .header("x-bridge-member", member_id)
            .header("x-bridge-project", project_id.unwrap_or(""))
            .header("x-bridge-role", role);
        if let Some(ct) = content_type
            && !ct.is_empty() && ct.len() <= 128 && ct.is_ascii() && !ct.chars().any(char::is_control)
        {
            req_builder = req_builder.header("content-type", ct);
        }
        let upstream_req = req_builder.body(Body::from(body_bytes))
            .map_err(|_| PluginError::Invalid("构造插件代理请求失败".into()))?;

        let deadline = Instant::now() + PROXY_TIMEOUT;
        let resp = tokio::time::timeout(PROXY_TIMEOUT, self.client.request(upstream_req))
            .await
            .map_err(|_| PluginError::TimedOut("插件响应超时".into()))?
            .map_err(|e| PluginError::BadGateway(format!("插件回环服务不可达：{e}")))?;

        let status = resp.status();
        if status.is_informational() {
            return Err(PluginError::BadGateway("插件返回非法 1xx 响应".into()));
        }
        let resp_ct = resp.headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .filter(|s| !s.is_empty() && s.len() <= 128 && s.is_ascii() && !s.chars().any(char::is_control))
            .unwrap_or("application/octet-stream")
            .to_owned();

        let no_body_status = matches!(status, StatusCode::NO_CONTENT | StatusCode::NOT_MODIFIED);
        let payload = if no_body_status {
            Vec::new()
        } else {
            let remaining = deadline.saturating_duration_since(Instant::now());
            tokio::time::timeout(remaining, async {
                let mut collected = Vec::new();
                let mut stream = resp.into_body();
                while let Some(frame) = stream.frame().await {
                    let frame = frame.map_err(|_| PluginError::BadGateway("读取插件响应失败".into()))?;
                    if let Ok(data) = frame.into_data() {
                        if collected.len().saturating_add(data.len()) > PROXY_MAX_RESP_BYTES {
                            return Err(PluginError::BadGateway("插件响应体超过 2 MiB 上限".into()));
                        }
                        collected.extend_from_slice(&data);
                    }
                }
                Ok::<Vec<u8>, PluginError>(collected)
            }).await.map_err(|_| PluginError::TimedOut("读取插件响应超时".into()))??
        };

        let mut builder = Response::builder()
            .status(status)
            .header("x-content-type-options", "nosniff")
            .header("cache-control", "no-store")
            .header("content-security-policy", "default-src 'none'; sandbox; frame-ancestors 'none'");
        if no_body_status {
            return Ok(builder.body(Body::empty()).unwrap());
        }
        builder = builder
            .header("content-type", HeaderValue::from_str(&resp_ct).unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")))
            .header("content-length", payload.len());
        if method == Method::HEAD {
            return Ok(builder.body(Body::empty()).unwrap());
        }
        Ok(builder.body(Body::from(payload)).unwrap())
    }

    fn view_of(&self, id: &str) -> Result<PluginView, PluginError> {
        let rec = self.get(id)?.ok_or_else(|| PluginError::NotFound("没有这个插件".into()))?;
        let rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
        Ok(self.decorate(rec, rt.get(id)))
    }

    fn take_pid_and_revoke(&self, id: &str) -> Option<u32> {
        let mut rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
        let slot = rt.get_mut(id)?;
        let pid = slot.pid.take();
        slot.token = None;
        slot.healthy = false;
        slot.port = None;
        pid
    }

    async fn stop_task_locked(&self, id: &str, known_pid: Option<u32>) {
        let pid = known_pid.or_else(|| {
            let rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
            rt.get(id).and_then(|s| s.pid)
        });
        let existing = {
            let mut tasks = self.tasks.lock().await;
            tasks.remove(id)
        };
        if let Some(mut task) = existing {
            let _ = task.stop_tx.send(true);
            if tokio::time::timeout(Duration::from_secs(5), &mut task.handle).await.is_err() {
                task.handle.abort();
                let _ = task.handle.await;
                if let Some(pid) = pid {
                    force_kill_pgid(pid);
                }
            }
        }
    }

    async fn spawn_supervised_locked(self: &Arc<Self>, rec: PluginRecord, wait_startup: bool) -> Result<(), PluginError> {
        let data_dir = ensure_plugin_data_dir(&self.state, &rec.id)?;
        let token = rec.capabilities.contains(&Capability::DispatchSubtasks).then(fresh_plugin_token);
        let approved_by = rec.approved_by.clone().unwrap_or_default();
        let generation = self.next_gen.fetch_add(1, Ordering::Relaxed) + 1;
        {
            let mut rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
            rt.insert(rec.id.clone(), RuntimeSlot {
                generation,
                port: None,
                pid: None,
                restarts: 0,
                last_error: None,
                token: token.clone(),
                capabilities: rec.capabilities.clone(),
                projects: rec.projects.clone(),
                approved_by,
                healthy: false,
            });
        }

        let (stop_tx, stop_rx) = watch::channel(false);
        let (startup_tx, mut startup_rx) = watch::channel(StartupState::Starting);
        let mgr = self.clone();
        let plugin_id = rec.id.clone();
        let handle = tokio::spawn(async move {
            mgr.supervise_loop(rec, generation, data_dir, token, stop_rx, startup_tx).await;
        });
        {
            let mut tasks = self.tasks.lock().await;
            tasks.insert(plugin_id, SupervisedTask { stop_tx, handle });
        }

        if wait_startup {
            let _ = tokio::time::timeout(STARTUP_WAIT_BUDGET, async {
                while *startup_rx.borrow() == StartupState::Starting {
                    if startup_rx.changed().await.is_err() {
                        break;
                    }
                }
            }).await;
        }
        Ok(())
    }

    async fn supervise_loop(
        self: Arc<Self>,
        rec: PluginRecord,
        generation: u64,
        data_dir: PathBuf,
        token: Option<String>,
        mut stop_rx: watch::Receiver<bool>,
        startup_tx: watch::Sender<StartupState>,
    ) {
        let mut fast_crashes: VecDeque<Instant> = VecDeque::new();
        let mut backoff_step: u32 = 0;
        let mut startup_sent = false;
        let mut excluded_ports: BTreeSet<u16> = BTreeSet::new();
        let mut startup_bind_retries: u32 = 0;
        let mut busy_exec_retries = 0;

        loop {
            if *stop_rx.borrow() {
                break;
            }
            let db_ok = {
                let db_path = self.db.clone();
                let id = rec.id.clone();
                tokio::task::spawn_blocking(move || {
                    db::open(&db_path).ok().and_then(|c| fetch_record(&c, &id).ok().flatten())
                        .is_some_and(|r| matches!(r.status, PluginStatus::Approved | PluginStatus::Running))
                }).await.unwrap_or(false)
            };
            if !db_ok || *stop_rx.borrow() {
                break;
            }

            // 每次启动/重启子进程前边校验 SHA-256 边写入宿主独占 0700 私有执行副本（消除 TOCTOU）。
            let stage_res = {
                let state = self.state.clone();
                let id = rec.id.clone();
                let ep = rec.entrypoint.clone();
                let sha = rec.sha256.clone();
                tokio::task::spawn_blocking(move || stage_verified_binary(&state, &id, &ep, &sha, generation)).await
            };
            let staged_bin = match stage_res {
                Ok(Ok(staged)) => staged,
                Ok(Err(e)) => {
                    if !*stop_rx.borrow() {
                        let msg = e.status_and_message().1.to_owned();
                        self.mark_crashed(&rec.id, generation, msg);
                        if !startup_sent { let _ = startup_tx.send(StartupState::Failed); }
                    }
                    break;
                }
                Err(_) => {
                    if !*stop_rx.borrow() {
                        self.mark_crashed(&rec.id, generation, "二进制校验任务中断".into());
                        if !startup_sent { let _ = startup_tx.send(StartupState::Failed); }
                    }
                    break;
                }
            };

            if *stop_rx.borrow() {
                break;
            }

            let port = match self.allocate_and_reserve_port(&rec.id, generation, &excluded_ports) {
                Ok(port) => port,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => break,
                Err(e) => {
                    excluded_ports.clear();
                    startup_bind_retries = 0;
                    let msg = format!("分配回环端口失败：{e}");
                    if self.record_crash(&rec.id, generation, msg, None, &mut fast_crashes, &mut backoff_step, &mut stop_rx).await {
                        if !startup_sent { let _ = startup_tx.send(StartupState::Failed); }
                        break;
                    }
                    continue;
                }
            };

            let health_nonce = sign::hex(&sign::random(16));
            let mut cmd = tokio::process::Command::new(staged_bin.path());
            cmd.env_clear()
                .env("BRIDGE_PLUGIN_ID", &rec.id)
                .env("BRIDGE_PLUGIN_PORT", port.to_string())
                .env("BRIDGE_PLUGIN_HEALTH_NONCE", &health_nonce)
                .env("BRIDGE_VESSEL_URL", &self.vessel_url)
                .env("BRIDGE_PLUGIN_STATE_DIR", &data_dir)
                .env("BRIDGE_PLUGIN_PROJECTS", rec.projects.join(","))
                .current_dir(&data_dir)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true);
            #[cfg(unix)]
            {
                cmd.env("PATH", "/usr/bin:/bin");
                cmd.process_group(0);
            }
            #[cfg(windows)]
            {
                for key in ["SYSTEMROOT", "SystemRoot", "COMSPEC", "ComSpec", "PATH"] {
                    if let Some(val) = std::env::var_os(key) {
                        cmd.env(key, val);
                    }
                }
            }
            if let Some(ref tok) = token {
                cmd.env("BRIDGE_PLUGIN_TOKEN", tok);
            }

            if *stop_rx.borrow() {
                self.release_reserved_port(&rec.id, generation);
                break;
            }

            let mut child = match cmd.spawn() {
                Ok(child) => {
                    busy_exec_retries = 0;
                    child
                }
                Err(e) => {
                    self.release_reserved_port(&rec.id, generation);
                    drop(staged_bin);
                    // ETXTBSY occurs before exec. Another fork may briefly hold the writer
                    // until close-on-exec. Recheck approval and stage fresh bytes on each retry.
                    if e.kind() == io::ErrorKind::ExecutableFileBusy && busy_exec_retries < MAX_BUSY_EXEC_RETRIES {
                        let pause = Duration::from_millis(10 << busy_exec_retries);
                        busy_exec_retries += 1;
                        tokio::select! {
                            _ = stop_rx.changed() => break,
                            _ = tokio::time::sleep(pause) => continue,
                        }
                    }
                    busy_exec_retries = 0;
                    excluded_ports.clear();
                    startup_bind_retries = 0;
                    let msg = format!("启动插件进程失败：{e}");
                    if self.record_crash(&rec.id, generation, msg, None, &mut fast_crashes, &mut backoff_step, &mut stop_rx).await {
                        if !startup_sent { let _ = startup_tx.send(StartupState::Failed); }
                        break;
                    }
                    continue;
                }
            };
            let mut pg_guard = ChildGroupGuard(child.id());

            let pid = child.id();
            {
                let mut rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(slot) = rt.get_mut(&rec.id).filter(|s| s.generation == generation) {
                    slot.pid = pid;
                    slot.port = Some(port);
                    slot.healthy = false;
                }
            }

            // 等待 /health 就绪（probe_health 放入 select! 与 stop_rx 和 child.wait 竞争）
            let start_deadline = tokio::time::Instant::now() + HEALTH_STARTUP_TIMEOUT;
            let mut became_healthy = false;
            let mut stop_requested = false;
            let mut child_exited_early = false;
            let mut port_hijacked = false;
            let mut exit_reason = String::new();

            loop {
                if *stop_rx.borrow() {
                    stop_requested = true;
                    kill_child_group(&mut child, &mut pg_guard).await;
                    break;
                }
                if tokio::time::Instant::now() >= start_deadline {
                    exit_reason = "启动健康检查 /health 超时".into();
                    kill_child_group(&mut child, &mut pg_guard).await;
                    break;
                }
                let probe_ok = tokio::select! {
                    changed = stop_rx.changed() => {
                        if changed.is_err() || *stop_rx.borrow() {
                            stop_requested = true;
                            kill_child_group(&mut child, &mut pg_guard).await;
                            break;
                        }
                        false
                    }
                    status = child.wait() => {
                        pg_guard.disarm();
                        child_exited_early = true;
                        exit_reason = match status {
                            Ok(st) => format!("插件启动阶段退出（{st}）"),
                            Err(e) => format!("等待插件进程失败：{e}"),
                        };
                        break;
                    }
                    ok = probe_health(&self.client, port, &health_nonce, Duration::from_secs(1)) => ok,
                };
                if probe_ok {
                    if *stop_rx.borrow() {
                        stop_requested = true;
                        kill_child_group(&mut child, &mut pg_guard).await;
                        break;
                    }
                    if pid.is_some_and(|p| verify_loopback_listener_owner(port, p)) {
                        became_healthy = true;
                        break;
                    }
                    port_hijacked = true;
                    exit_reason = "插件回环端口被其他进程占用（端点归属核验失败）".into();
                    kill_child_group(&mut child, &mut pg_guard).await;
                    break;
                }
                tokio::select! {
                    changed = stop_rx.changed() => {
                        if changed.is_err() || *stop_rx.borrow() {
                            stop_requested = true;
                            kill_child_group(&mut child, &mut pg_guard).await;
                            break;
                        }
                    }
                    status = child.wait() => {
                        pg_guard.disarm();
                        child_exited_early = true;
                        exit_reason = match status {
                            Ok(st) => format!("插件启动阶段退出（{st}）"),
                            Err(e) => format!("等待插件进程失败：{e}"),
                        };
                        break;
                    }
                    _ = tokio::time::sleep(HEALTH_POLL_INTERVAL) => {}
                }
            }

            if stop_requested {
                self.release_reserved_port(&rec.id, generation);
                break;
            }
            if !became_healthy {
                self.release_reserved_port(&rec.id, generation);
                drop(staged_bin);
                let span = usize::from(self.port_max - self.port_min) + 1;
                if (child_exited_early || port_hijacked)
                    && startup_bind_retries < MAX_PORT_REALLOC_RETRIES
                    && excluded_ports.len() + 1 < span
                {
                    // 若探活释放后被外部进程抢占导致子进程启动即退出或端点归属不符，排除冲突口并立即换口重试
                    excluded_ports.insert(port);
                    startup_bind_retries += 1;
                    continue;
                }
                excluded_ports.clear();
                startup_bind_retries = 0;
                if !startup_sent {
                    startup_sent = true;
                    let _ = startup_tx.send(StartupState::Failed);
                }
                if self.record_crash(&rec.id, generation, exit_reason, None, &mut fast_crashes, &mut backoff_step, &mut stop_rx).await {
                    break;
                }
                continue;
            }

            excluded_ports.clear();
            startup_bind_retries = 0;

            // 置 healthy=true 前最后一次复检 stop_rx
            if *stop_rx.borrow() {
                kill_child_group(&mut child, &mut pg_guard).await;
                break;
            }

            let healthy_since = Instant::now();
            {
                let mut rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(slot) = rt.get_mut(&rec.id).filter(|s| s.generation == generation) {
                    slot.port = Some(port);
                    slot.pid = child.id();
                    slot.healthy = true;
                    slot.last_error = None;
                }
            }
            set_db_status_if_active(&self.db, &rec.id, PluginStatus::Running);
            if !startup_sent {
                startup_sent = true;
                let _ = startup_tx.send(StartupState::Running);
            }

            // 持续看护
            let mut ticker = tokio::time::interval_at(
                tokio::time::Instant::now() + HEALTH_PERIODIC_INTERVAL,
                HEALTH_PERIODIC_INTERVAL,
            );
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut missed_health = 0_u32;

            let runtime_reason = loop {
                tokio::select! {
                    changed = stop_rx.changed() => {
                        if changed.is_err() || *stop_rx.borrow() {
                            stop_requested = true;
                            kill_child_group(&mut child, &mut pg_guard).await;
                            break String::new();
                        }
                    }
                    status = child.wait() => {
                        pg_guard.disarm();
                        break match status {
                            Ok(st) => format!("插件异常退出（{st}）"),
                            Err(e) => format!("插件进程监控异常：{e}"),
                        };
                    }
                    _ = ticker.tick() => {
                        let ok = tokio::select! {
                            changed = stop_rx.changed() => {
                                if changed.is_err() || *stop_rx.borrow() {
                                    stop_requested = true;
                                    kill_child_group(&mut child, &mut pg_guard).await;
                                    break String::new();
                                }
                                true
                            }
                            status = child.wait() => {
                                pg_guard.disarm();
                                break match status {
                                    Ok(st) => format!("插件异常退出（{st}）"),
                                    Err(e) => format!("插件进程监控异常：{e}"),
                                };
                            }
                            res = probe_health(&self.client, port, &health_nonce, Duration::from_secs(3)) => {
                                res && pid.is_some_and(|p| verify_loopback_listener_owner(port, p))
                            }
                        };
                        if ok {
                            missed_health = 0;
                        } else {
                            missed_health += 1;
                            if missed_health >= 3 {
                                kill_child_group(&mut child, &mut pg_guard).await;
                                break "插件连续 3 次健康检查失败".into();
                            }
                        }
                    }
                }
            };

            drop(staged_bin);
            if stop_requested {
                break;
            }
            if self.record_crash(
                &rec.id,
                generation,
                runtime_reason,
                Some(healthy_since),
                &mut fast_crashes,
                &mut backoff_step,
                &mut stop_rx,
            ).await {
                break;
            }
        }

        // 仅在仍属本代次时清理易失槽位，绝不误清后续新启动代次的状态
        let mut rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(slot) = rt.get_mut(&rec.id).filter(|s| s.generation == generation) {
            slot.pid = None;
            slot.port = None;
            slot.healthy = false;
            slot.token = None;
        }
    }

    fn mark_crashed(&self, id: &str, generation: u64, msg: String) {
        let matched = {
            let mut rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(slot) = rt.get_mut(id).filter(|s| s.generation == generation) {
                slot.pid = None;
                slot.port = None;
                slot.healthy = false;
                slot.token = None;
                slot.last_error = Some(msg);
                true
            } else {
                false
            }
        };
        if matched {
            set_db_status_if_active(&self.db, id, PluginStatus::Crashed);
        }
    }

    /// 返回 `true` 表示触发熔断或收到停止信号，应结束看护循环。
    async fn record_crash(
        &self,
        id: &str,
        generation: u64,
        reason: String,
        healthy_since: Option<Instant>,
        fast_crashes: &mut VecDeque<Instant>,
        backoff_step: &mut u32,
        stop_rx: &mut watch::Receiver<bool>,
    ) -> bool {
        let now = Instant::now();
        if healthy_since.is_some_and(|t| now.duration_since(t) >= FAST_CRASH_WINDOW) {
            fast_crashes.clear();
            *backoff_step = 0;
        }
        fast_crashes.push_back(now);
        while fast_crashes.front().is_some_and(|t| now.duration_since(*t) > FAST_CRASH_WINDOW) {
            fast_crashes.pop_front();
        }
        if fast_crashes.len() >= FAST_CRASH_LIMIT {
            self.mark_crashed(id, generation, format!("60 秒内连续崩溃 {} 次已熔断：{reason}", fast_crashes.len()));
            return true;
        }
        {
            let mut rt = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(slot) = rt.get_mut(id).filter(|s| s.generation == generation) {
                slot.pid = None;
                slot.port = None;
                slot.healthy = false;
                slot.restarts = slot.restarts.saturating_add(1);
                slot.last_error = Some(reason);
            }
        }
        let delay = Duration::from_secs(1u64 << (*backoff_step).min(4));
        *backoff_step = backoff_step.saturating_add(1);
        tokio::select! {
            changed = stop_rx.changed() => changed.is_err() || *stop_rx.borrow(),
            _ = tokio::time::sleep(delay) => false,
        }
    }
}

/// 辅助构造对外错误 JSON。
pub(crate) fn error_json(err: &PluginError) -> (u16, Value) {
    let (code, msg) = err.status_and_message();
    (code, json!({"ok": false, "error": msg}))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let root = platform::preferred_tmp_dir().join(format!("vessel-plugins-{tag}-{}", sign::hex(&sign::random(6))));
            fs::create_dir_all(&root).unwrap();
            let _ = platform::set_mode(&root, 0o700);
            Self(root)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn mkdir_700(path: &Path) {
        fs::create_dir_all(path).unwrap();
        let _ = platform::set_mode(path, 0o700);
    }

    fn sha256_bytes(bytes: &[u8]) -> String {
        sign::hex(&Sha256::digest(bytes))
    }

    fn test_mgr(db_path: PathBuf, state: PathBuf) -> Arc<PluginManager> {
        PluginManager::new(
            db_path,
            state,
            "http://127.0.0.1:8791".into(),
            vec!["127.0.0.1".parse().unwrap()],
            (DEFAULT_PLUGIN_PORT_MIN, DEFAULT_PLUGIN_PORT_MAX),
            Privacy::new(vec![]),
        ).unwrap()
    }

    #[test]
    fn validates_plugin_ids_entrypoints_proxy_paths_and_binary_permissions() {
        for ok in ["ab", "demo-plugin", "my_tool_01"] {
            assert!(valid_plugin_id(ok), "{ok}");
        }
        for bad in ["", "a", "1bad", "Upper", "a/b", "weekly", "daily", "radar", "chat", "knowledge", "cards", "core", "pod", "files", ".env"] {
            assert!(!valid_plugin_id(bad), "{bad}");
        }
        for ok in ["run", "bin/plugin", "dist/server.py"] {
            assert!(valid_entrypoint(ok), "{ok}");
        }
        for bad in ["", "/abs", "a/", "../escape", "a/../b", "a\\b", ".env", "bin/secret.key", "a\nb"] {
            assert!(!valid_entrypoint(bad), "{bad}");
        }

        // #19 P0-2: percent-encoded path traversal and smuggling must be blocked.
        assert_eq!(validate_proxy_path("panel/summary", "project=alpha&k=v").unwrap(), "/panel/summary?project=alpha&k=v");
        assert_eq!(validate_proxy_path("my%20panel/info", "").unwrap(), "/my%20panel/info");
        for bad in [
            "../admin",
            "%2e%2e/admin",
            "%2E%2E/admin",
            "panel/..%2f..%2fsecret",
            "panel/%2e%2e%2fsecret",
            "a%5c..%5cb",
            "a%00b",
            "a%0d%0ab",
            "%252e%252e/admin",
            "panel%3fx=1",
            "panel%23frag",
            "panel%40evil",
            "panel/%zz",
        ] {
            assert!(matches!(validate_proxy_path(bad, ""), Err(PluginError::Invalid(_))), "expected reject: {bad}");
        }
        assert!(matches!(validate_proxy_path("ok", "a=1%0d%0ab=2"), Err(PluginError::Invalid(_))));
        assert!(matches!(validate_proxy_path("ok", "a=1%00"), Err(PluginError::Invalid(_))));

        // #19 P0-3: symlinks, hardlinks, group/world-writable dir or binary must be rejected.
        let tmp = TempDir::new("verify");
        let plugins_root = tmp.0.join("plugins");
        let plugin_dir = plugins_root.join("demo-tool");
        mkdir_700(&plugins_root);
        mkdir_700(&plugin_dir);
        let bin = plugin_dir.join("run.sh");
        fs::write(&bin, b"#!/bin/sh\necho ok\n").unwrap();
        platform::set_mode(&bin, 0o700).unwrap();
        let good_sha = sha256_bytes(b"#!/bin/sh\necho ok\n");
        assert!(verify_binary(&tmp.0, "demo-tool", "run.sh", &good_sha).is_ok());
        assert!(matches!(verify_binary(&tmp.0, "demo-tool", "run.sh", &"0".repeat(64)), Err(PluginError::Conflict(_))));

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            // Group-writable state dir rejected
            platform::set_mode(&tmp.0, 0o775).unwrap();
            assert!(matches!(verify_binary(&tmp.0, "demo-tool", "run.sh", &good_sha), Err(PluginError::Forbidden(_))));
            platform::set_mode(&tmp.0, 0o700).unwrap();
            // Group-writable binary rejected
            platform::set_mode(&bin, 0o770).unwrap();
            assert!(matches!(verify_binary(&tmp.0, "demo-tool", "run.sh", &good_sha), Err(PluginError::Forbidden(_))));
            platform::set_mode(&bin, 0o700).unwrap();
            // Group-writable plugin dir rejected
            platform::set_mode(&plugin_dir, 0o775).unwrap();
            assert!(matches!(verify_binary(&tmp.0, "demo-tool", "run.sh", &good_sha), Err(PluginError::Forbidden(_))));
            platform::set_mode(&plugin_dir, 0o700).unwrap();
            // Symlink and hardlink rejected
            let outside = tmp.0.join("outside.bin");
            fs::write(&outside, b"outside").unwrap();
            platform::set_mode(&outside, 0o700).unwrap();
            let out_sha = sha256_bytes(b"outside");
            symlink(&outside, plugin_dir.join("sym.bin")).unwrap();
            assert!(matches!(verify_binary(&tmp.0, "demo-tool", "sym.bin", &out_sha), Err(PluginError::Forbidden(_))));
            fs::hard_link(&outside, plugin_dir.join("hard.bin")).unwrap();
            assert!(matches!(verify_binary(&tmp.0, "demo-tool", "hard.bin", &out_sha), Err(PluginError::Forbidden(_))));
        }

        // SHA-256 mismatch during staging fails before sync and removes staging file.
        assert!(matches!(
            stage_verified_binary(&tmp.0, "demo-tool", "run.sh", &"0".repeat(64), 1),
            Err(PluginError::Conflict(_))
        ));
        assert_eq!(fs::read_dir(tmp.0.join("plugin-exec/demo-tool")).unwrap().count(), 0);

        // #19 P1-2: corrupt JSON in DB must fail closed instead of defaulting projects to [].
        let db_path = tmp.0.join("corrupt.db");
        initialize(&db_path).unwrap();
        let conn = db::open(&db_path).unwrap();
        conn.execute(
            "INSERT INTO vessel_plugins VALUES ('bad-json','n','1.0','d','a','run.sh',?1,'[]','NOT-JSON',0,'pending',NULL,NULL,1,1)",
            params![good_sha],
        ).unwrap();
        assert!(fetch_record(&conn, "bad-json").is_err());
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn full_resident_plugin_lifecycle_proxy_token_and_revoke() {
        let tmp = TempDir::new("e2e");
        let db_path = tmp.0.join("vessel.db");
        let plugins_root = tmp.0.join("plugins");
        let plugin_dir = plugins_root.join("sample-bot");
        mkdir_700(&plugins_root);
        mkdir_700(&plugin_dir);
        let token_dump = tmp.0.join("plugin-data/sample-bot/token.txt");

        let script = r#"#!/usr/bin/python3
import http.server, json, os, socketserver

port = int(os.environ["BRIDGE_PLUGIN_PORT"])
state_dir = os.environ["BRIDGE_PLUGIN_STATE_DIR"]
tok = os.environ.get("BRIDGE_PLUGIN_TOKEN", "")
with open(os.path.join(state_dir, "token.txt"), "w", encoding="utf-8") as f:
    f.write(tok)

class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):
        pass
    def do_GET(self):
        if self.path == "/health":
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(b'{"ok":true}')
            return
        if self.path == "/empty":
            self.send_response(204)
            self.end_headers()
            return
        payload = json.dumps({
            "path": self.path,
            "member": self.headers.get("X-Bridge-Member", ""),
            "project": self.headers.get("X-Bridge-Project", ""),
            "role": self.headers.get("X-Bridge-Role", ""),
            "cookie": self.headers.get("Cookie", ""),
            "auth": self.headers.get("Authorization", ""),
            "plugin_id": os.environ.get("BRIDGE_PLUGIN_ID", ""),
            "projects": os.environ.get("BRIDGE_PLUGIN_PROJECTS", ""),
            "has_token": bool(tok),
        }).encode("utf-8")
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Set-Cookie", "evil=1")
        self.end_headers()
        self.wfile.write(payload)

with socketserver.TCPServer(("127.0.0.1", port), Handler) as httpd:
    httpd.serve_forever()
"#;
        let bin = plugin_dir.join("server.py");
        fs::write(&bin, script.as_bytes()).unwrap();
        platform::set_mode(&bin, 0o700).unwrap();
        let real_sha = sha256_bytes(script.as_bytes());

        let mgr = test_mgr(db_path.clone(), tmp.0.clone());

        // 1. 提交后处于 pending，绝不启动进程；支持最多 40 字版本；拒绝隐私泄露
        let foreign = vec!["secret-other-proj".to_owned()];
        assert!(matches!(
            mgr.submit(SubmitDraft {
                id: "leak-bot".into(), name: "secret-other-proj 插件".into(), version: "1.0".into(),
                description: "ok".into(), entrypoint: "server.py".into(), sha256: real_sha.clone(),
                capabilities: vec![Capability::UiPanel], projects: vec!["alpha".into()], resident: false,
            }, "alice", &foreign),
            Err(PluginError::Forbidden(_))
        ));
        let submitted = mgr.submit(SubmitDraft {
            id: "sample-bot".into(),
            name: "样例插件".into(),
            version: "0.1.0-alpha.build.20261205.verylong38chars".chars().take(40).collect(),
            description: "测试回环插件\n支持多行说明".into(),
            entrypoint: "server.py".into(),
            sha256: real_sha.clone(),
            capabilities: vec![Capability::UiPanel, Capability::DispatchSubtasks],
            projects: vec!["alpha".into()],
            resident: true,
        }, "alice", &foreign).unwrap();
        assert_eq!(submitted.status, PluginStatus::Pending);
        assert!(submitted.pid.is_none());
        assert!(!token_dump.exists());

        // 2. 篡改磁盘二进制后审批必须被拒
        fs::write(&bin, b"#!/usr/bin/python3\nprint('tampered')\n").unwrap();
        platform::set_mode(&bin, 0o700).unwrap();
        assert!(matches!(mgr.approve("sample-bot", &real_sha, "boss", true).await, Err(PluginError::Conflict(_))));
        assert_eq!(mgr.get("sample-bot").unwrap().unwrap().status, PluginStatus::Pending);

        // 3. 恢复正确二进制后，给错确认哈希也被拒
        fs::write(&bin, script.as_bytes()).unwrap();
        platform::set_mode(&bin, 0o700).unwrap();
        assert!(matches!(mgr.approve("sample-bot", &"f".repeat(64), "boss", true).await, Err(PluginError::Conflict(_))));

        // 4. 正确三方 SHA-256 审批，先测 start_now=false 不自动拉起（#18 P1-4），再手动 start
        let approved_only = mgr.approve("sample-bot", &real_sha, "boss", false).await.unwrap();
        assert_eq!(approved_only.status, PluginStatus::Approved);
        assert!(approved_only.pid.is_none());
        let running = mgr.start("sample-bot").await.unwrap();
        assert_eq!(running.status, PluginStatus::Running);
        assert!(running.pid.is_some());
        assert_eq!(running.approved_by.as_deref(), Some("boss"));

        // 5. 反向代理 200，注入安全头 + 严格 CSP，剥离 Set-Cookie，且 204 不含 Content-Length
        let resp = mgr.proxy(
            "sample-bot", Method::GET, "summary", "k=v", Body::empty(), None, "alice", Some("alpha"), "member",
        ).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.headers().get("x-content-type-options").unwrap(), "nosniff");
        assert_eq!(resp.headers().get("cache-control").unwrap(), "no-store");
        assert_eq!(resp.headers().get("content-security-policy").unwrap(), "default-src 'none'; sandbox; frame-ancestors 'none'");
        assert!(resp.headers().get("set-cookie").is_none());
        let body = to_bytes(resp.into_body(), 1 << 16).await.unwrap();
        let json: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["path"], "/summary?k=v");
        assert_eq!(json["member"], "alice");
        assert_eq!(json["project"], "alpha");
        assert_eq!(json["role"], "member");
        assert_eq!(json["has_token"], true);

        let resp204 = mgr.proxy(
            "sample-bot", Method::GET, "empty", "", Body::empty(), None, "alice", Some("alpha"), "member",
        ).await.unwrap();
        assert_eq!(resp204.status(), StatusCode::NO_CONTENT);
        assert!(resp204.headers().get("content-length").is_none());

        // 代理路径穿越（含百分号编码）被拒
        for bad in ["../secret", "%2e%2e/secret", "a/..%2fb"] {
            assert!(matches!(
                mgr.proxy("sample-bot", Method::GET, bad, "", Body::empty(), None, "alice", None, "member").await,
                Err(PluginError::Invalid(_))
            ));
        }

        // 6. 内存态 bvp_ 令牌鉴权（不暴露在 list() 中）
        let listed = mgr.list("boss", true, None).unwrap();
        assert_eq!(listed.len(), 1);
        let tok = fs::read_to_string(&token_dump).unwrap();
        assert!(tok.starts_with("bvp_") && tok.len() == 47);
        assert!(!serde_json::to_string(&listed).unwrap().contains(&tok));

        let grant = mgr.authenticate_plugin_token(&tok).expect("valid bvp token");
        assert_eq!(grant.plugin_id, "sample-bot");
        assert!(grant.capabilities.contains(&Capability::DispatchSubtasks));
        assert_eq!(grant.projects, vec!["alpha".to_owned()]);
        assert_eq!(grant.approved_by, "boss");
        assert!(mgr.allows_token_source_ip("127.0.0.1"));
        assert!(mgr.allows_token_source_ip("::1"));
        assert!(!mgr.allows_token_source_ip("192.0.2.55"));

        // 7. 撤销后进程退出、令牌失效、重启后绝不再拉起
        let revoked = mgr.revoke("sample-bot", "boss").await.unwrap();
        assert_eq!(revoked.status, PluginStatus::Revoked);
        assert!(revoked.pid.is_none());
        assert!(mgr.authenticate_plugin_token(&tok).is_none());
        assert!(matches!(
            mgr.proxy("sample-bot", Method::GET, "", "", Body::empty(), None, "alice", Some("alpha"), "member").await,
            Err(PluginError::Unavailable(_))
        ));

        let mgr2 = test_mgr(db_path, tmp.0.clone());
        mgr2.start_resident_plugins().await;
        assert_eq!(mgr2.get("sample-bot").unwrap().unwrap().status, PluginStatus::Revoked);
        assert!(mgr2.list("boss", true, None).unwrap()[0].pid.is_none());
        mgr2.shutdown_all().await;
        mgr.shutdown_all().await;
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn resident_restart_resets_nonresident_and_rejects_tampered_binary() {
        let tmp = TempDir::new("cap-restart");
        let db_path = tmp.0.join("vessel.db");
        let plugins_root = tmp.0.join("plugins");
        let p_res = plugins_root.join("quiet-worker");
        let p_tmp = plugins_root.join("one-shot");
        mkdir_700(&plugins_root);
        mkdir_700(&p_res);
        mkdir_700(&p_tmp);
        let env_dump = tmp.0.join("plugin-data/quiet-worker/has_token.txt");

        let script = r#"#!/usr/bin/python3
import http.server, os, socketserver

port = int(os.environ["BRIDGE_PLUGIN_PORT"])
state_dir = os.environ["BRIDGE_PLUGIN_STATE_DIR"]
with open(os.path.join(state_dir, "has_token.txt"), "w", encoding="utf-8") as f:
    f.write("yes" if "BRIDGE_PLUGIN_TOKEN" in os.environ else "no")

class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):
        pass
    def do_GET(self):
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b"ok")

with socketserver.TCPServer(("127.0.0.1", port), Handler) as httpd:
    httpd.serve_forever()
"#;
        let bin_res = p_res.join("worker.py");
        let bin_tmp = p_tmp.join("worker.py");
        fs::write(&bin_res, script.as_bytes()).unwrap();
        fs::write(&bin_tmp, script.as_bytes()).unwrap();
        platform::set_mode(&bin_res, 0o700).unwrap();
        platform::set_mode(&bin_tmp, 0o700).unwrap();
        let sha = sha256_bytes(script.as_bytes());

        let mgr = test_mgr(db_path.clone(), tmp.0.clone());
        mgr.submit(SubmitDraft {
            id: "quiet-worker".into(), name: "无面板常驻".into(), version: "1.0.0".into(),
            description: "仅项目只读".into(), entrypoint: "worker.py".into(), sha256: sha.clone(),
            capabilities: vec![Capability::ProjectRead], projects: vec!["alpha".into()], resident: true,
        }, "alice", &[]).unwrap();
        mgr.submit(SubmitDraft {
            id: "one-shot".into(), name: "非驻留插件".into(), version: "1.0.0".into(),
            description: "重启复位 stopped".into(), entrypoint: "worker.py".into(), sha256: sha.clone(),
            capabilities: vec![Capability::ProjectRead], projects: vec!["alpha".into()], resident: false,
        }, "alice", &[]).unwrap();

        let approved = mgr.approve("quiet-worker", &sha, "boss", true).await.unwrap();
        assert_eq!(approved.status, PluginStatus::Running);
        assert_eq!(fs::read_to_string(&env_dump).unwrap(), "no");
        let oneshot = mgr.approve("one-shot", &sha, "boss", true).await.unwrap();
        assert_eq!(oneshot.status, PluginStatus::Running);
        assert!(matches!(
            mgr.proxy("quiet-worker", Method::GET, "", "", Body::empty(), None, "alice", Some("alpha"), "member").await,
            Err(PluginError::Forbidden(_))
        ));

        // 停止再手动启动（验证新旧代次不冲突）
        let stopped = mgr.stop("quiet-worker").await.unwrap();
        assert_eq!(stopped.status, PluginStatus::Stopped);
        let restarted = mgr.start("quiet-worker").await.unwrap();
        assert_eq!(restarted.status, PluginStatus::Running);

        mgr.shutdown_all().await;
        assert_eq!(mgr.get("quiet-worker").unwrap().unwrap().status, PluginStatus::Running);

        // 离线篡改 resident 插件二进制 -> 重启置 crashed；非驻留插件复位 stopped
        fs::write(&bin_res, b"#!/usr/bin/python3\nprint('tampered')\n").unwrap();
        platform::set_mode(&bin_res, 0o700).unwrap();
        let mgr2 = test_mgr(db_path, tmp.0.clone());
        mgr2.start_resident_plugins().await;
        assert_eq!(mgr2.get("quiet-worker").unwrap().unwrap().status, PluginStatus::Crashed);
        assert_eq!(mgr2.get("one-shot").unwrap().unwrap().status, PluginStatus::Stopped);
        mgr2.shutdown_all().await;
    }

    #[test]
    fn list_dispatches_filters_in_sql_before_limit_and_redacts_privacy() {
        let tmp = TempDir::new("disp");
        let db_path = tmp.0.join("vessel.db");
        let mgr = test_mgr(db_path.clone(), tmp.0.clone());
        let mut conn = db::open(&db_path).unwrap();
        let tx = conn.transaction().unwrap();
        // 先插 1 条 alpha，再插 120 条 beta（模拟他项目刷屏）；alpha 仍须出现在非管理员前 100 条内
        tx.execute(
            "INSERT INTO vessel_plugin_dispatches VALUES ('d-alpha','p1','alpha','wk-1','alpha 合法目标','alice','boss',10)",
            [],
        ).unwrap();
        tx.execute(
            "INSERT INTO vessel_plugin_dispatches VALUES ('d-alpha-leak','p1','alpha','wk-2','引用了 beta 敏感信息','alice','boss',11)",
            [],
        ).unwrap();
        for i in 0..120 {
            tx.execute(
                "INSERT INTO vessel_plugin_dispatches VALUES (?1,'p1','beta','wk-b','beta 刷屏','bob','boss',?2)",
                params![format!("d-beta-{i:03}"), 100 + i],
            ).unwrap();
        }
        tx.commit().unwrap();
        let registry = json!({"projects": {"alpha": {"repo": "alpha"}, "beta": {"repo": "beta"}}, "members": {}});
        let allowed: BTreeSet<String> = ["alpha".to_owned()].into_iter().collect();
        let rows = mgr.list_dispatches(false, Some(&allowed), &registry).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, "d-alpha-leak");
        assert_eq!(rows[0].goal, "[已按隐私规则隐藏]");
        assert_eq!(rows[1].id, "d-alpha");
        assert_eq!(rows[1].goal, "alpha 合法目标");
    }

    #[tokio::test]
    async fn crash_circuit_breaker_and_generation_isolation() {
        let tmp = TempDir::new("breaker");
        let db_path = tmp.0.join("vessel.db");
        let mgr = test_mgr(db_path.clone(), tmp.0.clone());
        mgr.submit(SubmitDraft {
            id: "flaky-bot".into(), name: "熔断测试".into(), version: "1.0".into(),
            description: "测试5次崩溃熔断与代次隔离".into(), entrypoint: "bin/run".into(),
            sha256: "a".repeat(64), capabilities: vec![], projects: vec!["alpha".into()], resident: true,
        }, "alice", &[]).unwrap();
        let conn = db::open(&db_path).unwrap();
        conn.execute("UPDATE vessel_plugins SET status='approved', approved_by='boss' WHERE id='flaky-bot'", []).unwrap();
        drop(conn);

        {
            let mut rt = mgr.runtime.lock().unwrap();
            rt.insert("flaky-bot".into(), RuntimeSlot {
                generation: 2,
                port: Some(18080),
                pid: Some(4242),
                restarts: 0,
                last_error: None,
                token: Some(fresh_plugin_token()),
                capabilities: vec![],
                projects: vec!["alpha".into()],
                approved_by: "boss".into(),
                healthy: true,
            });
        }

        // 旧代次（generation=1）调用 mark_crashed 绝不能破坏新代次（generation=2）的内存槽位或数据库状态
        mgr.mark_crashed("flaky-bot", 1, "stale crash".into());
        assert_eq!(mgr.get("flaky-bot").unwrap().unwrap().status, PluginStatus::Approved);
        {
            let rt = mgr.runtime.lock().unwrap();
            let slot = rt.get("flaky-bot").unwrap();
            assert_eq!(slot.generation, 2);
            assert!(slot.healthy);
            assert_eq!(slot.pid, Some(4242));
            assert!(slot.token.is_some());
        }

        // 第 5 次 60s 内快速崩溃触发熔断并撤销令牌、置 crashed
        let now = Instant::now();
        let mut crashes = VecDeque::from([now, now, now, now]);
        let mut backoff = 0;
        let (_tx, mut rx) = watch::channel(false);
        let tripped = mgr.record_crash("flaky-bot", 2, "exit 1".into(), None, &mut crashes, &mut backoff, &mut rx).await;
        assert!(tripped);
        assert_eq!(mgr.get("flaky-bot").unwrap().unwrap().status, PluginStatus::Crashed);
        let rt = mgr.runtime.lock().unwrap();
        let slot = rt.get("flaky-bot").unwrap();
        assert!(!slot.healthy && slot.pid.is_none() && slot.token.is_none());
        assert!(slot.last_error.as_deref().is_some_and(|e| e.contains("熔断")));
    }

    #[test]
    fn cleanup_stale_exec_dir_preserves_active_generation_and_rate_limiter_caps_at_20() {
        let tmp = TempDir::new("stale-rate");
        let exec_alpha = tmp.0.join("plugin-exec/alpha");
        let exec_beta = tmp.0.join("plugin-exec/beta");
        mkdir_700(&exec_alpha);
        mkdir_700(&exec_beta);
        let active_file = exec_alpha.join("gen-2-live.bin");
        let next_file = exec_alpha.join("gen-3-next.bin");
        let future_file = exec_alpha.join("gen-10-future.bin");
        let old_file = exec_alpha.join("gen-1-old.bin");
        let beta_file = exec_beta.join("gen-9-dead.bin");
        fs::write(&active_file, b"live").unwrap();
        fs::write(&next_file, b"next").unwrap();
        fs::write(&future_file, b"future").unwrap();
        fs::write(&old_file, b"old").unwrap();
        fs::write(&beta_file, b"dead").unwrap();

        let active = HashMap::from([("alpha".to_owned(), 2_u64)]);
        cleanup_stale_exec_dir(&tmp.0, &active);
        assert!(active_file.is_file(), "active generation staged file must be preserved");
        assert!(next_file.is_file(), "newer generation (g+1) staged file must be preserved");
        assert!(future_file.is_file(), "numerically newer generation (g+8) must be preserved");
        assert!(!old_file.exists(), "strictly older generation staged file must be removed");
        assert!(!exec_beta.exists(), "inactive plugin exec dir must be removed");

        let mgr = test_mgr(tmp.0.join("vessel.db"), tmp.0.clone());
        for i in 0..DISPATCH_RATE_LIMIT {
            assert!(mgr.check_dispatch_rate("alpha"), "attempt {i} should pass");
        }
        assert!(!mgr.check_dispatch_rate("alpha"), "21st attempt within 60s must be rate-limited");
        assert!(mgr.check_dispatch_rate("beta"), "independent plugin_id must have its own window");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn revoke_waits_for_in_flight_dispatch_gate_and_blocks_new_tokens() {
        let tmp = TempDir::new("dispatch-gate");
        let db_path = tmp.0.join("vessel.db");
        let mgr = test_mgr(db_path.clone(), tmp.0.clone());
        mgr.submit(SubmitDraft {
            id: "gate-bot".into(), name: "派发串行门".into(), version: "1.0".into(),
            description: "验证 revoke 与在途派发互斥".into(), entrypoint: "bin/run".into(),
            sha256: "a".repeat(64), capabilities: vec![Capability::DispatchSubtasks],
            projects: vec!["alpha".into()], resident: false,
        }, "alice", &[]).unwrap();
        let conn = db::open(&db_path).unwrap();
        conn.execute("UPDATE vessel_plugins SET status='running', approved_by='boss' WHERE id='gate-bot'", []).unwrap();
        drop(conn);
        let tok = fresh_plugin_token();
        {
            let mut rt = mgr.runtime.lock().unwrap();
            rt.insert("gate-bot".into(), RuntimeSlot {
                generation: 1,
                port: Some(18081),
                pid: None,
                restarts: 0,
                last_error: None,
                token: Some(tok.clone()),
                capabilities: vec![Capability::DispatchSubtasks],
                projects: vec!["alpha".into()],
                approved_by: "boss".into(),
                healthy: true,
            });
        }
        assert!(mgr.authenticate_plugin_token(&tok).is_some());

        // 模拟一条正在落盘的 bvp_ 派发持有读锁，此时 revoke 须先撤令牌并阻塞在写屏障上直至在途派发结束。
        let in_flight = mgr.read_dispatch_gate();
        let mgr_rev = mgr.clone();
        let mut rev_task = tokio::spawn(async move { mgr_rev.revoke("gate-bot", "boss").await });
        tokio::time::timeout(Duration::from_secs(10), async {
            while mgr.authenticate_plugin_token(&tok).is_some() {
                tokio::task::yield_now().await;
            }
        }).await.expect("revoke must clear runtime token before waiting on dispatch_gate");
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(!rev_task.is_finished(), "revoke must wait until in-flight dispatch releases dispatch_gate");

        drop(in_flight);
        let view = tokio::time::timeout(Duration::from_secs(10), &mut rev_task)
            .await
            .expect("revoke must finish once in-flight dispatch drops dispatch_gate")
            .unwrap()
            .unwrap();
        assert_eq!(view.status, PluginStatus::Revoked);
        assert!(mgr.authenticate_plugin_token(&tok).is_none());
    }

    #[test]
    fn controlled_port_range_allocates_bounded_ports_and_checks_multi_bind_ips() {
        let tmp = TempDir::new("port-range");
        let db_path = tmp.0.join("vessel.db");
        let mut cfg = crate::config::Config { raw: Default::default(), app: tmp.0.clone() };
        assert_eq!(parse_plugin_port_range_with(&cfg, |_| None).unwrap(), (DEFAULT_PLUGIN_PORT_MIN, DEFAULT_PLUGIN_PORT_MAX));
        cfg.raw.insert("vessel_plugin_port_range".into(), json!([61100, 61199]));
        assert_eq!(parse_plugin_port_range_with(&cfg, |_| None).unwrap(), (61100, 61199));

        // B-tier VESSEL_PLUGIN_PORT_RANGE locks the range and rejects conflicting config.json overrides
        assert_eq!(
            parse_plugin_port_range_with(&cfg, |k| (k == "VESSEL_PLUGIN_PORT_RANGE").then(|| "61100-61199".into())).unwrap(),
            (61100, 61199)
        );
        let empty_cfg = crate::config::Config { raw: Default::default(), app: tmp.0.clone() };
        assert_eq!(
            parse_plugin_port_range_with(&empty_cfg, |k| (k == "VESSEL_PLUGIN_PORT_RANGE").then(|| "61100-61199".into())).unwrap(),
            (61100, 61199)
        );
        cfg.raw.insert("vessel_plugin_port_range".into(), json!([61200, 61299]));
        assert!(parse_plugin_port_range_with(&cfg, |k| (k == "VESSEL_PLUGIN_PORT_RANGE").then(|| "61100-61199".into())).is_err());
        for bad_env in ["61100", "61100-61199-61200", "1000-2000", "61200-61100", "abc-def"] {
            assert!(
                parse_plugin_port_range_with(&empty_cfg, |k| (k == "VESSEL_PLUGIN_PORT_RANGE").then(|| bad_env.into())).is_err(),
                "env={bad_env}"
            );
        }
        for bad in [
            json!([8790, 8800]),
            json!([19999, 20010]),
            json!([61200, 61100]),
            json!([61100]),
            json!("61100-61199"),
        ] {
            cfg.raw.insert("vessel_plugin_port_range".into(), bad.clone());
            assert!(parse_plugin_port_range_with(&cfg, |_| None).is_err(), "{bad}");
        }

        let lan = std::net::IpAddr::from([172, 19, 42, 5]);
        let ts = std::net::IpAddr::from([100, 68, 42, 5]);
        let mgr = PluginManager::new(
            db_path,
            tmp.0.clone(),
            format!("http://{lan}:8791"),
            vec![lan, ts],
            (61180, 61185),
            Privacy::new(vec![]),
        ).unwrap();
        {
            let mut rt = mgr.runtime.lock().unwrap();
            rt.insert("p-a".into(), RuntimeSlot {
                generation: 1, port: None, pid: None, restarts: 0, last_error: None,
                token: None, capabilities: vec![], projects: vec![], approved_by: "boss".into(), healthy: false,
            });
            rt.insert("p-b".into(), RuntimeSlot {
                generation: 1, port: None, pid: None, restarts: 0, last_error: None,
                token: None, capabilities: vec![], projects: vec![], approved_by: "boss".into(), healthy: false,
            });
        }
        let empty = BTreeSet::new();
        let port_a = mgr.allocate_and_reserve_port("p-a", 1, &empty).unwrap();
        let port_b = mgr.allocate_and_reserve_port("p-b", 1, &empty).unwrap();
        assert!((61180..=61185).contains(&port_a));
        assert!((61180..=61185).contains(&port_b));
        assert_ne!(port_a, port_b, "reserved ports for distinct plugins must not collide");
        assert!(mgr.allows_token_source_ip("127.0.0.1"));
        assert!(mgr.allows_token_source_ip(&lan.to_string()));
        assert!(mgr.allows_token_source_ip(&ts.to_string()));
        assert!(!mgr.allows_token_source_ip(&std::net::IpAddr::from([172, 19, 42, 6]).to_string()));
        assert!(!mgr.allows_token_source_ip(&std::net::IpAddr::from([100, 68, 42, 6]).to_string()));
    }

    #[cfg(target_os = "linux")]
    async fn busy_copy_fixture(holds: usize, change: &str) -> (TempDir, Arc<PluginManager>, Arc<AtomicUsize>) {
        let tmp = TempDir::new("exec-busy");
        let db_path = tmp.0.join("vessel.db");
        let mgr = test_mgr(db_path.clone(), tmp.0.clone());
        mkdir_700(&tmp.0.join("plugins"));
        let source = tmp.0.join("plugins/busy-bot/run.py");
        mkdir_700(source.parent().unwrap());
        let script = r#"#!/usr/bin/python3
import os, pathlib
from http.server import BaseHTTPRequestHandler, HTTPServer
with (pathlib.Path(os.environ['BRIDGE_PLUGIN_STATE_DIR'])/'calls').open('a') as out:
    out.write('x')
class H(BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.end_headers()
HTTPServer(('127.0.0.1', int(os.environ['BRIDGE_PLUGIN_PORT'])), H).serve_forever()
"#;
        fs::write(&source, script).unwrap();
        platform::set_mode(&source, 0o700).unwrap();
        let sha = sha256_bytes(script.as_bytes());
        mgr.submit(SubmitDraft {
            id: "busy-bot".into(), name: "busy-bot".into(), version: "1".into(),
            description: "busy exec fixture".into(), entrypoint: "run.py".into(), sha256: sha.clone(),
            capabilities: vec![Capability::UiPanel], projects: vec!["alpha".into()], resident: true,
        }, "alice", &[]).unwrap();
        mgr.approve("busy-bot", &sha, "boss", false).await.unwrap();
        let copies = tmp.0.join("plugin-exec/busy-bot");
        let probes = Arc::new(AtomicUsize::new(0));
        let counter = probes.clone();
        let mut writers = Vec::new();
        let change = change.to_owned();
        *mgr.after_port_probe.lock().unwrap() = Some(Box::new(move |_| {
            if counter.fetch_add(1, Ordering::SeqCst) >= holds { return; }
            let mut entries = fs::read_dir(&copies).unwrap();
            let staged = entries.next().unwrap().unwrap().path();
            assert!(entries.next().is_none(), "previous attempt left an executable behind");
            writers.push(fs::OpenOptions::new().write(true).open(staged).unwrap());
            match change.as_str() {
                "revoke" => {
                    db::open(&db_path).unwrap().execute(
                        "UPDATE vessel_plugins SET status='revoked' WHERE id='busy-bot'", [],
                    ).unwrap();
                }
                "replace" => fs::write(&source, "unapproved bytes").unwrap(),
                _ => {}
            }
        }));
        mgr.start_resident_plugins().await;
        (tmp, mgr, probes)
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn busy_exec_restages_without_counting_a_crash_or_running_twice() {
        let (tmp, mgr, probes) = busy_copy_fixture(1, "").await;
        tokio::time::timeout(Duration::from_secs(6), async {
            while !mgr.runtime.lock().unwrap()["busy-bot"].healthy {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }).await.unwrap();
        assert_eq!(probes.load(Ordering::SeqCst), 2);
        assert_eq!(mgr.runtime.lock().unwrap()["busy-bot"].restarts, 0);
        assert_eq!(fs::read(tmp.0.join("plugin-data/busy-bot/calls")).unwrap(), b"x");
        mgr.shutdown_all().await;
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn busy_exec_is_bounded_and_keeps_the_crash_breaker() {
        let (tmp, mgr, probes) = busy_copy_fixture(10, "").await;
        tokio::time::timeout(Duration::from_secs(4), async {
            while mgr.runtime.lock().unwrap()["busy-bot"].restarts == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap();
        assert_eq!(probes.load(Ordering::SeqCst), 4);
        assert!(!tmp.0.join("plugin-data/busy-bot/calls").exists());
        mgr.shutdown_all().await;
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn busy_exec_rechecks_approval_and_digest_before_retry() {
        for change in ["revoke", "replace"] {
            let (tmp, mgr, probes) = busy_copy_fixture(1, change).await;
            tokio::time::timeout(Duration::from_secs(4), async {
                while !mgr.tasks.lock().await["busy-bot"].handle.is_finished() {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }).await.unwrap();
            assert_eq!(probes.load(Ordering::SeqCst), 1);
            assert!(!tmp.0.join("plugin-data/busy-bot/calls").exists());
            let rec = mgr.get("busy-bot").unwrap().unwrap();
            assert_eq!(rec.status, if change == "revoke" { PluginStatus::Revoked } else { PluginStatus::Crashed });
            mgr.shutdown_all().await;
        }
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_plugin_startup_reserves_distinct_ports_and_reallocates_on_conflict() {
        let tmp = TempDir::new("conc-port");
        let db_path = tmp.0.join("vessel.db");
        let plugins_root = tmp.0.join("plugins");
        mkdir_700(&plugins_root);

        // Pick a tight 5-port window inside 61185..=61199: 1 pre-occupied, 2 for concurrent plugins,
        // and 2 spare slots so conflict reallocation always has a distinct free port.
        let mut chosen_base = None;
        let mut held_guard = None;
        for base in [61185u16, 61190, 61195] {
            if let Ok(l0) = std::net::TcpListener::bind(("127.0.0.1", base))
                && std::net::TcpListener::bind(("127.0.0.1", base + 1)).is_ok()
                && std::net::TcpListener::bind(("127.0.0.1", base + 2)).is_ok()
                && std::net::TcpListener::bind(("127.0.0.1", base + 3)).is_ok()
                && std::net::TcpListener::bind(("127.0.0.1", base + 4)).is_ok()
            {
                chosen_base = Some(base);
                held_guard = Some(l0);
                break;
            }
        }
        let base = chosen_base.expect("need 5 free ports in 61185..=61199 for concurrent startup test");
        let _held_listener = held_guard.unwrap();

        let mgr = PluginManager::new(
            db_path.clone(),
            tmp.0.clone(),
            "http://127.0.0.1:8791".into(),
            vec!["127.0.0.1".parse().unwrap()],
            (base, base + 4),
            Privacy::new(vec![]),
        ).unwrap();

        let write_plugin = |id: &str, script: &str| -> String {
            let pdir = plugins_root.join(id);
            mkdir_700(&pdir);
            let bin = pdir.join("run.py");
            fs::write(&bin, script.as_bytes()).unwrap();
            platform::set_mode(&bin, 0o700).unwrap();
            sha256_bytes(script.as_bytes())
        };

        let normal_script = r#"#!/usr/bin/python3
import os
from http.server import BaseHTTPRequestHandler, HTTPServer
port = int(os.environ['BRIDGE_PLUGIN_PORT'])
pid = os.environ['BRIDGE_PLUGIN_ID']
class H(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_GET(self):
        body = f'{pid}:{port}'.encode()
        self.send_response(200)
        self.send_header('Content-Type', 'text/plain')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)
HTTPServer(('127.0.0.1', port), H).serve_forever()
"#;

        // Simulates external port race on first attempt: records first port and exits 98,
        // then verifies reallocation picked a distinct port and serves /health cleanly.
        let conflict_script = r#"#!/usr/bin/python3
import os, sys
from pathlib import Path
from http.server import BaseHTTPRequestHandler, HTTPServer
port = int(os.environ['BRIDGE_PLUGIN_PORT'])
marker = Path(os.environ['BRIDGE_PLUGIN_STATE_DIR']) / 'first_port'
if not marker.exists():
    marker.write_text(str(port))
    sys.exit(98)
first = int(marker.read_text().strip())
if port == first:
    sys.exit(97)
class H(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_GET(self):
        body = f'realloc:{first}->{port}'.encode()
        self.send_response(200)
        self.send_header('Content-Type', 'text/plain')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)
HTTPServer(('127.0.0.1', port), H).serve_forever()
"#;

        for (id, script) in [("conc-a", normal_script), ("conc-b", normal_script), ("realloc-c", conflict_script)] {
            let sha = write_plugin(id, script);
            mgr.submit(SubmitDraft {
                id: id.into(),
                name: id.into(),
                version: "1.0".into(),
                description: "concurrent startup test".into(),
                entrypoint: "run.py".into(),
                sha256: sha.clone(),
                capabilities: vec![Capability::UiPanel],
                projects: vec!["alpha".into()],
                resident: true,
            }, "alice", &[]).unwrap();
            mgr.approve(id, &sha, "boss", false).await.unwrap();
        }

        // Launch all three approved resident plugins concurrently inside the 3 remaining free ports
        mgr.start_resident_plugins().await;

        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let ready = {
                let rt = mgr.runtime.lock().unwrap();
                ["conc-a", "conc-b", "realloc-c"].iter().all(|id| {
                    rt.get(*id).is_some_and(|s| s.healthy && s.port.is_some())
                })
            } && ["conc-a", "conc-b", "realloc-c"].iter().all(|id| {
                mgr.get(id).ok().flatten().is_some_and(|r| r.status == PluginStatus::Running)
            });
            if ready {
                break;
            }
            assert!(tokio::time::Instant::now() < deadline, "concurrent plugins failed to become healthy");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        let ports: Vec<u16> = {
            let rt = mgr.runtime.lock().unwrap();
            assert_eq!(rt["realloc-c"].restarts, 0, "bind-conflict reallocation must not count as a crash");
            ["conc-a", "conc-b", "realloc-c"].iter().map(|id| rt[*id].port.unwrap()).collect()
        };
        let unique: BTreeSet<u16> = ports.iter().copied().collect();
        assert_eq!(unique.len(), 3, "all three concurrent plugins must hold distinct ports: {ports:?}");
        assert!(!unique.contains(&base), "pre-occupied port {base} must not be assigned");
        assert!(unique.iter().all(|p| (base + 1..=base + 4).contains(p)));

        let resp = mgr
            .proxy("realloc-c", Method::GET, "health", "", Body::empty(), None, "alice", Some("alpha"), "owner")
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = to_bytes(resp.into_body(), 4096).await.unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(text.starts_with("realloc:"), "expected reallocated port proof, got {text}");

        mgr.shutdown_all().await;
    }

    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn port_squatter_fails_owner_verification_and_forces_reallocation() {
        let tmp = TempDir::new("squatter");
        let db_path = tmp.0.join("vessel.db");
        let plugins_root = tmp.0.join("plugins");
        mkdir_700(&plugins_root);

        let mut chosen_base = None;
        for base in [61170u16, 61174, 61178] {
            if std::net::TcpListener::bind(("127.0.0.1", base)).is_ok()
                && std::net::TcpListener::bind(("127.0.0.1", base + 1)).is_ok()
                && std::net::TcpListener::bind(("127.0.0.1", base + 2)).is_ok()
            {
                chosen_base = Some(base);
                break;
            }
        }
        let base = chosen_base.expect("need 3 free ports in 61170..=61180 for squatter test");

        let mgr = PluginManager::new(
            db_path.clone(),
            tmp.0.clone(),
            "http://127.0.0.1:8791".into(),
            vec!["127.0.0.1".parse().unwrap()],
            (base, base + 2),
            Privacy::new(vec![]),
        ).unwrap();

        let pdir = plugins_root.join("real-bot");
        mkdir_700(&pdir);
        let script = r#"#!/usr/bin/python3
import os, sys
from http.server import BaseHTTPRequestHandler, HTTPServer
port = int(os.environ['BRIDGE_PLUGIN_PORT'])
nonce = os.environ.get('BRIDGE_PLUGIN_HEALTH_NONCE', '')
class H(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_GET(self):
        body = b'REAL_PLUGIN'
        self.send_response(200)
        self.send_header('Content-Type', 'text/plain')
        self.send_header('X-Bridge-Plugin-Nonce', nonce)
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)
try:
    HTTPServer(('127.0.0.1', port), H).serve_forever()
except OSError:
    import time
    time.sleep(10)
    sys.exit(98)
"#;
        let bin = pdir.join("run.py");
        fs::write(&bin, script.as_bytes()).unwrap();
        platform::set_mode(&bin, 0o700).unwrap();
        let sha = sha256_bytes(script.as_bytes());
        mgr.submit(SubmitDraft {
            id: "real-bot".into(),
            name: "real-bot".into(),
            version: "1.0".into(),
            description: "squatter defense test".into(),
            entrypoint: "run.py".into(),
            sha256: sha.clone(),
            capabilities: vec![Capability::UiPanel],
            projects: vec!["alpha".into()],
            resident: true,
        }, "alice", &[]).unwrap();

        // Inject a real squatter HTTP server (running inside this test process, NOT the child plugin)
        // immediately after the first port probe closes, answering 200 OK on /health and SQUATTER on /panel.
        let squatter_port = Arc::new(Mutex::new(None::<u16>));
        let squatter_panel_hits = Arc::new(AtomicUsize::new(0));
        let squatter_stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let squatter_handle = Arc::new(Mutex::new(None::<std::thread::JoinHandle<()>>));
        {
            let sp = squatter_port.clone();
            let hits = squatter_panel_hits.clone();
            let stop = squatter_stop.clone();
            let handle_slot = squatter_handle.clone();
            *mgr.after_port_probe.lock().unwrap() = Some(Box::new(move |port: u16| {
                let mut sp_lock = sp.lock().unwrap();
                if sp_lock.is_some() {
                    return;
                }
                let listener = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
                listener.set_nonblocking(true).unwrap();
                *sp_lock = Some(port);
                let hits = hits.clone();
                let stop = stop.clone();
                let jh = std::thread::spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        match listener.accept() {
                            Ok((mut stream, _)) => {
                                let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                                let mut buf = [0u8; 1024];
                                let n = stream.read(&mut buf).unwrap_or(0);
                                let req = String::from_utf8_lossy(&buf[..n]);
                                let body = if req.starts_with("GET /health ") {
                                    b"{\"ok\":true}".as_slice()
                                } else {
                                    hits.fetch_add(1, Ordering::SeqCst);
                                    b"SQUATTER".as_slice()
                                };
                                let reply = format!(
                                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                    body.len()
                                );
                                let _ = stream.write_all(reply.as_bytes());
                                let _ = stream.write_all(body);
                            }
                            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                                std::thread::sleep(Duration::from_millis(10));
                            }
                            Err(_) => break,
                        }
                    }
                });
                *handle_slot.lock().unwrap() = Some(jh);
            }));
        }

        mgr.approve("real-bot", &sha, "boss", true).await.unwrap();

        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let ok = {
                let rt = mgr.runtime.lock().unwrap();
                rt.get("real-bot").is_some_and(|s| s.healthy && s.port.is_some())
            } && mgr.get("real-bot").ok().flatten().is_some_and(|r| r.status == PluginStatus::Running);
            if ok {
                break;
            }
            assert!(tokio::time::Instant::now() < deadline, "plugin must recover onto a clean port after squatter hijack");
            tokio::time::sleep(Duration::from_millis(40)).await;
        }

        let hijacked = squatter_port.lock().unwrap().expect("squatter must have grabbed the first probed port");
        let (assigned, child_pid) = {
            let rt = mgr.runtime.lock().unwrap();
            let slot = &rt["real-bot"];
            assert_eq!(slot.restarts, 0, "squatter conflict reallocation must not trip crash counter");
            (slot.port.unwrap(), slot.pid.unwrap())
        };
        assert_ne!(assigned, hijacked, "supervisor must reject squatted port {hijacked} and reallocate");
        assert!(verify_loopback_listener_owner(assigned, child_pid));
        assert!(!verify_loopback_listener_owner(hijacked, child_pid));
        assert!(verify_loopback_listener_owner(hijacked, std::process::id()));

        // Proxying must reach ONLY the real plugin, never the squatter
        let resp = mgr
            .proxy("real-bot", Method::GET, "panel", "", Body::empty(), None, "alice", Some("alpha"), "owner")
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = to_bytes(resp.into_body(), 4096).await.unwrap();
        assert_eq!(body.as_ref(), b"REAL_PLUGIN");
        assert_eq!(squatter_panel_hits.load(Ordering::SeqCst), 0);

        // Even if runtime slot were pointing to the squatted port with child's PID, proxy() rejects it before forwarding
        {
            let mut rt = mgr.runtime.lock().unwrap();
            rt.get_mut("real-bot").unwrap().port = Some(hijacked);
        }
        let spoof_res = mgr
            .proxy("real-bot", Method::GET, "panel", "", Body::empty(), None, "alice", Some("alpha"), "owner")
            .await;
        assert!(matches!(spoof_res, Err(PluginError::BadGateway(_))));
        assert_eq!(squatter_panel_hits.load(Ordering::SeqCst), 0);

        squatter_stop.store(true, Ordering::Relaxed);
        if let Some(jh) = squatter_handle.lock().unwrap().take() {
            let _ = jh.join();
        }
        mgr.shutdown_all().await;
    }
}
