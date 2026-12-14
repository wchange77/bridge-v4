use super::{Arc, Cleaner, Project, Session, Vessel, git, wire};
use crate::{
    discover,
    process::{capture, capture_tail},
};
use serde::Serialize;
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

#[cfg(test)]
mod tests;

#[derive(Serialize)]
pub struct ProjectEntry {
    pub(crate) project_id: String,
    pub(crate) repo: String,
    path: PathBuf,
    local: bool,
    bound: bool,
    readiness: Readiness,
}

#[derive(Serialize)]
struct Condition {
    available: Option<bool>,
    reason: Option<String>,
    checked_at: Option<i64>,
}

impl Condition {
    fn checked(result: Result<(), String>) -> Self {
        Self {
            available: Some(result.is_ok()),
            reason: result.err(),
            checked_at: Some(time::OffsetDateTime::now_utc().unix_timestamp()),
        }
    }

    fn pending(reason: &str) -> Self {
        Self {
            available: None,
            reason: Some(reason.into()),
            checked_at: None,
        }
    }
}

#[derive(serde::Deserialize, Serialize)]
struct Recipient {
    member: String,
    access: String,
}

#[derive(serde::Deserialize)]
struct Grant {
    project_id: String,
    repo: String,
    access: Option<String>,
    git_key_count: Option<usize>,
    recipients: Option<Vec<Recipient>>,
}
#[derive(serde::Deserialize)]
struct Reply {
    projects: Vec<Grant>,
}

async fn project_grant(session: &Session, project: &str, repo: &str) -> Result<Grant, String> {
    session.client.join_info::<Reply>(Some(project)).await?.projects.into_iter()
        .find(|p| p.project_id == project && p.repo == repo).ok_or_else(|| CHANGED.into())
}

pub(super) async fn recipients(session: &Session, project: &str, repo: &str) -> Result<Vec<String>, String> {
    let grant = project_grant(session, project, repo).await?;
    if !grant.access.as_deref().is_some_and(writable) { return Err("当前成员没有派卡权限".into()); }
    Ok(grant.recipients.ok_or("舰艇未列出可接卡成员")?.into_iter()
        .filter(|p| writable(&p.access) && git::safe_id(&p.member, 80)).map(|p| p.member).collect())
}

#[derive(Serialize)]
pub struct Readiness {
    view: Condition,
    pull: Condition,
    assign: Condition,
    start: Condition,
    #[serde(skip_serializing_if = "Option::is_none")]
    git_key_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    recipients: Option<Vec<Recipient>>,
}

fn writable(access: &str) -> bool {
    matches!(access, "handback" | "merge" | "owner")
}

impl Readiness {
    fn initial(bound: bool, full: bool, member: bool) -> Self {
        let start = if !bound {
            Condition::checked(Err(if full {
                "本机已登记 16 项，仍可查看、拉取或派给其他成员"
            } else {
                "请先拉取并关联本机仓库"
            }.into()))
        } else if !member {
            Condition::checked(Err("本机开工还需成员授权".into()))
        } else {
            Condition::pending("待核对执行端与本机分支")
        };
        Self {
            view: Condition::checked(Ok(())),
            pull: Condition::pending("待核对 Git 门卫和工作目录"),
            assign: Condition::pending("派卡时由舰艇确认权限"),
            start,
            git_key_count: None,
            recipients: None,
        }
    }

    fn apply_pull(&mut self, basis: Result<(), String>, count: Option<usize>) {
        self.git_key_count = count;
        self.pull = Condition::checked(basis.map_err(|reason| match count {
            Some(0) if reason == SSH_REFUSED =>
                "当前成员没有登记适用于这个项目的公钥。请在舰艇「成员 → git 钥匙」保存后核对数量，再刷新门卫。".into(),
            Some(_) if reason == SSH_REFUSED =>
                "已有登记，Git 门卫仍未接受本机 SSH 身份。请核对这台设备的公钥并刷新门卫。".into(),
            _ => reason,
        }));
    }

