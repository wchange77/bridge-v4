use crate::{
    git, osc::AgentState, pow::Suite, process::capture, terminal::Terminals,
};
use parking_lot::Mutex;
use portable_pty::CommandBuilder;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs::OpenOptions,
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::process::Command;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Partner {
    Codex,
    Gemini,
    Agy,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkRequest {
    pub repo: PathBuf,
    pub base: String,
    pub prompt: String,
    pub partner: Partner,
    pub suite: Suite,
    #[serde(default)]
    pub scopes: Vec<String>,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Worktree {
    pub id: String,
    pub session: u32,
    pub path: PathBuf,
    pub base: String,
    pub scope: Option<String>,
    pub partner: Partner,
    pub suite: Suite,
}

const HISTORY_LIMIT: usize = 24;
const CACHE_LIMIT: u64 = 2 * 1024 * 1024;

#[derive(Clone, Default, Deserialize, Serialize)]
struct Tasks {
    worktrees: Vec<Worktree>,
    repos: BTreeMap<String, PathBuf>,
}

pub struct Orca {
    program: OsString,
    tasks: Mutex<Tasks>,
    cache: PathBuf,
    start_gate: tokio::sync::Mutex<()>,
    caps: Mutex<Option<Caps>>,
}

impl Orca {
    pub fn new(state_dir: &Path) -> Self {
        let installed = find_program();
        let explicit = std::env::var_os("BRIDGE_ORCA_CLI")
            .map(PathBuf::from)
            .filter(|file| file.is_absolute() && file.is_file() && !git::private_path(file));
        let program = explicit
            .or(installed)
            .map(PathBuf::into_os_string)
            .unwrap_or_else(|| OsString::from("orca"));
        let cache = state_dir.join("orca.yaml");
        Self {
            program,
            tasks: Mutex::new(load_tasks(&cache)),
            cache,
            start_gate: tokio::sync::Mutex::new(()),
            caps: Mutex::new(None),
        }
    }

    /// 测试用：换成一个假的 Orca 命令行。
    #[cfg(all(test, unix))]
    pub(crate) fn with_program(state_dir: &Path, program: PathBuf) -> Self {
        let mut orca = Self::new(state_dir);
        orca.program = program.into_os_string();
        orca
    }

    pub async fn start(
        &self,
        request: WorkRequest,
        endpoint: &str,
        terminals: &Terminals,
    ) -> Result<Vec<Worktree>, String> {
        self.start_for(request, endpoint, terminals, None).await
    }

    pub async fn start_for(
        &self,
        request: WorkRequest,
        _endpoint: &str,
        terminals: &Terminals,
        work_id: Option<&str>,
    ) -> Result<Vec<Worktree>, String> {
        self.start_inner(request, terminals, work_id, false)
            .await
    }

    pub async fn start_agy_acp(
        &self,
        request: WorkRequest,
        terminals: &Terminals,
    ) -> Result<Vec<Worktree>, String> {
        if request.partner != Partner::Agy || request.scopes.len() > 1 {
            return Err("agy 轻外壳模式仅支持单个 Agy 隔离工作树".into());
        }
        self.start_inner(request, terminals, None, true).await
    }

    async fn start_inner(
        &self,
        request: WorkRequest,
        terminals: &Terminals,
        work_id: Option<&str>,
        acp_mode: bool,
    ) -> Result<Vec<Worktree>, String> {
        let _serial = self
            .start_gate
            .try_lock()
            .map_err(|_| "另一工作树正在创建")?;
        validate_scopes(&request.scopes)?;
        let prompt_limit = if work_id.is_some() { 20 * 1024 } else { 8192 };
        if request.prompt.len() > prompt_limit || request.prompt.contains('\0') {
            return Err("本机任务指令超过上限".into());
        }
        let repo = git::project_root(&request.repo).await?;
        let base = git::resolve(&repo, &request.base).await?;
        let selector = format!("path:{}", repo.to_str().ok_or("项目路径编码无效")?);
        if self
            .call(&repo, &["repo", "show", "--repo", &selector, "--json"])
            .await
            .is_err()
        {
            self.call(
                &repo,
                &["repo", "add", "--path", repo.to_str().unwrap(), "--json"],
            )
            .await?;
        }
        let id = if let Some(work_id) = work_id {
            if !git::is_work_id(work_id) {
                return Err("舰艇工作编号无效".into());
            }
            let known: Vec<_> = self
                .tasks
                .lock()
                .worktrees
                .iter()
                .filter(|work| work.id == work_id)
                .cloned()
                .collect();
            if !known.is_empty() {
                if known.iter().any(|work| work.session == 0) {
                    return Err("请在 Orca 工作树中确认续接已保存的任务".into());
                }
                return Ok(known);
            }
            work_id.to_owned()
        } else {
            git::work_id()?
        };
        let scope_pairs: Vec<_> = if request.scopes.len() == 2 {
            vec![
                (Partner::Codex, Some(request.scopes[0].clone())),
                (Partner::Gemini, Some(request.scopes[1].clone())),
            ]
        } else {
            vec![(request.partner, request.scopes.first().cloned())]
        };
        let mut next = self.tasks.lock().clone();
        next.make_room(scope_pairs.len(), terminals)?;
        let mut worktrees = Vec::new();
        for (index, (partner, scope)) in scope_pairs.into_iter().enumerate() {
            let name = format!("bridge-{id}-{}", index + 1);
            let value = self
                .call(
                    &repo,
                    &[
                        "worktree",
                        "create",
                        "--repo",
                        &selector,
                        "--name",
                        &name,
                        "--base-branch",
                        &base,
                        "--setup",
                        "skip",
                        "--no-parent",
                        "--json",
                    ],
                )
                .await?;
            let path = checked_worktree(&repo, &returned_path(&value)?, &base, false).await?;
            if worktrees.iter().any(|work: &Worktree| work.path == path) {
                return Err("Orca 的两个工作树须彼此独立".into());
            }
            worktrees.push(Worktree {
                id: id.clone(),
                session: 0,
                path,
                base: base.clone(),
                scope,
                partner,
                suite: request.suite,
            });
        }
        let mut tasks = self.tasks.lock();
        next.repos.insert(id, repo);
        self.activate(
            &mut tasks,
            next,
            worktrees,
            &request.prompt,
            terminals,
            acp_mode,
        )
    }

    pub async fn resume(
        &self,
        id: &str,
        _endpoint: &str,
        terminals: &Terminals,
    ) -> Result<Vec<Worktree>, String> {
        let _serial = self
            .start_gate
            .try_lock()
            .map_err(|_| "另一工作树正在创建")?;
        let (repo, worktrees) = {
            let tasks = self.tasks.lock();
            let repo = tasks.repos.get(id).ok_or("找不到可续接的工作树")?.clone();
            let worktrees: Vec<_> = tasks
                .worktrees
                .iter()
                .filter(|work| work.id == id)
                .cloned()
                .collect();
            (repo, worktrees)
        };
        if worktrees.is_empty() || worktrees.iter().any(|work| active(terminals, work.session)) {
            return Err("原工作树终端仍在运行，无法续接".into());
        }
        let repo = git::project_root(&repo).await?;
        for work in &worktrees {
            if checked_worktree(&repo, &work.path, &work.base, true).await? != work.path {
                return Err("记录中的工作树路径已改变".into());
            }
        }
        let mut tasks = self.tasks.lock();
        let mut next = tasks.clone();
        next.worktrees.retain(|work| work.id != id);
        self.activate(
            &mut tasks,
            next,
            worktrees,
            "从本机工作树的当前状态续接。请先查看已有提交和未提交改动。",
            terminals,
            false,
        )
    }

    fn activate(
        &self,
        tasks: &mut Tasks,
        mut next: Tasks,
        mut worktrees: Vec<Worktree>,
        prompt: &str,
        terminals: &Terminals,
        acp_mode: bool,
    ) -> Result<Vec<Worktree>, String> {
        let first = next.worktrees.len();
        for work in &mut worktrees {
            work.session = 0;
        }
        next.worktrees.extend(worktrees.clone());
        self.save(&next)?;
        let mut started = Vec::new();
        let open = (|| {
            for work in &mut worktrees {
                let mut command = partner_command(work.partner);
                command.cwd(&work.path);
                if work.partner == Partner::Agy {
                    if acp_mode {
                        crate::agy::validate_agy_invocation(
                            crate::agy::AgyMode::ThinShellAcp,
                            &["acp"],
                            &["GIT_CONFIG_COUNT", "GIT_CONFIG_KEY_0", "GIT_CONFIG_VALUE_0"],
                            &work.path,
                        )?;
                        command.arg("acp");
                    }
                    // Interactive agy runs unmodified with zero system prompt override or loopback MCP.
                } else {
                    let mut text = prompt.to_owned();
                    if let Some(scope) = &work.scope {
                        text.push_str(&format!("\n只在目录 {scope} 中写入，其他目录只读。"));
                    }
                    if !text.trim().is_empty() {
                        let flag = match work.partner {
                            Partner::Codex => "--",
                            Partner::Gemini => "--prompt-interactive",
                            Partner::Agy => unreachable!(),
                        };
                        command.args([flag, text.as_str()]);
                    }
                }
                work.session = terminals.open(command)?;
                started.push(work.session);
            }
            Ok::<(), String>(())
        })();
        if let Err(error) = open {
            for session in started {
                let _ = terminals.stop(Some(session));
            }
            *tasks = next;
            return Err(error);
        }
        next.worktrees[first..].clone_from_slice(&worktrees);
        *tasks = next;
        Ok(worktrees)
    }

    fn save(&self, tasks: &Tasks) -> Result<(), String> {
        let parent = self.cache.parent().ok_or("Orca 缓存目录无效")?;
        let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|_| "Orca 缓存不可创建")?;
        // JSON uses the YAML 1.2 data model and avoids another parser.
        serde_json::to_writer(&mut file, tasks).map_err(|_| "Orca 缓存不可编码")?;
        file.as_file().sync_all().map_err(|_| "Orca 缓存无法同步")?;
        file.persist(&self.cache).map_err(|_| "Orca 缓存不可保存")?;
        Ok(())
    }

    async fn call(&self, repo: &Path, args: &[&str]) -> Result<Value, String> {
        let mut cmd = Command::new(&self.program);
        cmd.current_dir(repo)
            .env_remove("ORCA_PAIRING_CODE")
            .env_remove("ORCA_ENVIRONMENT")
            .args(args);
        let (status, output) = capture(&mut cmd, Duration::from_secs(75), 512 * 1024)
            .await
            .map_err(|_| "无法连接本机 Orca，请打开 Orca 工作台")?;
        if !status.success() {
            return Err("本机 Orca 拒绝工作树操作".into());
        }
        serde_json::from_slice(&output).map_err(|_| "本机 Orca 未返回 JSON".into())
    }

    pub fn worktrees(&self) -> Vec<Worktree> {
        self.tasks.lock().worktrees.clone()
    }

}

/// 卡的闭环在 Orca 里能起的智能体。Claude 走 Cage 的固定出口，不经这里起。
pub const CARD_AGENTS: [&str; 1] = ["codex"];

/// 由 Orca 新建工作树，在里面起一个智能体。
pub struct AgentLaunch<'a> {
    pub repo: &'a Path,
    pub name: &'a str,
    pub base: &'a str,
    pub agent: &'a str,
    pub prompt: &'a str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launched {
    pub path: PathBuf,
    pub worktree_id: Option<String>,
    /// 终端型智能体的终端句柄（旧版 Orca 只有终端型）。
    pub terminal: Option<String>,
}

