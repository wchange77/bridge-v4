//! 第 5 步「清理建议」在舰桥这头（用户 12-04 定）：合并了的卡、交了的审查留下的 Orca 工作树，
//! 展示完整清单，确认后 5 秒内可撤销。执行时只复核已选的工作树。
//!
//! 只清这台舰桥自己记过的工作树：两份舰桥共用一个 Orca 时，不碰对方的。照参考项目第 11 节，这几种不动：
//! 智能体还在跑、它问你的话还没定、有没提交的改动、工作树上的提交不是交回或审的那一个（有只在本机的提交）、
//! 被锁住、读不出状态。删的时候不带 --force。

use super::{CardBoard, Kind, Phase, Run, now};
use crate::{
    desk::Desk,
    git,
    orca::{self, AgentRow},
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const LEFTOVERS_FILE: &str = "card-leftovers.json";
const LEFTOVER_LIMIT: usize = 200;
/// 多久重新核一遍（秒）；卡合并了、审查交了会提前核。
const SCAN_EVERY: i64 = 300;

/// 卡的记录里已经没有、工作树还在 Orca 里的：记录太多被裁掉的卡、被新一轮审查替掉的审查卡。
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct Leftover {
    #[serde(default)]
    scope: String,
    #[serde(default)]
    project: String,
    #[serde(default)]
    key: String,
    pub work_id: String,
    pub goal: String,
    pub kind: Kind,
    pub worktree: PathBuf,
    pub repo: PathBuf,
    /// 工作树上应该是这个提交：交回的、审的那一个。
    pub head: String,
    #[serde(default)]
    pub open_asks: bool,
}

/// 一棵用完的工作树。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Spent {
    scope: String,
    project: String,
    key: String,
    pub work_id: String,
    pub goal: String,
    pub kind: Kind,
    pub worktree: PathBuf,
    /// 不清的原因。
    pub kept: Option<String>,
    #[serde(skip)]
    repo: PathBuf,
    pub head: String,
}

/// 只接受清单中的原登录、项目和执行。实际操作的路径始终取自本机记录。
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TidyTarget {
    pub scope: String,
    pub project: String,
    pub key: String,
    pub work_id: String,
    pub worktree: PathBuf,
    pub head: String,
}

impl TidyTarget {
    fn matches(&self, spent: &Spent) -> bool {
        self.scope == spent.scope && self.project == spent.project && self.key == spent.key
            && self.work_id == spent.work_id && self.worktree == spent.worktree && self.head == spent.head
    }
}

/// 给首页的：能清的、用完了但不动的（带原因）。
#[derive(Clone, Debug, Default, Serialize)]
pub struct TidyView {
    pub ready: Vec<Spent>,
    pub kept: Vec<Spent>,
    pub checked_at: i64,
}

/// 清完的结果：清了几棵，没动的各是什么原因。
#[derive(Clone, Debug, Serialize)]
pub struct Tidied {
    pub removed: usize,
    pub kept: Vec<String>,
}

#[derive(Default)]
pub(super) struct Tidy {
    view: TidyView,
    /// 卡合并了、审查交了：下一轮马上再核。
    stale: bool,
}

/// 用完了的卡留下的工作树：合并了的卡，交了的审查（被替掉的审查卡不管交没交，都过时了）。
pub(super) fn leftover(run: &Run, replaced: bool) -> Option<Leftover> {
    let worktree = run.worktree.clone()?;
    let head = match run.kind {
        Kind::Work if run.phase == Phase::Merged => run.checked.as_ref()?.commit.clone(),
        Kind::Review if replaced || (run.phase == Phase::Returned && run.review.as_ref().is_some_and(|review| review.sent)) => {
            run.review.as_ref()?.head_sha.clone()
        }
        _ => return None,
    };
    git::sha(&head).then(|| Leftover {
        scope: run.scope.clone(),
        project: run.card.project_id.clone(),
        key: run.key().to_owned(),
        work_id: run.card.work_id.clone(),
        goal: run.card.goal.clone(),
        kind: run.kind,
        worktree,
        repo: run.repo.clone(),
        head,
        open_asks: run.asks.iter().any(|ask| ask.reply.is_none()),
    })
}

/// 比较两个工作树路径是否相同：两边都规范化失败时不把 `None == None` 误判为相等。
fn same_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (a.canonicalize().ok(), b.canonicalize().ok()) {
        (Some(ca), Some(cb)) => ca == cb,
        _ => false,
    }
}

fn spent(left: Leftover, kept: Option<String>) -> Spent {
    Spent {
        scope: left.scope,
        project: left.project,
        key: left.key,
        work_id: left.work_id,
        goal: left.goal,
        kind: left.kind,
        worktree: left.worktree,
        kept,
        repo: left.repo,
        head: left.head,
    }
}

/// `git worktree list --porcelain` 里这棵是不是被锁住了。
fn locked(listed: &str, worktree: &Path) -> bool {
    let same = |path: &str| same_path(Path::new(path), worktree);
    listed
        .split("\n\n")
        .filter(|entry| entry.lines().next().and_then(|line| line.strip_prefix("worktree ")).is_some_and(same))
        .any(|entry| entry.lines().any(|line| line == "locked" || line.starts_with("locked ")))
}

