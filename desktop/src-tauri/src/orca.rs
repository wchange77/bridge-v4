use crate::{
    git, osc::AgentState, pow::Suite, process::capture, random_token, terminal::Terminals,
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
use subtle::ConstantTimeEq;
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

#[derive(Clone, Deserialize, Serialize)]
pub struct Note {
    pub sender: u8,
    pub round: u8,
    pub text: String,
}

#[derive(Clone, Default, Deserialize, Serialize)]
struct Mailbox {
    #[serde(skip)]
    secrets: Option<[String; 2]>,
    notes: Vec<Note>,
    tripped: bool,
}

const HISTORY_LIMIT: usize = 24;
const CACHE_LIMIT: u64 = 2 * 1024 * 1024;

#[derive(Clone, Default, Deserialize, Serialize)]
struct Tasks {
    worktrees: Vec<Worktree>,
    repos: BTreeMap<String, PathBuf>,
    mail: BTreeMap<String, Mailbox>,
}

pub struct Orca {
    program: OsString,
    tasks: Mutex<Tasks>,
    cache: PathBuf,
    start_gate: tokio::sync::Mutex<()>,
}

impl Orca {
    pub fn new(state_dir: &Path) -> Self {
        let installed = std::env::var_os("HOME")
            .map(PathBuf::from)
            .map(|home| home.join(".local/bin/orca"))
            .filter(|file| file.is_file());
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
        }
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
        endpoint: &str,
        terminals: &Terminals,
        work_id: Option<&str>,
    ) -> Result<Vec<Worktree>, String> {
        self.start_inner(request, endpoint, terminals, work_id, false)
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
        self.start_inner(request, "", terminals, None, true).await
    }

    async fn start_inner(
        &self,
        request: WorkRequest,
        endpoint: &str,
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
        // Mail may have changed while Git was preparing the new worktrees.
        next.mail.retain(|id, mail| {
            if let Some(current) = tasks.mail.get(id) {
                *mail = current.clone();
            }
            next.repos.contains_key(id)
        });
        next.repos.insert(id.clone(), repo);
        if worktrees.len() == 2 {
            next.mail.insert(id, Mailbox::default());
        }
        self.activate(
            &mut tasks,
            next,
            worktrees,
            &request.prompt,
            endpoint,
            terminals,
            acp_mode,
        )
    }

    pub async fn resume(
        &self,
        id: &str,
        endpoint: &str,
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
            endpoint,
            terminals,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn activate(
        &self,
        tasks: &mut Tasks,
        mut next: Tasks,
        mut worktrees: Vec<Worktree>,
        prompt: &str,
        endpoint: &str,
        terminals: &Terminals,
        acp_mode: bool,
    ) -> Result<Vec<Worktree>, String> {
        let id = worktrees[0].id.clone();
        let tokens = next
            .mail
            .get_mut(&id)
            .map(|mailbox| {
                let pair = [secret()?, secret()?];
                mailbox.secrets = Some(pair.clone());
                Ok::<_, String>(pair)
            })
            .transpose()?;
        let first = next.worktrees.len();
        for work in &mut worktrees {
            work.session = 0;
        }
        next.worktrees.extend(worktrees.clone());
        self.save(&next)?;
        let mut started = Vec::new();
        let open = (|| {
            for (index, work) in worktrees.iter_mut().enumerate() {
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
                    if let Some(tokens) = &tokens {
                        command.env(
                            "BRIDGE_MAILBOX_URL",
                            format!("http://{endpoint}/api/mailbox/{}", work.id),
                        );
                        command.env("BRIDGE_MAILBOX_TOKEN", &tokens[index]);
                        text.push_str("\n可用本机 BRIDGE_MAILBOX_URL、BRIDGE_MAILBOX_TOKEN 同另一工作树通报，最多 16 条和 4 轮。只发必要任务摘要。");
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
            if let Some(mailbox) = next.mail.get_mut(&id) {
                mailbox.secrets = None;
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

    pub fn mail(
        &self,
        id: &str,
        token: &str,
        note: Option<(u8, String)>,
    ) -> Result<Vec<Note>, String> {
        let mut tasks = self.tasks.lock();
        let mailbox = tasks.mail.get_mut(id).ok_or("无此任务小邮箱")?;
        let sender = mailbox
            .secrets
            .as_ref()
            .ok_or("任务小邮箱尚未续接")?
            .iter()
            .position(|secret| bool::from(secret.as_bytes().ct_eq(token.as_bytes())))
            .ok_or("任务小邮箱未授权")?;
        if let Some((round, text)) = note {
            let previous = mailbox.clone();
            let result = mailbox.post(sender as u8, round, text);
            let changed =
                previous.tripped != mailbox.tripped || previous.notes.len() != mailbox.notes.len();
            if changed && let Err(error) = self.save(&tasks) {
                tasks.mail.insert(id.to_owned(), previous);
                return Err(error);
            }
            result?;
        }
        Ok(tasks.mail[id].notes.clone())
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
            self.mail.remove(&id);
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
        if tasks.worktrees.len() > HISTORY_LIMIT
            || tasks.repos.len() > HISTORY_LIMIT
            || tasks.mail.len() > HISTORY_LIMIT
        {
            return None;
        }
        for (id, mailbox) in &tasks.mail {
            if tasks.worktrees.iter().filter(|work| &work.id == id).count() != 2 {
                return None;
            }
            let mut checked = Mailbox::default();
            for note in &mailbox.notes {
                if note.sender > 1 {
                    return None;
                }
                checked
                    .post(note.sender, note.round, note.text.clone())
                    .ok()?;
            }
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
                [left, right]
                    if left.path != right.path
                        && left.base == right.base
                        && tasks.mail.contains_key(id) =>
                {
                    validate_scopes(&[left.scope.clone()?, right.scope.clone()?]).ok()?;
                }
                _ => return None,
            }
        }
        Some(tasks)
    };
    read().unwrap_or_default()
}

async fn checked_worktree(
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

fn secret() -> Result<String, String> {
    random_token::<24>().map_err(|_| "任务小邮箱令牌生成失败".into())
}

impl Mailbox {
    fn post(&mut self, sender: u8, round: u8, text: String) -> Result<(), String> {
        let last_round = self.notes.last().map_or(1, |note| note.round);
        if self.notes.len() >= 16 || round > 4 {
            self.tripped = true;
        }
        if self.tripped {
            return Err("任务小邮箱已达 16 条或 4 轮上限".into());
        }
        if round < last_round
            || round > last_round + u8::from(!self.notes.is_empty())
            || text.is_empty()
            || text.len() > 1024
            || !crate::brain::shareable_hint(&text)
        {
            return Err("任务小邮箱轮次或内容无效".into());
        }
        self.notes.push(Note {
            sender,
            round,
            text,
        });
        Ok(())
    }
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
    fn mailbox_latches_at_sixteen_messages_and_four_rounds() {
        fn mailbox() -> Mailbox {
            Mailbox {
                secrets: Some(["a".into(), "b".into()]),
                notes: Vec::new(),
                tripped: false,
            }
        }
        let mut first = mailbox();
        for n in 0..16 {
            first.post(n % 2, n / 4 + 1, "ready".into()).unwrap();
        }
        assert!(first.post(1, 4, "last".into()).is_err());
        let mut second = mailbox();
        assert!(second.post(0, 5, "overflow".into()).is_err());
        assert!(second.post(0, 1, "after the trip".into()).is_err());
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