/// 一个工作树上一个智能体的状态，来自 `orca worktree ps --json`，新旧版 Orca 都有。
#[derive(Clone, Debug, PartialEq)]
pub struct AgentRow {
    pub worktree_id: String,
    pub path: Option<String>,
    /// working、blocked、waiting、done。
    pub state: String,
    pub orca_session_id: Option<String>,
    /// 终端句柄，或对话的会话地址。
    pub address: Option<String>,
    pub live_terminals: Option<u64>,
    /// Orca 看到的最后一段输出。
    pub preview: Option<String>,
    /// 毫秒。
    pub updated_at: f64,
}

/// 给智能体发话的结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sent {
    /// Orca 收下了，带回执号（终端型没有回执号）。
    Accepted(String),
    /// Orca 明确拒绝，什么也没发。
    Refused,
    /// 超时、断线或回答看不懂：不知道送到没有，不能自动重发。
    Unknown,
}

/// 本机 Orca 认哪些命令和参数，按它自己报的命令表（`orca agent-context --json`）。
#[derive(Clone, Debug, Default)]
pub struct Caps(BTreeMap<String, std::collections::BTreeSet<String>>);

impl Caps {
    pub fn has(&self, command: &str) -> bool {
        self.0.contains_key(command)
    }

    pub fn flag(&self, command: &str, flag: &str) -> bool {
        self.0.get(command).is_some_and(|flags| flags.contains(flag))
    }
}

const SEND_UNKNOWN: [&str; 3] = ["runtime_timeout", "runtime_unavailable", "operation_unknown"];
const SESSION_PREFIX: &str = "orca_session_id:";
/// 敲进终端的话和回车分两次送，中间至少隔这么久（真机 P1-7）；话越长隔得越久，最多 1.5 秒（复测 F-P1-2）。
const ENTER_AFTER: Duration = Duration::from_millis(400);
const ENTER_AFTER_MAX: Duration = Duration::from_millis(1500);
/// 长过这么多字节的话，回车之后隔一会儿再补一个：一千多字的失败输出，第一个回车还是被 Codex 当成粘贴吞了（复测 F-P1-2）。
/// 没被吞的话，输入框已经空了，空的回车 Codex 不理会。
const LONG_TEXT: usize = 600;
const ENTER_AGAIN: Duration = Duration::from_millis(1000);
/// 只报「active」的工作树：终端安静这么久、又不在忙，算它停手了（真机 P0-2）。
const QUIET_MS: f64 = 10_000.0;
/// 重开 Orca 以后，旧终端在有新输出之前报不出 `lastOutputAt`：按 `lastActivityAt` 看，一分钟没动静算停手（复测 F-P1-3）。
const QUIET_UNKNOWN_MS: f64 = 60_000.0;

/// 字送进去以后等多久再按回车：每 2 个字节多等 1 毫秒。
fn enter_after(bytes: usize) -> Duration {
    (ENTER_AFTER + Duration::from_millis(bytes as u64 / 2)).min(ENTER_AFTER_MAX)
}

impl Orca {
    async fn caps(&self, dir: &Path) -> Caps {
        if let Some(caps) = self.caps.lock().clone() {
            return caps;
        }
        let caps = self
            .call(dir, &["agent-context", "--json"])
            .await
            .map(|value| parse_caps(&value))
            .unwrap_or_default();
        if caps.has("worktree create") {
            *self.caps.lock() = Some(caps.clone());
        }
        caps
    }