    fn apply_access(&mut self, access: Option<&str>) {
        if access.is_some_and(writable) {
            self.assign = Condition::checked(Ok(()));
        } else if matches!(access, Some("ro" | "read")) {
            self.assign = Condition::checked(Err("这个项目只有查看权限".into()));
            self.start = Condition::checked(Err("本机开工需要交回权限".into()));
        }
    }
}

#[derive(Serialize)]
pub struct ProjectCheckout {
    path: PathBuf,
    branch: String,
    updated: bool,
    bound: bool,
}

const CHANGED: &str = "项目授权或本机目录已变化，请刷新舰艇项目";
const SSH_REFUSED: &str = "Git 门卫未接受本机 SSH 身份。请在舰艇「成员 → git 钥匙」核对公钥和项目范围，并由机主刷新门卫。";
const ACCESS: &str = "无法从舰艇拉取，请核对网络、Git 门卫的主机指纹和此项目的 SSH 公钥授权";
const DIRTY: &str = "本机有未提交或未跟踪的文件，请先保存改动再更新";

fn project_dir() -> Result<PathBuf, String> {
    discover::user_home()
        .map(|home| home.join("work").join("vessel"))
        .ok_or_else(|| "找不到本机项目目录".into())
}

fn gate_repo(repo: &str) -> bool {
    wire::repo_id(repo) && !repo.contains('/') && !repo.ends_with(".git") && !repo.ends_with('.')
}

impl Vessel {
    pub async fn available_projects(&self) -> Result<Vec<ProjectEntry>, String> {
        self.entries(&self.session()?).await
    }

    /// 运行中的桌面实测当前设备身份和项目清单。只对排序后的公开编号与仓库名求摘要。
    pub async fn fleet_check(&self) -> Result<(String, usize, String), String> {
        let session = self.session()?;
        let who = session.client.whoami().await?;
        if session.launch_binding != session.client.help_binding(&who) || !self.still(&session) {
            return Err(CHANGED.into());
        }
        let mut entries = self.entries(&session).await?.into_iter()
            .map(|row| (row.project_id, row.repo)).collect::<Vec<_>>();
        if entries.is_empty() || !self.still(&session) { return Err(CHANGED.into()); }
        entries.sort();
        let bytes = serde_json::to_vec(&entries).map_err(|_| CHANGED)?;
        Ok((who.device, entries.len(), hex::encode(ring::digest::digest(&ring::digest::SHA256, &bytes))))
    }

    pub(super) async fn entries(&self, session: &Arc<Session>) -> Result<Vec<ProjectEntry>, String> {
        let grants = session.client.granted_projects().await?;
        if !self.still(session) {
            return Err(CHANGED.into());
        }
        let root = match &self.config_dir {
            Some(dir) if !self.reads_user_config() => dir.join("projects"),
            _ => project_dir()?,
        };
        let inbox = session.inbox.lock();
        if inbox.auth_expired {
            return Err("设备授权已失效，请重新连接舰艇".into());
        }
        Ok(grants
            .into_iter()
            .filter_map(|(project_id, repo)| {
                if !gate_repo(&repo) || inbox.revoked_projects.contains(&project_id) {
                    return None;
                }
                let configured = session
                    .projects
                    .get(&project_id)
                    .filter(|(name, _)| *name == repo)
                    .and_then(|(_, path)| path.clone())
                    .filter(|path| !discover::has_private_segment(path));
                let bound = configured.is_some();
                let path = configured.unwrap_or_else(|| root.join(&repo));
                let local = path.is_dir() && check_path(&path).is_ok();
                // Windows 首次拉取后也用 Git 工作区的规范路径（包括尚未登记的项目）。
                let path = if local {
                    path.canonicalize().unwrap_or(path)
                } else {
                    path
                };
                let full = session.projects.len() >= 16 && !session.projects.contains_key(&project_id);
                Some(ProjectEntry {
                    project_id,
                    repo,
                    local,
                    bound: bound && local,
                    readiness: Readiness::initial(
                        bound && local,
                        full,
                        session.client.has_member_token(),
                    ),
                    path,
                })
            })
            .collect())
    }