/// 这棵能不能清；不能就说为什么。
async fn check(spent: &Spent, rows: &Result<Vec<AgentRow>, String>) -> Result<(), String> {
    let rows = match rows {
        Ok(rows) => rows,
        Err(why) if why.contains("截断") => return Err(why.clone()),
        Err(_) => return Err("Orca 没开，看不出智能体还在不在跑".into()),
    };
    if let Some(row) = orca::agent_for(rows, None, &spent.worktree)
        && (matches!(row.state.as_str(), "working" | "blocked" | "waiting")
            || row.preview.as_deref().is_some_and(|screen| screen.contains("esc to interrupt")))
    {
        return Err("智能体还在跑".into());
    }
    let unreadable = |_| "读不出这棵工作树的状态".to_owned();
    let head = git::git_text(&spent.worktree, &["rev-parse", "HEAD"], 256).await.map_err(unreadable)?;
    if head.trim() != spent.head {
        return Err("工作树上的提交不是交回或审的那一个，可能有只在本机的提交".into());
    }
    let status = git::git_text(&spent.worktree, &["status", "--porcelain", "--ignored=matching"], 64 * 1024)
        .await
        .map_err(unreadable)?;
    if status.lines().any(|line| line.starts_with("!! ")) {
        return Err("有 Git 忽略的文件，请先核对并保留产物".into());
    }
    if !status.trim().is_empty() {
        return Err("有没提交的改动".into());
    }
    let listed = git::git_text(&spent.repo, &["worktree", "list", "--porcelain"], 256 * 1024)
        .await
        .map_err(unreadable)?;
    if locked(&listed, &spent.worktree) {
        return Err("被锁住了".into());
    }
    Ok(())
}

pub(super) fn load(state_dir: &Path) -> Vec<Leftover> {
    let file = state_dir.join(LEFTOVERS_FILE);
    let read = || -> Option<Vec<Leftover>> {
        let meta = std::fs::symlink_metadata(&file).ok()?;
        if !meta.is_file() || meta.len() > 1024 * 1024 {
            return None;
        }
        serde_json::from_slice(&std::fs::read(&file).ok()?).ok()
    };
    read()
        .unwrap_or_default()
        .into_iter()
        .filter(|left| git::is_work_id(&left.work_id) && git::sha(&left.head) && left.worktree.is_absolute())
        .collect()
}

fn save(state_dir: &Path, leftovers: &[Leftover]) -> Result<(), String> {
    let mut temp = tempfile::NamedTempFile::new_in(state_dir).map_err(|_| "工作树记录不可创建")?;
    serde_json::to_writer(&mut temp, leftovers).map_err(|_| "工作树记录不可编码")?;
    temp.as_file().sync_all().map_err(|_| "工作树记录无法同步")?;
    temp.persist(state_dir.join(LEFTOVERS_FILE)).map_err(|_| "工作树记录不可保存")?;
    Ok(())
}

impl CardBoard {
    /// 卡的记录里没了、工作树还在的，记下来等清理。
    pub(super) fn retire(&self, runs: &[Run], replaced: bool) {
        let fresh: Vec<Leftover> = runs.iter().filter_map(|run| leftover(run, replaced)).collect();
        if fresh.is_empty() {
            return;
        }
        let mut leftovers = self.leftovers.lock();
        for left in fresh {
            if !leftovers.iter().any(|known| same_path(&known.worktree, &left.worktree)) {
                leftovers.push(left);
            }
        }
        let extra = leftovers.len().saturating_sub(LEFTOVER_LIMIT);
        leftovers.drain(..extra);
        if let Some(dir) = self.file.parent() {
            let _ = save(dir, &leftovers);
        }
        self.tidy.lock().stale = true;
    }

    /// 这棵工作树又被活跃卡领用或复用：从待清理列表里移出。
    pub(super) fn unretire(&self, worktree: &Path) {
        let mut leftovers = self.leftovers.lock();
        let before = leftovers.len();
        leftovers.retain(|left| !same_path(&left.worktree, worktree));
        if leftovers.len() != before {
            if let Some(dir) = self.file.parent() {
                let _ = save(dir, &leftovers);
            }
            self.tidy.lock().stale = true;
        }
    }

    /// 卡合并了、审查交了：下一轮马上再核一遍。
    pub(super) fn tidy_soon(&self) {
        self.tidy.lock().stale = true;
    }

    fn can_see_tree(&self, scope: &str, project: &str, path: &Path) -> bool {
        let Some(vessel) = &self.vessel else { return cfg!(test) };
        vessel.authorized_session(project).is_ok_and(|session| {
            session.launch_binding == scope
                && session.inbox.lock().online.contains(project)
                && session.projects.get(project).and_then(|(_, root)| root.as_deref()) == Some(path)
        })
    }