    /// 新版 Orca 能按会话给对话型智能体发话，发的话排在这一轮之后，不用等它停手。
    pub async fn can_chat(&self, dir: &Path) -> bool {
        self.caps(dir).await.has("agent send")
    }

    async fn ensure_repo(&self, repo: &Path) -> Result<String, String> {
        let path = repo.to_str().ok_or("项目路径编码无效")?;
        let selector = format!("path:{path}");
        if self
            .call(repo, &["repo", "show", "--repo", &selector, "--json"])
            .await
            .is_err()
        {
            self.call(repo, &["repo", "add", "--path", path, "--json"])
                .await?;
        }
        Ok(selector)
    }

    /// 限定在这台电脑可接入台上任务的执行器，只问本机 Orca 的状态和命令。
    pub async fn card_ready(&self, dir: &Path, agent: &str) -> Result<(), String> {
        if cfg!(target_os = "macos") { return Err("此设备仅接单和查看，请在台上执行机开工".into()); }
        if !CARD_AGENTS.contains(&agent) { return Err("该执行器不支持台上任务".into()); }
        if self.cli_path().is_none() { return Err("本机未找到 Orca 命令行".into()); }
        if !self.running(dir).await { return Err("本机 Orca 离线，请先打开后重试".into()); }
        check_card_caps(&self.caps(dir).await)
    }

    /// 新建工作树并起智能体。Orca 认 `--surface` 就要对话型，舰桥才能按会话发话。
    pub async fn launch(
        &self, job: &AgentLaunch<'_>, before_create: impl FnOnce() -> Result<(), String>,
    ) -> Result<Launched, String> {
        if cfg!(target_os = "macos") || !CARD_AGENTS.contains(&job.agent) {
            return Err("Orca 里不能起这个智能体".into());
        }
        if job.prompt.trim().is_empty() || job.prompt.len() > 20 * 1024 || job.prompt.contains('\0') {
            return Err("本机任务指令为空或超过上限".into());
        }
        if !git::sha(job.base) || !job.name.starts_with("bridge-") || !git::safe_id(job.name, 96) {
            return Err("工作树名或基线无效".into());
        }
        let _serial = self.start_gate.lock().await;
        let selector = self.ensure_repo(job.repo).await?;
        let caps = self.caps(job.repo).await;
        let mut args = vec![
            "worktree", "create", "--repo", selector.as_str(), "--name", job.name,
            "--base-branch", job.base, "--agent", job.agent, "--prompt", job.prompt,
        ];
        if caps.flag("worktree create", "surface") {
            args.extend(["--surface", "chat"]);
        }
        args.extend(["--setup", "skip", "--no-parent", "--json"]);
        before_create()?;
        let value = self.call(job.repo, &args).await?;
        let path = checked_worktree(job.repo, &returned_path(&value)?, job.base, false).await?;
        let result = result_of(&value);
        Ok(Launched {
            path,
            worktree_id: result
                .pointer("/worktree/id")
                .and_then(Value::as_str)
                .map(str::to_owned),
            terminal: launched_terminal(result),
        })
    }

    /// 起动中崩溃后认领：仓库已有的工作树里，目录名或分支名带着这个名字、又从基线长出来的那个。
    pub async fn find_worktree(&self, repo: &Path, name: &str, base: &str) -> Result<Option<PathBuf>, String> {
        let listed = git::git_text(repo, &["worktree", "list", "--porcelain", "-z"], 256 * 1024).await?;
        match worktree_candidates(&listed, name).as_slice() {
            [] => Ok(None),
            [path] => checked_worktree(repo, Path::new(path), base, true).await.map(Some),
            _ => Err("同一张卡有多个工作树，请到 Orca 核对原现场".into()),
        }
    }

    /// 所有工作树上智能体的状态。
    pub async fn agents(&self, dir: &Path) -> Result<Vec<AgentRow>, String> {
        let value = match self
            .call(dir, &["worktree", "ps", "--limit", "200", "--json"])
            .await
        {
            Ok(value) => value,
            Err(_) => self.call(dir, &["worktree", "ps", "--json"]).await?,
        };
        parse_ps(&value)
    }

    /// 终端模式有时只给工作树摘要。只查本卡已经记录的句柄，绝不按活跃程度换人。
    pub(crate) async fn verify_terminal(
        &self, dir: &Path, rows: &mut [AgentRow], tree: Option<&str>, path: Option<&Path>, handle: Option<&str>,
    ) {
        let (Some(path), Some(handle)) = (path, handle) else { return };
        let Some(row) = missing_address(rows, tree, path) else { return };
        if let Ok(reply) = self.call(dir, &["terminal", "show", "--terminal", handle, "--json"]).await {
            bind_terminal(row, handle, &reply);
        }
    }

    /// 发一句话：Orca 能按会话发就按会话发，不然敲进它的终端。终端型要等它停手再发，由调用方把关。
    pub async fn send(
        &self,
        dir: &Path,
        session: Option<&str>,
        terminal: Option<&str>,
        text: &str,
    ) -> Sent {
        if text.trim().is_empty() || text.len() > 16 * 1024 || text.contains('\0') {
            return Sent::Refused;
        }
        let caps = self.caps(dir).await;
        let fits = |id: &&str| !id.is_empty() && id.len() <= 160;
        let (args, enter, size): (Vec<String>, Option<&str>, usize) = match (session.filter(fits), terminal.filter(fits)) {
            (Some(session), _) if caps.has("agent send") => {
                let address = if session.starts_with(SESSION_PREFIX) {
                    session.to_owned()
                } else {
                    format!("{SESSION_PREFIX}{session}")
                };
                (vec!["agent".into(), "send".into(), address, text.into(), "--json".into()], None, 0)
            }
            (_, Some(handle)) if caps.has("terminal send") => {
                // 终端里换行就是回车：压成一行，免得只送出第一行。
                let line = text
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .collect::<Vec<_>>()
                    .join(" / ");
                let size = line.len();
                let args = vec![
                    "terminal".into(), "send".into(), "--terminal".into(), handle.into(),
                    "--text".into(), line, "--json".into(),
                ];
                (args, Some(handle), size)
            }
            _ => return Sent::Refused,
        };
        let sent = self.run_send(dir, &args).await;
        let (Some(handle), Sent::Accepted(_)) = (enter, &sent) else { return sent };
        // 字和回车分两次送：一起送的话，长的一段会被 Codex 当成粘贴，紧跟着的回车也算进粘贴里，话就停在输入框里（真机 P1-7）。
        tokio::time::sleep(enter_after(size)).await;
        let enter = ["terminal", "send", "--terminal", handle, "--enter", "--json"].map(String::from);
        match self.run_send(dir, &enter).await {
            Sent::Accepted(_) => {
                // 长的话补一个回车；补的这一个送没送上都不改结果。
                if size > LONG_TEXT {
                    tokio::time::sleep(ENTER_AGAIN).await;
                    let _ = self.run_send(dir, &enter).await;
                }
                sent
            }
            // 字已经在输入框里、回车没送上：不知道它收到没有，不能自动重发。
            _ => Sent::Unknown,
        }
    }

    async fn run_send(&self, dir: &Path, args: &[String]) -> Sent {
        let mut cmd = Command::new(&self.program);
        cmd.current_dir(dir)
            .env_remove("ORCA_PAIRING_CODE")
            .env_remove("ORCA_ENVIRONMENT")
            .args(args);
        match capture(&mut cmd, Duration::from_secs(45), 64 * 1024).await {
            Err(_) => Sent::Unknown,
            Ok((status, output)) => send_outcome(status.success(), &output),
        }
    }