    /// 只检查选中项目，清单刷新和普通对话不探测 Git、成员或执行器。
    pub async fn project_readiness(
        &self,
        project: &str,
        repo: &str,
        desk: &crate::desk::Desk,
    ) -> Result<Readiness, String> {

        let session = self.session()?;
        let row = self.entries(&session).await?.into_iter()
            .find(|row| row.project_id == project && row.repo == repo)
            .ok_or(CHANGED)?;
        if !self.still(&session) { return Err(CHANGED.into()); }
        let remote = gate_url(&session, repo)?;
        let dir = self.config_dir.as_deref().ok_or(CHANGED)?;
        let basis = pull_basis(&row, &remote, dir).await;
        let mut ready = row.readiness;
        let executor = if ready.start.available.is_none() {
            desk.orca.card_ready(desk.state_dir(), "codex").await
        } else { Ok(()) };
        // Git 和 Orca 都可能很慢。最后从同一次授权快照读取自己的角色与可接卡成员。
        let grant = project_grant(&session, project, repo).await?;
        if !self.still(&session) { return Err(CHANGED.into()); }
        ready.apply_access(grant.access.as_deref());
        if ready.assign.available == Some(true) {
            ready.recipients = grant.recipients.map(|members| members.into_iter()
                .filter(|p| writable(&p.access) && git::safe_id(&p.member, 80))
                .collect());
        }
        if ready.start.available.is_none() {
            if let Err(reason) = executor {
                ready.start = Condition::checked(Err(reason));
            } else if ready.assign.available == Some(true) {
                match &basis {
                    Ok(head) if git::resolve(&row.path, "HEAD").await.as_ref().ok() == Some(head) => {
                        ready.start = Condition::checked(Ok(()));
                    }
                    Ok(_) => ready.start = Condition::pending("本机与舰艇分支不同，请先同步再核对"),
                    Err(_) => ready.start = Condition::pending("无法核对基线，开工时需另验任务锁定的提交"),
                }
            }
        }
        ready.apply_pull(basis.map(|_| ()), grant.git_key_count);
        // SSH 期间可能换了用户或项目授权，重读后才返回收件人。
        if !self.entries(&session).await?.iter().any(|p|
            p.project_id == project && p.repo == repo && p.path == row.path && p.bound == row.bound)
        {
            return Err(CHANGED.into());
        }
        Ok(ready)
    }

    pub async fn pull_project(
        &self,
        project: &str,
        repo: &str,
        path: &Path,
        cleaner: Arc<Cleaner>,
        notify: impl Fn(bool) + Send + Sync + 'static,
    ) -> Result<ProjectCheckout, String> {
        let _serial = self
            .pulling
            .try_lock()
            .map_err(|_| "正在拉取另一个项目，请稍候")?;
        let session = self.session()?;
        // 前端只能原样确认刚展示的选项，不能指定任意 Git 地址或写入目录。
        let row = self
            .entries(&session)
            .await?
            .into_iter()
            .find(|p| p.project_id == project && p.repo == repo && p.path == path)
            .ok_or(CHANGED)?;
        let remote = gate_url(&session, &row.repo)?;
        let current = || {
            if self.still(&session) {
                let inbox = session.inbox.lock();
                if !inbox.auth_expired && !inbox.revoked_projects.contains(project) {
                    return Ok(());
                }
            }
            Err(CHANGED.to_owned())
        };
        let (branch, updated) = checkout(&row, &remote, current).await?;
        current()?;
        let bound = match session.projects.get(project) {
            Some((name, Some(local))) if name == repo => local == &row.path,
            Some((name, _)) if name != repo => false,
            None if session.projects.len() >= 16 => false,
            _ => {
                if let Some(mut input) = self.load_auto_connect_request() {
                    input.projects.retain(|p| p.project_id != project);
                    input.projects.push(Project {
                        project_id: project.to_owned(),
                        repo: repo.to_owned(),
                        path: Some(row.path.clone()),
                    });
                    self.connect_checked(input, cleaner, notify, Some(&session))
                        .await
                        .is_ok()
                } else {
                    false
                }
            }
        };
        let path = row.path.canonicalize().map_err(|_| CHANGED)?;
        check_path(&path)?;
        Ok(ProjectCheckout {
            path,
            branch,
            updated,
            bound,
        })
    }
}