    /// 用完的工作树，还没核过。仍在 `runs` 里的活跃/在册工作树不从 `leftovers` 重复出列。
    fn candidates(&self) -> Vec<Spent> {
        let runs = self.runs.lock();
        let held: Vec<PathBuf> = runs.values().filter_map(|run| run.worktree.clone()).collect();
        let mut list: Vec<Spent> = runs
            .values()
            .filter(|run| self.allowed(run))
            .filter_map(|run| {
                let open = run.asks.iter().any(|ask| ask.reply.is_none());
                leftover(run, false).map(|left| spent(left, open.then(|| "它问你的话、想出的卡还没定".to_owned())))
            })
            .collect();
        drop(runs);
        list.extend(
            self.leftovers
                .lock()
                .iter()
                .filter(|left| self.can_see_tree(&left.scope, &left.project, &left.repo))
                .filter(|left| !held.iter().any(|path| same_path(path, &left.worktree)))
                .cloned()
                .map(|left| {
                    let kept = left.open_asks.then(|| "它问你的话、想出的卡还没定".to_owned());
                    spent(left, kept)
                }),
        );
        list
    }

    pub fn tidy_view(&self) -> TidyView {
        let mut view = self.tidy.lock().view.clone();
        let allowed = |s: &Spent| self.can_see_tree(&s.scope, &s.project, &s.repo);
        view.ready.retain(allowed);
        view.kept.retain(allowed);
        view
    }

    /// 核一遍用完的工作树：五分钟一次，卡合并了、审查交了提前核。已经不在的不再记。返回界面要不要刷新。
    pub async fn tidy_scan(&self, desk: &Desk) -> bool {
        {
            let tidy = self.tidy.lock();
            if !tidy.stale && now() - tidy.view.checked_at < SCAN_EVERY {
                return false;
            }
        }
        let mut candidates = self.candidates();
        let rows = if candidates.is_empty() { Ok(Vec::new()) } else { desk.orca.agents(desk.state_dir()).await };
        let mut view = TidyView { checked_at: now(), ..TidyView::default() };
        for mut spent in candidates.drain(..) {
            if !spent.worktree.is_dir() {
                self.forget(&spent);
                continue;
            }
            if spent.kept.is_none() {
                spent.kept = check(&spent, &rows).await.err();
            }
            if spent.kept.is_some() { view.kept.push(spent) } else { view.ready.push(spent) }
        }
        let mut tidy = self.tidy.lock();
        let changed = (&tidy.view.ready, &tidy.view.kept) != (&view.ready, &view.kept);
        tidy.view = view;
        tidy.stale = false;
        changed
    }

    /// 清理：每棵删之前再核一遍，不带 --force；清掉的不再记。
    pub async fn tidy(&self, desk: &Desk, targets: &[TidyTarget]) -> Result<Tidied, String> {
        let view = self.tidy_view();
        if targets.is_empty() || targets.len() > view.ready.len() || targets.iter().any(|t| !view.ready.iter().any(|s| t.matches(s))) {
            return Err("清理清单已变化，请重新核对".into());
        }
        let candidates = self.candidates();
        let rows = desk.orca.agents(desk.state_dir()).await;
        let mut removed = 0;
        let mut kept = view.kept.iter().filter_map(|s| {
            s.kept.as_ref().map(|why| format!("「{}」{why}", short(&s.goal)))
        }).collect::<Vec<_>>();
        for spent in candidates {
            if !targets.iter().any(|target| target.matches(&spent)) {
                continue;
            }
            if !spent.worktree.is_dir() {
                self.forget(&spent);
                continue;
            }
            let ready = match &spent.kept {
                Some(why) => Err(why.clone()),
                None => check(&spent, &rows).await,
            };
            let result = match ready {
                Ok(()) if self.can_see_tree(&spent.scope, &spent.project, &spent.repo) => {
                    desk.orca.remove_worktree(&spent.repo, &spent.worktree).await
                }
                Ok(()) => return Err("登录身份已变更，停止处理".into()),
                Err(why) => Err(why),
            };
            match result {
                Ok(()) => {
                    self.forget(&spent);
                    removed += 1;
                }
                Err(why) => kept.push(format!("「{}」{why}", short(&spent.goal))),
            }
        }
        self.tidy_soon();
        let _ = self.tidy_scan(desk).await;
        Ok(Tidied { removed, kept })
    }

    /// 这棵清掉了，或者已经不在了：卡的记录里去掉工作树，另记的那份删掉。
    fn forget(&self, spent: &Spent) {
        if let Ok(_lane) = self.lane(&spent.key)
            && let Some(mut run) = self.get(&spent.key).filter(|run| run.worktree.as_deref() == Some(spent.worktree.as_path()))
        {
            run.worktree = None;
            let _ = self.store(&run);
        }
        let mut leftovers = self.leftovers.lock();
        let before = leftovers.len();
        leftovers.retain(|left| !same_path(&left.worktree, &spent.worktree));
        if leftovers.len() != before
            && let Some(dir) = self.file.parent()
        {
            let _ = save(dir, &leftovers);
        }
    }
}

fn short(goal: &str) -> String {
    let text: String = goal.chars().take(20).collect();
    if goal.chars().count() > 20 { text + "…" } else { text }
}