    /// 删一棵工作树（第 5 步的清理）：不带 --force，有改动 git 会拒绝。新版 Orca 默认留着分支，旧版照它原来的规矩。
    pub async fn remove_worktree(&self, repo: &Path, path: &Path) -> Result<(), String> {
        if !self.caps(repo).await.has("worktree rm") {
            return Err("这版 Orca 不能删工作树：在 Orca 里自己删".into());
        }
        let path = path.to_str().ok_or("工作树路径编码无效")?;
        let selector = format!("path:{path}");
        self.call(repo, &["worktree", "rm", "--worktree", &selector, "--json"])
            .await
            .map(drop)
            .map_err(|_| "Orca 没删成：可能有改动，或 Orca 没开".to_owned())
    }

    /// 打开 Orca；Orca 能切工作树就切到这一个。
    pub async fn show(&self, dir: &Path, worktree: Option<&Path>) -> Result<(), String> {
        self.call(dir, &["open", "--json"]).await?;
        if let Some(path) = worktree.and_then(Path::to_str)
            && self.caps(dir).await.has("worktree activate")
        {
            let selector = format!("path:{path}");
            self.call(dir, &["worktree", "activate", "--worktree", &selector, "--json"])
                .await?;
        }
        Ok(())
    }

    /// 找到的 Orca 命令行。
    pub fn cli_path(&self) -> Option<PathBuf> {
        let path = PathBuf::from(&self.program);
        (path.is_absolute() && path.is_file()).then_some(path)
    }

    async fn running(&self, dir: &Path) -> bool {
        self.call(dir, &["status", "--json"]).await.is_ok_and(|value| app_running(&value))
    }

    /// 配好 Orca 要的几样：命令行、在运行、状态钩子、这台电脑上舰艇项目的仓库都登记。
    pub async fn setup_view(&self, dir: &Path, repos: &[PathBuf]) -> Vec<SetupItem> {
        let item = |key: &str, ok: bool, text: String| SetupItem {
            key: key.into(),
            ok,
            text,
            fix: false,
        };
        let Some(cli) = self.cli_path() else {
            return vec![item("cli", false, "没找到 Orca 的命令行（orca 或 orca-ide），先装 Orca".into())];
        };
        let mut items = vec![item("cli", true, format!("命令行：{}", cli.display()))];
        if !self.running(dir).await {
            items.push(item("running", false, "Orca 没在运行".into()));
            return items;
        }
        items.push(item("running", true, "Orca 在运行".into()));
        let hooks = self
            .call(dir, &["agent", "hooks", "status", "--json"])
            .await
            .is_ok_and(|value| hooks_enabled(&value));
        items.push(item(
            "hooks",
            hooks,
            if hooks {
                "智能体状态钩子已打开".into()
            } else {
                "智能体状态钩子没打开，舰桥看不准它在做还是停了".into()
            },
        ));
        for repo in repos {
            let root = git::project_root(repo).await.ok();
            let selector = root.as_deref().and_then(Path::to_str).map(|path| format!("path:{path}"));
            let registered = match &selector {
                Some(selector) => self
                    .call(dir, &["repo", "show", "--repo", selector, "--json"])
                    .await
                    .is_ok(),
                None => false,
            };
            let state = if registered { "已登记" } else { "没登记" };
            items.push(item("repo", registered, format!("{}：{state}", repo.display())));
        }
        items
    }

    /// 能自动的都做：打开 Orca、打开状态钩子、登记项目仓库。做完再查一遍。
    pub async fn set_up(&self, dir: &Path, repos: &[PathBuf]) -> Vec<SetupItem> {
        if self.cli_path().is_some() {
            if !self.running(dir).await {
                let _ = self.call(dir, &["open", "--json"]).await;
                for _ in 0..20 {
                    if self.running(dir).await {
                        break;
                    }
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
            if self.running(dir).await {
                let _ = self.call(dir, &["agent", "hooks", "on", "--json"]).await;
                for repo in repos {
                    if let Ok(root) = git::project_root(repo).await {
                        let _ = self.ensure_repo(&root).await;
                    }
                }
            }
        }
        self.setup_view(dir, repos).await
    }
}

/// 舰桥替你配 Orca 时的一项检查。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SetupItem {
    pub key: String,
    pub ok: bool,
    pub text: String,
    /// 舰桥能不能用这一项自己的按钮补上（「装进 Codex」）。
    pub fix: bool,
}

/// Orca 没开时 `status --json` 照样退出码 0、`ok: true`，要看里面的 `app.running` 和 `runtime.reachable`（真机 P1-8）。
fn app_running(value: &Value) -> bool {
    let result = result_of(value);
    let no = Some(&Value::Bool(false));
    value.get("ok") != no && result.pointer("/app/running") != no && result.pointer("/runtime/reachable") != no
}

fn hooks_enabled(value: &Value) -> bool {
    result_of(value)
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// Linux 上 Orca 的命令行叫 `orca-ide`（bridge-v4 issue #1）。先找主目录下的 .local/bin，再找 PATH，两个名字都认。
fn find_program() -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|home| home.join(".local/bin"))
        .into_iter()
        .collect();
    if cfg!(unix)
        && let Some(path) = std::env::var_os("PATH")
    {
        dirs.extend(std::env::split_paths(&path));
    }
    pick_program(&dirs)
}

fn pick_program(dirs: &[PathBuf]) -> Option<PathBuf> {
    ["orca", "orca-ide"].iter().find_map(|name| {
        dirs.iter()
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join(name))
            .find(|file| file.is_file())
    })
}

fn result_of(value: &Value) -> &Value {
    value.get("result").unwrap_or(value)
}

fn check_card_caps(caps: &Caps) -> Result<(), String> {
    if !caps.has("worktree create") || !caps.has("worktree ps") {
        Err("本机 Orca 不支持派卡所需的创建或查看工作树命令".into())
    } else if !caps.has("terminal send") && !caps.has("agent send") {
        Err("本机 Orca 不支持按终端或会话答复".into())
    } else { Ok(()) }
}

fn parse_caps(value: &Value) -> Caps {
    let mut caps = Caps::default();
    let mut stack = vec![value];
    while let Some(node) = stack.pop() {
        match node {
            Value::Object(map) => {
                if let Some(Value::Array(path)) = map.get("path") {
                    let words: Option<Vec<&str>> = path.iter().map(Value::as_str).collect();
                    if let Some(words) = words.filter(|words| !words.is_empty()) {
                        let flags = map
                            .get("allowedFlags")
                            .or_else(|| map.get("flags"))
                            .and_then(Value::as_array)
                            .map(|flags| {
                                flags
                                    .iter()
                                    .filter_map(|flag| {
                                        flag.as_str()
                                            .or_else(|| flag.get("name").and_then(Value::as_str))
                                    })
                                    .map(str::to_owned)
                                    .collect()
                            })
                            .unwrap_or_default();
                        caps.0.entry(words.join(" ")).or_insert(flags);
                    }
                }
                stack.extend(map.values());
            }
            Value::Array(items) => stack.extend(items),
            _ => {}
        }
    }
    caps
}

fn launched_terminal(result: &Value) -> Option<String> {
    let outcome = result
        .pointer("/launch/outcome")
        .filter(|outcome| outcome.get("kind").and_then(Value::as_str) == Some("terminal"))
        .and_then(|outcome| outcome.get("handle"));
    result
        .get("agentTerminalHandle")
        .or(outcome)
        .and_then(Value::as_str)
        .filter(|handle| !handle.is_empty() && handle.len() <= 160)
        .map(str::to_owned)
}