pub(super) fn gate_url(session: &Session, repo: &str) -> Result<String, String> {
    let endpoint = wire::origin(&session.endpoint)?;
    let host = endpoint.host_str().ok_or("舰艇地址无效")?;
    Ok(format!("ssh://bridge-vessel@{host}:2222/{repo}.git"))
}

async fn pull_basis(row: &ProjectEntry, remote: &str, dir: &Path) -> Result<String, String> {
    check_path(&row.path)?;
    let reference = if row.local {
        format!("refs/heads/{}", clean_branch(&row.path, remote).await?)
    } else {
        if row.path.try_exists().map_err(|_| CHANGED)? { return Err(CHANGED.into()); }
        "HEAD".to_owned()
    };
    let output = run(dir, &["ls-remote", "--exit-code", "--", remote, &reference], ACCESS).await?;
    output.lines().find_map(|line| {
        let (sha, name) = line.split_once('\t')?;
        (name == reference && git::sha(sha)).then(|| sha.to_owned())
    }).ok_or_else(|| "舰艇分支尚无可核对的提交".into())
}

fn check_path(path: &Path) -> Result<(), String> {
    if !path.is_absolute() || discover::has_private_segment(path) {
        return Err("请选择本机公开项目目录".into());
    }
    for parent in path.ancestors() {
        #[cfg(target_os = "macos")]
        if matches!(parent.to_str(), Some("/var" | "/tmp"))
            && matches!(
                (
                    parent.to_str(),
                    fs::read_link(parent).ok().as_deref().and_then(Path::to_str)
                ),
                (Some("/var"), Some("private/var" | "/private/var"))
                    | (Some("/tmp"), Some("private/tmp" | "/private/tmp"))
            )
        {
            // 仅接受系统根下指向 /private 对应目录的链接。子路径仍逐段核对。
            continue;
        }
        match parent.symlink_metadata() {
            Ok(meta) if discover::actual_directory(&meta) => {}
            Ok(_) => return Err("项目路径被文件、符号链接或重解析点占用".into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err("无法核对本机目录".into()),
        }
    }
    Ok(())
}

pub(super) async fn run(dir: &Path, args: &[&str], error: &str) -> Result<String, String> {
    let mut git = git::command(dir);
    let protocols = "ssh";
    #[cfg(test)]
    let protocols = if args.iter().any(|s| s.starts_with("file://")) {
        "file"
    } else {
        protocols
    };
    git.env("GIT_ALLOW_PROTOCOL", protocols)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", if cfg!(windows) { "NUL" } else { "/dev/null" })
        .env_remove("GIT_CONFIG_PARAMETERS")
        .env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes -o StrictHostKeyChecking=yes -o ConnectTimeout=10 -o ForwardAgent=no")
        .args(["-c", "core.hooksPath=/dev/null", "-c", "core.fsmonitor=false"])
        .args(args);
    if args.starts_with(&["ls-remote", "--exit-code"]) {
        let (status, output) = capture_tail(&mut git, Duration::from_secs(15), 8192).await?;
        if !status.success() {
            return Err(gate_error(&output).to_owned());
        }
        return Ok(String::from_utf8_lossy(&output).into_owned());
    }
    let timeout = Duration::from_secs(180);
    if matches!(args.first(), Some(&"clone" | &"fetch")) {
        let (status, output) = capture_tail(&mut git, timeout, 8192).await?;
        if !status.success() {
            return Err(gate_error(&output).to_owned());
        }
        return Ok(String::new());
    }
    let (status, output) = capture(&mut git, timeout, 64 * 1024).await?;
    if !status.success() {
        return Err(error.into());
    }
    Ok(String::from_utf8_lossy(&output).trim_end().to_owned())
}

// 只显示固定提示。远端原始错误可能带本机路径、身份或其他仓库信息。
fn gate_error(output: &[u8]) -> &'static str {
    let text = String::from_utf8_lossy(output);
    if text.contains("Host key verification failed")
        || text.contains("HOST IDENTIFICATION HAS CHANGED")
    {
        "Git 门卫主机指纹未通过验证。请先与机主核对，保留已有的主机记录。"
    } else if text.contains("Permission denied (publickey") {
        SSH_REFUSED
    } else if text.contains("没有这个仓库或无权访问") {
        "请向机主核对舰艇托管仓和这把钥匙的项目权限。"
    } else {
        ACCESS
    }
}