/// `worktree ps` 的每个工作树：有智能体行就按智能体，没有就按工作树自己的状态。
fn parse_ps(value: &Value) -> Result<Vec<AgentRow>, String> {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |since| since.as_secs_f64() * 1000.0);
    parse_ps_at(value, now_ms)
}

fn parse_ps_at(value: &Value, now_ms: f64) -> Result<Vec<AgentRow>, String> {
    let result = result_of(value);
    if result.get("truncated").and_then(Value::as_bool) == Some(true) {
        return Err("Orca 返回的工作树列表被截断，看不全智能体状态".into());
    }
    let rows = result
        .get("worktrees")
        .and_then(Value::as_array)
        .ok_or("Orca 没有返回工作树列表")?;
    let text = |value: &Value, key: &str| value.get(key).and_then(Value::as_str).map(str::to_owned);
    let mut agents = Vec::new();
    for row in rows {
        let Some(worktree_id) = text(row, "worktreeId") else {
            continue;
        };
        // 终端型的智能体只有终端输出在动，`lastActivityAt` 停在建树那一刻：两个取晚的。
        let last_output = row.get("lastOutputAt").and_then(Value::as_f64);
        let activity = row.get("lastActivityAt").and_then(Value::as_f64);
        let updated_at = last_output.unwrap_or(0.0).max(activity.unwrap_or(0.0));
        let base = AgentRow {
            worktree_id,
            path: text(row, "path"),
            state: String::new(),
            orca_session_id: None,
            address: None,
            live_terminals: row.get("liveTerminalCount").and_then(Value::as_u64),
            preview: text(row, "preview"),
            updated_at,
        };
        let listed = row.get("agents").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
        if listed.is_empty() {
            let live = row.get("liveTerminalCount").and_then(Value::as_u64).unwrap_or(0) > 0;
            let state = match row.get("status").and_then(Value::as_str) {
                Some("working") => "working",
                Some("permission") => "blocked",
                Some("done") => "done",
                // Orca 1.4.184 加 Codex 共享后台时，状态钩子够不着终端，工作树只报「active」、没有智能体行（真机 P0-2）。
                // 看终端：画面上有「esc to interrupt」或刚有输出算在做，安静 10 秒算停手。
                Some("active") if live => {
                    let busy = base.preview.as_deref().is_some_and(|screen| screen.contains("esc to interrupt"));
                    let quiet = match last_output {
                        Some(at) => now_ms - at >= QUIET_MS,
                        // 重开 Orca 后还没有新输出（复测 F-P1-3）：一分钟没动静算停手，「停手的时间」记成一分钟前，
                        // 一分钟内刚发过话的卡还当它在做。
                        None => activity.is_some_and(|at| now_ms - at >= QUIET_UNKNOWN_MS),
                    };
                    if quiet && !busy { "done" } else { "working" }
                }
                _ => continue,
            };
            let updated_at = if last_output.is_none() && state == "done" {
                updated_at.max(now_ms - QUIET_UNKNOWN_MS)
            } else {
                updated_at
            };
            agents.push(AgentRow { state: state.into(), address: launched_terminal(row), updated_at, ..base });
            continue;
        }
        for agent in listed {
            let Some(state) = text(agent, "state") else {
                continue;
            };
            agents.push(AgentRow {
                state,
                orca_session_id: text(agent, "orcaSessionId"),
                address: text(agent, "address").or_else(|| launched_terminal(agent)),
                ..base.clone()
            });
        }
    }
    Ok(agents)
}

fn missing_address<'a>(rows: &'a mut [AgentRow], tree: Option<&str>, path: &Path) -> Option<&'a mut AgentRow> {
    let mut same = rows.iter_mut().filter(|r| match tree {
        Some(id) => r.worktree_id == id,
        None => r.path.as_deref().is_some_and(|p| Path::new(p) == path),
    });
    let row = same.next()?;
    if same.next().is_some() || row.address.is_some() || row.live_terminals.is_some_and(|n| n != 1) {
        return None;
    }
    Some(row)
}

fn bind_terminal(row: &mut AgentRow, handle: &str, reply: &Value) {
    let t = &result_of(reply)["terminal"];
    if t["handle"] == handle && t["worktreeId"] == row.worktree_id
        && t["connected"] == true && t["writable"] == true && t["orphaned"] != true
        && row.path.as_deref().is_some_and(|path| t["worktreePath"].as_str().is_some_and(|p| Path::new(p) == Path::new(path)))
    {
        row.address = Some(handle.to_owned());
    }
}

/// 不按活动程度猜会话。路径、会话、终端三项只要已记录就必须相符。
pub(crate) fn original_agent<'a>(
    rows: &'a [AgentRow], id: Option<&str>, path: &Path, session: Option<&str>, terminal: Option<&str>,
) -> Result<&'a AgentRow, &'static str> {
    fn unprefixed(id: &str) -> &str { id.strip_prefix(SESSION_PREFIX).unwrap_or(id) }
    let suffix = format!("::{}", path.display());
    let candidates = rows.iter().filter(|row| {
        let path_ok = row.path.as_deref().map(|other| {
            Path::new(other) == path || Path::new(other).canonicalize().ok().as_deref() == Some(path)
        });
        if path_ok == Some(false) || id.is_some_and(|id| id != row.worktree_id) { return false; }
        path_ok == Some(true) || id.is_some() || row.worktree_id.ends_with(&suffix)
    });
    let mut chosen = None;
    let mut exists = false;
    for row in candidates {
        exists = true;
        let address = row.address.as_deref();
        let current = row.orca_session_id.as_deref()
            .or_else(|| address.filter(|s| s.starts_with(SESSION_PREFIX)));
        if session.is_some_and(|id| current.map(unprefixed) != Some(unprefixed(id)))
            || terminal.is_some_and(|id| address != Some(id)) { continue; }
        if chosen.is_some() { return Err("同树有多个会话，未确定原会话，请在 Orca 核对"); }
        chosen = Some(row);
    }
    chosen.ok_or(if exists { "原会话或终端已退出，不会自动换人" } else { "Orca 暂未找到原工作树上的执行者" })
}

/// 清理保护需要判断工作树上是否有任一智能体在活动。
pub fn agent_for<'a>(rows: &'a [AgentRow], worktree_id: Option<&str>, path: &Path) -> Option<&'a AgentRow> {
    let suffix = format!("::{}", path.display());
    let same = |row: &AgentRow| {
        worktree_id.is_some_and(|id| row.worktree_id == id)
            || row.worktree_id.ends_with(&suffix)
            || row.path.as_deref().is_some_and(|listed| {
                Path::new(listed) == path
                    || Path::new(listed).canonicalize().ok().as_deref() == Some(path)
            })
    };
    let rank = |row: &AgentRow| match row.state.as_str() {
        "working" => 3,
        "blocked" | "waiting" => 2,
        "done" => 1,
        _ => 0,
    };
    rows.iter().filter(|row| same(row)).max_by_key(|row| rank(row))
}

fn worktree_candidates<'a>(listed: &'a str, name: &str) -> Vec<&'a str> {
    let mut found: Vec<&str> = Vec::new();
    let mut current = None;
    for field in listed.split('\0') {
        if let Some(path) = field.strip_prefix("worktree ") {
            current = Some(path);
            if Path::new(path)
                .file_name()
                .and_then(|last| last.to_str())
                .is_some_and(|last| last.contains(name))
            {
                found.push(path);
            }
        } else if let (Some(path), Some(branch)) = (current, field.strip_prefix("branch "))
            && branch.contains(name)
            && !found.contains(&path)
        {
            found.push(path);
        }
    }
    found
}

fn send_outcome(success: bool, output: &[u8]) -> Sent {
    let parsed = serde_json::from_slice::<Value>(output).ok();
    if success {
        let request = parsed.as_ref().and_then(|value| {
            let result = result_of(value);
            result
                .get("requestId")
                .or_else(|| result.pointer("/receipt/requestId"))
                .and_then(Value::as_str)
                .filter(|id| id.len() <= 128)
                .map(str::to_owned)
        });
        return Sent::Accepted(request.unwrap_or_default());
    }
    let code = parsed.as_ref().and_then(|value| {
        value
            .pointer("/error/code")
            .or_else(|| value.get("code"))
            .and_then(Value::as_str)
    });
    match code {
        Some(code) if !SEND_UNKNOWN.contains(&code) => Sent::Refused,
        _ => Sent::Unknown,
    }
}

impl Tasks {
    fn make_room(&mut self, count: usize, terminals: &Terminals) -> Result<(), String> {
        while self.worktrees.len() + count > HISTORY_LIMIT {
            let idle = self
                .worktrees
                .iter()
                .find(|candidate| {
                    !self
                        .worktrees
                        .iter()
                        .any(|work| work.id == candidate.id && active(terminals, work.session))
                })
                .ok_or("本机运行中的 Orca 工作树已达上限")?;
            let id = idle.id.clone();
            self.worktrees.retain(|work| work.id != id);
            self.repos.remove(&id);
        }
        Ok(())
    }
}

fn active(terminals: &Terminals, id: u32) -> bool {
    terminals
        .states()
        .iter()
        .any(|state| state.id == id && state.state != AgentState::Exited)
}

fn load_tasks(cache: &Path) -> Tasks {
    let read = || -> Option<Tasks> {
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.custom_flags(
                windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT,
            );
        }
        let file = options.open(cache).ok()?;
        if !file.metadata().ok()?.is_file() {
            return None;
        }
        let mut bytes = Vec::new();
        file.take(CACHE_LIMIT + 1).read_to_end(&mut bytes).ok()?;
        if bytes.len() as u64 > CACHE_LIMIT {
            return None;
        }
        let mut tasks: Tasks = serde_json::from_slice(&bytes).ok()?;
        if tasks.worktrees.len() > HISTORY_LIMIT || tasks.repos.len() > HISTORY_LIMIT {
            return None;
        }
        for tree in &mut tasks.worktrees {
            if !git::is_work_id(&tree.id)
                || !git::sha(&tree.base)
                || !tasks.repos.contains_key(&tree.id)
            {
                return None;
            }
            tree.session = 0;
        }
        for id in tasks.repos.keys() {
            let trees: Vec<_> = tasks
                .worktrees
                .iter()
                .filter(|tree| &tree.id == id)
                .collect();
            match trees.as_slice() {
                [single] => {
                    validate_scopes(&single.scope.iter().cloned().collect::<Vec<_>>()).ok()?
                }
                [left, right] if left.path != right.path && left.base == right.base => {
                    validate_scopes(&[left.scope.clone()?, right.scope.clone()?]).ok()?;
                }
                _ => return None,
            }
        }
        Some(tasks)
    };
    read().unwrap_or_default()
}

pub(crate) async fn checked_worktree(
    repo: &Path,
    path: &Path,
    base: &str,
    resume: bool,
) -> Result<PathBuf, String> {
    let path = git::project_root(path).await?;
    let known = git::git_text(repo, &["worktree", "list", "--porcelain", "-z"], 256 * 1024).await?;
    if path == repo
        || !known.split('\0').any(|entry| {
            entry.strip_prefix("worktree ").is_some_and(|known| {
                let known = Path::new(known);
                known == path || known.canonicalize().ok().as_ref() == Some(&path)
            })
        })
    {
        return Err("Orca 未返回预期的本机独立工作树".into());
    }
    if resume {
        let args = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
        if git::git_text(repo, &args, 8192).await? != git::git_text(&path, &args, 8192).await? {
            return Err("记录中的工作树已脱离原项目".into());
        }
    }
    let branch = git::git_text(&path, &["symbolic-ref", "--short", "HEAD"], 4096).await?;
    if matches!(branch.trim(), "main" | "master") {
        return Err("Orca 工作树不能使用主分支".into());
    }
    let head = git::resolve(&path, "HEAD").await?;
    if head != base && (!resume || !git::ancestor(&path, base, &head).await) {
        return Err("Orca 工作树脱离了原基线".into());
    }
    Ok(path)
}

fn partner_command(partner: Partner) -> CommandBuilder {
    let mut command = match partner {
        Partner::Codex => CommandBuilder::new("codex"),
        Partner::Gemini => CommandBuilder::new("gemini"),
        Partner::Agy => CommandBuilder::new(crate::agy::agy_program()),
    };
    command.env_remove("SSH_AUTH_SOCK");
    if partner == Partner::Agy {
        crate::agy::strip_sensitive_pty_env(&mut command);
    }
    command.env("GIT_CONFIG_COUNT", "1");
    command.env("GIT_CONFIG_KEY_0", "protocol.allow");
    command.env("GIT_CONFIG_VALUE_0", "never");
    command
}

fn returned_path(value: &Value) -> Result<PathBuf, String> {
    let result = value.get("result").unwrap_or(value);
    let path = result
        .pointer("/worktree/path")
        .or_else(|| result.get("path"))
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or("Orca 未返回本机工作树")?;
    Ok(path)
}