pub(super) async fn clean_branch(dir: &Path, remote: &str) -> Result<String, String> {
    let mismatch = "目录已被其他仓库占用，请检查项目绑定。未改动原目录";
    if !dir
        .join(".git")
        .symlink_metadata()
        .is_ok_and(|m| discover::actual_directory(&m))
        || run(dir, &["remote", "get-url", "--all", "origin"], mismatch).await? != remote
        || run(dir, &["ls-remote", "--get-url", remote], mismatch).await? != remote
    {
        return Err(mismatch.into());
    }
    let branch = run(
        dir,
        &["symbolic-ref", "--quiet", "--short", "HEAD"],
        "请先切换到本机分支",
    )
    .await?;
    if !wire::branch(&branch) {
        return Err("分支名无效，无法更新".into());
    }
    let upstream = "当前分支没有跟踪同名舰艇分支，请先检查分支";
    if run(
        dir,
        &["rev-parse", "--symbolic-full-name", "@{upstream}"],
        upstream,
    )
    .await?
        != format!("refs/remotes/origin/{branch}")
    {
        return Err(upstream.into());
    }
    if !run(
        dir,
        &["status", "--porcelain", "-z", "--untracked-files=normal"],
        DIRTY,
    )
    .await?
    .is_empty()
    {
        return Err(DIRTY.into());
    }
    Ok(branch)
}

async fn checkout(
    row: &ProjectEntry,
    remote: &str,
    current: impl Fn() -> Result<(), String>,
) -> Result<(String, bool), String> {
    let path = &row.path;
    check_path(path)?;
    if !row.local {
        let parent = path.parent().ok_or("本机项目目录无效")?;
        fs::create_dir_all(parent).map_err(|_| "无法创建项目父目录")?;
        let draft = tempfile::Builder::new()
            .prefix(".bridge-")
            .tempdir_in(parent)
            .map_err(|_| "无法创建临时项目目录")?;
        current()?;
        run(
            draft.path(),
            &[
                "clone",
                "--quiet",
                "--no-recurse-submodules",
                "--",
                remote,
                ".",
            ],
            ACCESS,
        )
        .await?;
        let branch = clean_branch(draft.path(), remote).await?;
        current()?;
        if path.try_exists().map_err(|_| CHANGED)? {
            return Err(CHANGED.into());
        }
        fs::rename(draft.path(), path).map_err(|_| "无法保存项目，目标目录可能已被占用")?;
        let _ = draft.keep();
        return Ok((branch, true));
    }

    let branch = clean_branch(path, remote).await?;
    let before = git::resolve(path, "HEAD").await?;
    current()?;
    let tracking = format!("refs/remotes/origin/{branch}");
    let refspec = format!("refs/heads/{branch}:{tracking}");
    run(
        path,
        &[
            "fetch",
            "--no-tags",
            "--no-write-fetch-head",
            "--no-recurse-submodules",
            "--",
            remote,
            &refspec,
        ],
        ACCESS,
    )
    .await?;
    let next = git::resolve(path, &tracking).await?;
    if clean_branch(path, remote).await? != branch || git::resolve(path, "HEAD").await? != before {
        return Err("拉取期间分支有变动，请重新检查".into());
    }
    current()?;
    if before == next {
        return Ok((branch, false));
    }
    if !git::ancestor(path, &before, &next).await {
        return Err("本机有独立提交，无法快进。请检查分支后手动处理".into());
    }
    current()?;
    run(
        path,
        &[
            "merge",
            "--ff-only",
            "--no-autostash",
            "--no-overwrite-ignore",
            "--quiet",
            &next,
        ],
        "无法快进，保留本机工作区，请检查 Git 状态",
    )
    .await?;
    Ok((branch, true))
}