fn validate_scopes(paths: &[String]) -> Result<(), String> {
    if paths.len() > 2 || paths.iter().any(|path| !git::scope(path)) {
        return Err("工作范围须为最多两个安全的相对目录".into());
    }
    if let [left, right] = paths {
        let left = left.to_ascii_lowercase();
        let right = right.to_ascii_lowercase();
        if Path::new(&left).starts_with(&right) || Path::new(&right).starts_with(&left) {
            return Err("并行的两个目录不能重叠".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_worktree_scopes_must_be_relative_and_disjoint() {
        assert!(validate_scopes(&["src".into(), "tests".into()]).is_ok());
        assert!(validate_scopes(&["Src".into(), "src/ui".into()]).is_err());
        assert!(validate_scopes(&["../outside".into()]).is_err());
    }

    #[test]
    fn orca_ide_is_found_when_orca_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(pick_program(&[dir.path().to_owned()]), None);
        std::fs::write(dir.path().join("orca-ide"), b"").unwrap();
        assert_eq!(pick_program(&[PathBuf::from("relative"), dir.path().to_owned()]), Some(dir.path().join("orca-ide")));
        std::fs::write(dir.path().join("orca"), b"").unwrap();
        assert_eq!(pick_program(&[dir.path().to_owned()]), Some(dir.path().join("orca")));
    }

    #[test]
    fn ps_rows_become_agent_rows_and_match_the_card_worktree() {
        let value = serde_json::json!({"ok": true, "result": {"truncated": false, "totalCount": 3, "worktrees": [
            {"worktreeId": "r::/w/bridge-wk-1", "path": "/w/bridge-wk-1", "status": "working", "lastActivityAt": 2000, "preview": "on it",
             "agents": [
                {"paneKey": "a", "state": "done", "agentType": "codex", "prompt": ""},
                {"paneKey": "b", "state": "working", "orcaSessionId": "s-1", "address": "term-7", "agentType": "codex", "prompt": ""}
             ]},
            {"worktreeId": "r::/w/old", "path": "/w/old", "status": "permission", "lastActivityAt": 3000, "agents": []},
            {"worktreeId": "r::/w/idle", "path": "/w/idle", "status": "inactive", "agents": []},
            {"broken": true}
        ]}});
        let rows = parse_ps(&value).unwrap();
        assert_eq!(rows.len(), 3);
        let row = agent_for(&rows, None, Path::new("/w/bridge-wk-1")).unwrap();
        assert_eq!((row.state.as_str(), row.address.as_deref()), ("working", Some("term-7")));
        assert_eq!((row.preview.as_deref(), row.updated_at), (Some("on it"), 2000.0));
        let old = agent_for(&rows, Some("r::/w/old"), Path::new("/elsewhere")).unwrap();
        assert_eq!(old.state, "blocked");
        assert!(agent_for(&rows, None, Path::new("/w/idle")).is_none());
        assert!(parse_ps(&serde_json::json!({"result": {}})).is_err());
        assert!(
            parse_ps(&serde_json::json!({"ok": true, "result": {"truncated": true, "worktrees": []}}))
                .is_err(),
            "truncated ps 必须报错，让清理保守保留工作树"
        );
    }

    #[test]
    fn card_preflight_and_event_selection_fail_closed() {
        let offline = serde_json::json!({"ok":true,"result":{"app":{"running":false}}});
        assert!(!app_running(&offline));
        assert!(check_card_caps(&Caps::default()).is_err());
        let caps = parse_caps(&serde_json::json!({"commands":[
            {"path":["worktree","create"]},{"path":["worktree","ps"]},{"path":["agent","send"]}
        ]}));
        assert!(check_card_caps(&caps).is_ok());
        let row = AgentRow { worktree_id: "a".into(), path: Some("/foo".into()), state: "done".into(),
            orca_session_id: Some("s1".into()), address: Some("term-1".into()), live_terminals: Some(1), preview: None, updated_at: 0. };
        let rows = [row];
        assert!(original_agent(&rows, Some("a"), Path::new("/wrong"), Some("s1"), None).is_err());
        assert!(original_agent(&rows, Some("a"), Path::new("/foo"), Some("other"), None).is_err());
        assert!(original_agent(&rows, Some("a"), Path::new("/foo"), Some("orca_session_id:s1"), Some("term-1")).is_ok());
    }

    #[test]
    fn terminal_only_ps_requires_live_proof_of_the_original_handle() {
        use serde_json::json;
        let ps = json!({"worktrees":[{"worktreeId":"t","path":"/w","status":"active",
            "liveTerminalCount":1,"agents":[],"lastOutputAt":9000}]});
        let mut rows = parse_ps_at(&ps,10000.).unwrap();
        let terminal = json!({"handle":"term-1","connected":true,"writable":true,"worktreeId":"t","worktreePath":"/w"});
        let bound = |rows:&[AgentRow]| original_agent(rows,Some("t"),Path::new("/w"),None,Some("term-1")).is_ok();
        assert!(!bound(&rows));
        assert!(missing_address(&mut rows,None,Path::new("/w")).is_some());
        assert!(missing_address(&mut rows,None,Path::new("/different")).is_none());
        for (key,value) in [("handle",json!("term-2")),("connected",json!(false)),("writable",json!(false)),
                            ("worktreeId",json!("other")),("worktreePath",json!("/other")),("orphaned",json!(true))] {
            let mut other=terminal.clone(); other[key]=value;
            bind_terminal(missing_address(&mut rows,Some("t"),Path::new("/w")).unwrap(),"term-1",&json!({"terminal":other}));
            assert!(!bound(&rows));
        }
        let mut ambiguous = [rows[0].clone(),rows[0].clone()];
        assert!(missing_address(&mut ambiguous,Some("t"),Path::new("/w")).is_none());
        rows[0].live_terminals=Some(2);
        assert!(missing_address(&mut rows,Some("t"),Path::new("/w")).is_none());
        rows[0].live_terminals=Some(1);
        bind_terminal(missing_address(&mut rows,Some("t"),Path::new("/w")).unwrap(),"term-1",&json!({"result":{"terminal":terminal}}));
        assert!(bound(&rows));
        assert!(missing_address(&mut rows,Some("t"),Path::new("/w")).is_none());
        assert!(original_agent(&rows,Some("t"),Path::new("/w"),Some("s2"),Some("term-1")).is_err());
    }

    #[test]
    fn caps_come_from_the_command_schema() {
        let schema = serde_json::json!({"schemaVersion": 1, "commands": [
            {"path": ["worktree", "create"], "allowedFlags": ["json", "agent", "prompt"]},
            {"path": ["terminal", "send"], "flags": [{"name": "terminal"}, {"name": "text"}]},
            {"nested": {"path": ["status"], "allowedFlags": []}}
        ]});
        let caps = parse_caps(&schema);
        assert!(caps.has("worktree create") && caps.flag("worktree create", "agent"));
        assert!(!caps.flag("worktree create", "surface"));
        assert!(caps.flag("terminal send", "text") && caps.has("status"));
        assert!(!caps.has("agent send"));
    }

    /// 对着本机真的 Orca 跑两条只读命令：`cargo test --lib -- --ignored live_orca`。
    #[tokio::test]
    #[ignore]
    async fn live_orca_answers_the_read_only_calls() {
        let dir = tempfile::tempdir().unwrap();
        let orca = Orca::new(dir.path());
        assert!(orca.cli_path().is_some(), "没找到 orca 或 orca-ide");
        let caps = orca.caps(dir.path()).await;
        assert!(caps.has("worktree create") && caps.flag("worktree create", "agent"));
        assert!(caps.has("worktree ps") && caps.has("open") && caps.has("status"));
        eprintln!(
            "chat send: {} · terminal send: {} · surface: {} · activate: {}",
            caps.has("agent send"),
            caps.has("terminal send"),
            caps.flag("worktree create", "surface"),
            caps.has("worktree activate")
        );
        let rows = orca.agents(dir.path()).await.unwrap();
        eprintln!("rows with a live state: {}", rows.len());
    }

    #[test]
    fn launch_results_give_the_terminal_handle_old_and_new() {
        let old = serde_json::json!({"worktree": {"id": "x"}, "agentTerminalHandle": "term-1"});
        assert_eq!(launched_terminal(&old).as_deref(), Some("term-1"));
        let chat = serde_json::json!({"launch": {"outcome": {"kind": "chat", "handle": "c-1"}}});
        assert_eq!(launched_terminal(&chat), None);
        let terminal = serde_json::json!({"launch": {"outcome": {"kind": "terminal", "handle": "term-2"}}});
        assert_eq!(launched_terminal(&terminal).as_deref(), Some("term-2"));
    }

    #[test]
    fn claim_candidates_come_from_worktree_names_and_branches() {
        let listed = "worktree /r\0HEAD aa\0branch refs/heads/main\0\0worktree /w/bridge-wk-9-2\0HEAD bb\0branch refs/heads/x\0\0worktree /w/other\0HEAD cc\0branch refs/heads/orca/bridge-wk-9\0\0";
        assert_eq!(worktree_candidates(listed, "bridge-wk-9"), vec!["/w/bridge-wk-9-2", "/w/other"]);
        assert!(worktree_candidates(listed, "bridge-wk-7").is_empty());
    }

    #[test]
    fn active_terminal_worktrees_are_judged_by_their_output() {
        let value = serde_json::json!({"ok": true, "result": {"worktrees": [
            {"worktreeId": "r::/w/busy", "path": "/w/busy", "status": "active", "liveTerminalCount": 1,
             "lastActivityAt": 1000, "lastOutputAt": 95_000, "preview": "Working (5s • esc to interrupt)", "agents": []},
            {"worktreeId": "r::/w/talking", "path": "/w/talking", "status": "active", "liveTerminalCount": 1,
             "lastActivityAt": 1000, "lastOutputAt": 95_000, "preview": "writing tests", "agents": []},
            {"worktreeId": "r::/w/quiet", "path": "/w/quiet", "status": "active", "liveTerminalCount": 1,
             "lastActivityAt": 1000, "lastOutputAt": 80_000, "preview": "Worked for 50s", "agents": []},
            {"worktreeId": "r::/w/stuck", "path": "/w/stuck", "status": "active", "liveTerminalCount": 1,
             "lastActivityAt": 1000, "lastOutputAt": 80_000, "preview": "Thinking (esc to interrupt)", "agents": []},
            {"worktreeId": "r::/w/closed", "path": "/w/closed", "status": "active", "liveTerminalCount": 0,
             "lastActivityAt": 1000, "lastOutputAt": 80_000, "agents": []},
            // 重开 Orca 以后，旧终端还没有新输出：报不出 lastOutputAt（复测 F-P1-3）。
            {"worktreeId": "r::/w/reopened", "path": "/w/reopened", "status": "active", "liveTerminalCount": 1,
             "lastActivityAt": 1000, "lastOutputAt": null, "preview": "", "agents": []},
            {"worktreeId": "r::/w/fresh", "path": "/w/fresh", "status": "active", "liveTerminalCount": 1,
             "lastActivityAt": 70_000, "lastOutputAt": null, "agents": []},
            {"worktreeId": "r::/w/unknown", "path": "/w/unknown", "status": "active", "liveTerminalCount": 1, "agents": []}
        ]}});
        let rows = parse_ps_at(&value, 100_000.0).unwrap();
        let state = |path: &str| agent_for(&rows, None, Path::new(path)).map(|row| (row.state.clone(), row.updated_at));
        assert_eq!(state("/w/busy"), Some(("working".into(), 95_000.0)));
        assert_eq!(state("/w/talking"), Some(("working".into(), 95_000.0)));
        assert_eq!(state("/w/quiet"), Some(("done".into(), 80_000.0)));
        assert_eq!(state("/w/stuck"), Some(("working".into(), 80_000.0)));
        assert_eq!(state("/w/closed"), None, "no live terminal, nothing to watch");
        // 一分钟没动静算停手，停手的时间记成一分钟前；刚建的、什么时间都不知道的，当它在做。
        assert_eq!(state("/w/reopened"), Some(("done".into(), 40_000.0)));
        assert_eq!(state("/w/fresh"), Some(("working".into(), 70_000.0)));
        assert_eq!(state("/w/unknown"), Some(("working".into(), 0.0)));
    }

    #[test]
    fn orca_counts_as_running_only_when_the_app_is_up() {
        let up = serde_json::json!({"ok": true, "result": {"app": {"running": true}, "runtime": {"state": "ready", "reachable": true}}});
        let closed = serde_json::json!({"ok": true, "result": {"app": {"running": false}, "runtime": {"reachable": false}}});
        let starting = serde_json::json!({"ok": true, "result": {"app": {"running": true}, "runtime": {"reachable": false}}});
        assert!(app_running(&up));
        assert!(!app_running(&closed));
        assert!(!app_running(&starting));
        assert!(!app_running(&serde_json::json!({"ok": false})));
        assert!(app_running(&serde_json::json!({"ok": true, "result": {}})), "older status without the fields");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn terminal_text_and_enter_go_out_separately() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("calls.log");
        let script = dir.path().join("orca");
        std::fs::write(&script, format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\ncase \"$1 $2\" in\n  'agent-context --json') echo '{{\"commands\":[{{\"path\":[\"terminal\",\"send\"],\"allowedFlags\":[\"terminal\",\"text\",\"enter\"]}},{{\"path\":[\"worktree\",\"create\"],\"allowedFlags\":[]}}]}}' ;;\n  'terminal send') echo '{{\"ok\":true,\"result\":{{}}}}' ;;\nesac\n", log.display())).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut orca = Orca::new(dir.path());
        orca.program = script.into_os_string();
        // 短的：字一次、回车一次。
        assert!(matches!(orca.send(dir.path(), None, Some("term-1"), "接着改").await, Sent::Accepted(_)));
        let calls = std::fs::read_to_string(&log).unwrap();
        let sends: Vec<_> = calls.lines().filter(|line| line.starts_with("terminal send")).collect();
        assert_eq!(sends.len(), 2, "{calls}");
        // 长的：字一次，等得久一些再回车，再补一个回车（复测 F-P1-2）。
        std::fs::write(&log, "").unwrap();
        let long = "测试没过：".repeat(300) + "\n第二行";
        let started = std::time::Instant::now();
        assert!(matches!(orca.send(dir.path(), None, Some("term-1"), &long).await, Sent::Accepted(_)));
        assert!(started.elapsed() >= ENTER_AFTER_MAX + ENTER_AGAIN, "{:?}", started.elapsed());
        let calls = std::fs::read_to_string(&log).unwrap();
        let sends: Vec<_> = calls.lines().filter(|line| line.starts_with("terminal send")).collect();
        assert_eq!(sends.len(), 3, "{calls}");
        assert!(sends[0].contains("--text") && !sends[0].contains("--enter") && sends[0].contains(" / 第二行"));
        assert_eq!(sends[1], "terminal send --terminal term-1 --enter --json");
        assert_eq!(sends[2], sends[1]);
        assert_eq!((enter_after(0), enter_after(400), enter_after(100_000)),
            (ENTER_AFTER, Duration::from_millis(600), ENTER_AFTER_MAX));
    }

    #[test]
    fn hook_status_is_read_from_the_result() {
        assert!(hooks_enabled(&serde_json::json!({"result": {"enabled": true, "statuses": []}})));
        assert!(!hooks_enabled(&serde_json::json!({"result": {"enabled": false}})));
        assert!(!hooks_enabled(&serde_json::json!({"result": {}})));
    }

    #[test]
    fn send_outcomes_never_guess_delivery() {
        assert_eq!(
            send_outcome(true, br#"{"result":{"status":"accepted","requestId":"r-1"}}"#),
            Sent::Accepted("r-1".into())
        );
        assert_eq!(send_outcome(true, b"not json"), Sent::Accepted(String::new()));
        assert_eq!(send_outcome(false, br#"{"error":{"code":"terminal_agent"}}"#), Sent::Refused);
        assert_eq!(send_outcome(false, br#"{"error":{"code":"runtime_timeout"}}"#), Sent::Unknown);
        assert_eq!(send_outcome(false, b""), Sent::Unknown);
    }

    #[test]
    fn agy_partner_roundtrips_and_builds_safe_command() {
        let encoded = serde_json::to_string(&Partner::Agy).unwrap();
        assert_eq!(encoded, "\"agy\"");
        let decoded: Partner = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, Partner::Agy);
        let cmd = partner_command(Partner::Agy);
        assert_eq!(cmd.get_env("GIT_CONFIG_KEY_0"), Some(std::ffi::OsStr::new("protocol.allow")));
        assert_eq!(cmd.get_env("GIT_CONFIG_VALUE_0"), Some(std::ffi::OsStr::new("never")));
        assert_eq!(cmd.get_env("SSH_AUTH_SOCK"), None);
    }
}
