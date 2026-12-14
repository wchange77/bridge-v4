//! 卡的执行器：出给自己的卡在 Orca 里起智能体，停手后自动验收，点一次交回。
//!
//! 先记账再动手：每一步先写本机记录，再叫舰艇或 Orca。舰桥重启后按记录认领、从断点接着走。
//! 发给智能体的话只发一次，说不清送没送到就停在「不知道」，交给人去 Orca 看。

use super::{Session, Vessel, fetch_base, launch::LaunchRecord};
use review::{REVIEW_NUDGE, review_prompt, rework_message};
use crate::{
    codex_app::{QuotaProbe, Usage},
    desk::Desk,
    git,
    orca::{self, AgentLaunch, AgentRow, Sent},
    pow::{self, CardCheck},
    process::{capture, capture_tail},
    vessel_client::{self as wire, Help, HelpProof, PodEvidence, ProofDiff},
};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

const RUNS_FILE: &str = "card-runs.json";
const RUN_LIMIT: usize = 64;
const FILE_LIMIT: u64 = 4 * 1024 * 1024;
const TAIL: usize = 4096;
const RETRY_SECS: i64 = 30;
const RETRY_LIMIT: u8 = 5;
const MISS_LIMIT: u8 = 6;
const MISSING: &str = "本机没有这张卡的记录";
const ORCA_DOWN: &str = "Orca 没在运行或连不上：打开 Orca 后点「再试一次」";

/// 舰桥盯着 Orca 看的卡：起动中、在做、等你，和验收过但还没交回的。
fn watched(phase: Phase) -> bool {
    matches!(phase, Phase::Starting | Phase::Working | Phase::Waiting | Phase::Ready | Phase::Failed)
}

/// 卡在本机走到哪一步。
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// 记了账，Orca 还没确认起来。
    Starting,
    Working,
    /// 智能体在 Orca 里等人：问题、额度、停了没改动。
    Waiting,
    Verifying,
    Ready,
    Failed,
    /// 交回做了一半，按 `step` 接着走。
    Returning,
    /// 舰艇收了，等有合并权限的人。
    Returned,
    Merged,
    /// 出错，要人看。
    Broken,
}

/// 交回做到哪一步。每一步都能安全重做。
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    Push,
    Handback,
    Test,
    Return,
    Merge,
}

/// 本机验收的结果。
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct Checked {
    pub commit: String,
    pub exit_code: Option<i32>,
    pub passed: bool,
    pub files: Vec<ProofDiff>,
    pub output_sha256: String,
    pub tail: String,
    /// 改到的验收命令所在文件。
    pub test_config: Vec<String>,
    pub at: i64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Delivery {
    Sent { request: String },
    Refused,
    /// 不知道送到没有：不自动重发。
    Unknown,
}

/// 最后一次发给智能体的话。
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct Said {
    pub text: String,
    pub at: i64,
    pub delivery: Delivery,
}

/// 智能体经舰桥的工具写来的一句话。
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct Note {
    pub text: String,
    pub at: i64,
    /// 进没进卡的讨论（第 4 步）。以前记的都只留在本机。
    #[serde(default)]
    pub team: Share,
}

/// 智能体报的进展、交的说明，进没进舰艇上卡的讨论。
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Share {
    /// 只留在本机：第 4 步以前记的，和审查卡上的。
    #[default]
    Local,
    /// 等着发。
    Pending,
    /// 上次发送的结果还没有核实，只允许读回执。
    Checking,
    /// 原卡没有匹配的回执，留待机主核对。
    Unconfirmed,
    Posted,
    /// 舰艇没收（内容不能外送之类），留在本机。
    Kept,
}

/// 卡是自己做的活，还是审别人交回的活（第 4 步）。
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    #[default]
    Work,
    Review,
}

/// 审查的结论。
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Pass,
    Fail,
}

impl Verdict {
    pub fn wire(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Fail => "fail",
        }
    }

    fn word(self) -> &'static str {
        match self {
            Self::Pass => "通过",
            Self::Fail => "要改",
        }
    }
}

/// 一次审查。审查卡上是自己的智能体起草的；做活的卡上是审查人退回来的意见。
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct Review {
    pub reviewer: String,
    /// 审的是哪次交回的提交。
    pub head_sha: String,
    /// 任务板锁定的基线：审查卡上用来看改动。
    #[serde(default)]
    pub base_sha: String,
    /// 做活的卡上是审查人的结论；审查卡上先是智能体的建议，交了以后是你定的。
    pub verdict: Option<Verdict>,
    /// 报告原文。
    pub text: String,
    pub at: i64,
    /// 审查卡上：交给舰艇了。
    #[serde(default)]
    pub sent: bool,
    /// 审查卡上：舰艇没收这份报告（可以只交结论）。
    #[serde(default)]
    pub refused: bool,
    #[serde(default)]
    source_read: Option<review::SourcePin>,
    #[serde(default)]
    evidence: Option<review::ReviewEvidence>,
}

/// 智能体经舰桥的工具交给你的一件事：问你一句，或想出一张卡。
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct Ask {
    /// 这张卡里的序号，从 1 起。
    pub id: u32,
    pub what: AskKind,
    pub at: i64,
    #[serde(default)]
    pub reply: Option<Reply>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AskKind {
    /// 问你一句，可以带几个选项。
    Question {
        text: String,
        #[serde(default)]
        options: Vec<String>,
    },
    /// 想出一张卡：请别人帮忙，或给你拆一张。
    Card {
        goal: String,
        #[serde(default)]
        to: Option<String>,
    },
}

/// 你的回答；出卡时是「出了」或「不出」。
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct Reply {
    pub text: String,
    pub at: i64,
    /// 已核对送达。未知和拒绝都保留在原条目，禁止自动重发。
    #[serde(default)]
    pub delivery: Option<Delivery>,
    #[serde(default)]
    pub sent: bool,
    /// 出了卡时舰艇给的工作号。
    #[serde(default)]
    pub work_id: Option<String>,
}

impl Ask {
    fn open(&self) -> bool {
        self.reply.is_none()
    }

    fn question(&self) -> Option<&str> {
        match &self.what {
            AskKind::Question { text, .. } => Some(text),
            AskKind::Card { .. } => None,
        }
    }
}

/// 智能体经「取知识」读过的一样东西：一篇文档，或一个 Skill。
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct Used {
    pub kind: UsedKind,
    /// 文档在知识库里的路径，或 `skills/<名字>@<版本>`。
    pub path: String,
    /// 文档的第一个标题，或 Skill 的名字。
    pub title: String,
    pub at: i64,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UsedKind {
    Doc,
    Skill,
}

/// 舰桥的工具答不了：认不出卡（一律当不认识），或这一步现在不让做。
#[derive(Debug, PartialEq, Eq)]
pub enum ToolError {
    Unknown,
    Refused(String),
}

/// 服务端接单和启动、Orca 创建现场、首次观察到进程分别记账。
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
struct Execution {
    device: String,
    round: u64,
    round_base: Option<String>,
    paused: bool,
    paths: Vec<String>,
    accepted: bool,
    dispatched: bool,
    confirmed_at: Option<i64>,
    permission: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Run {
    #[serde(default)]
    execution: Execution,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub run_id: String,
    pub card: Help,
    pub repo: PathBuf,
    pub base: String,
    pub agent: String,
    /// 启动钥匙：这张卡这一次派单的编号，舰桥发、舰艇认。
    #[serde(default)]
    pub launch_key: Option<String>,
    #[serde(default)]
    pub launched: bool,
    #[serde(default)]
    pub worktree: Option<PathBuf>,
    #[serde(default)]
    pub worktree_id: Option<String>,
    /// 对话型智能体的会话。
    #[serde(default)]
    pub session: Option<String>,
    /// 终端型智能体的终端句柄。
    #[serde(default)]
    pub terminal: Option<String>,
    pub phase: Phase,
    #[serde(default)]
    pub checked: Option<Checked>,
    #[serde(default)]
    pub step: Option<Step>,
    #[serde(default)]
    pub said: Option<Said>,
    /// 它经舰桥的工具报的进展，新的在后，最多留 5 句。
    #[serde(default)]
    pub progress: Vec<Note>,
    /// 还在发或等回执的原卡消息，独立于最近五句的显示窗口。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    outbox: Vec<notes::Outgoing>,
    /// 做活的说明回到原卡，审查意见由机主确认。
    #[serde(default)]
    pub summary: Option<Note>,
    /// 它问你的话、它想出的卡。
    #[serde(default)]
    pub asks: Vec<Ask>,
    /// 它经「取知识」读过的文档和 Skill，新的在后。
    #[serde(default)]
    pub used: Vec<Used>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub misses: u8,
    #[serde(default)]
    pub tries: u8,
    #[serde(default)]
    pub retry_at: i64,
    pub updated_at: i64,
    #[serde(default)]
    pub seen_at: i64,
    /// 主线前进后正在重验，新版本需重新确认。
    #[serde(default)]
    pub resume: bool,
    #[serde(default)]
    approval: Option<ReturnPin>,
    #[serde(default)]
    include_merge: bool,
    #[serde(default)]
    merge_approval: Option<wire::MergePin>,
    /// 核实过与本次确认完全一致的回执。
    #[serde(default)]
    pub receipt: bool,
    /// 停在额度上：几点恢复、几点自动接着做、已经自动接了几次。
    #[serde(default)]
    pub quota: Option<quota::Hold>,
    /// 做活，还是审别人交回的活。
    #[serde(default)]
    pub kind: Kind,
    /// 审查：审查卡上是起草的报告；做活的卡上是审查人退回的意见。
    #[serde(default)]
    pub review: Option<Review>,
    /// 交回了，在等谁审查。
    #[serde(default)]
    pub awaiting: Option<String>,
}

/// 交回时核对人看到的那次本机验收。不能用最近一次成功替换。
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReturnPin {
    pub base_sha: String,
    pub head_sha: String,
    pub command_sha256: String,
    pub output_sha256: String,
    pub checked_at: i64,
}

impl Run {
    fn worker(session: &Session, id: String, help: Help, repo: PathBuf, base: String, agent: &str) -> Self {
        let at = now();
        Self {
            execution: Execution::default(),
            scope: session.launch_binding.clone(),
            run_id: id,
            card: help,
            repo,
            base,
            agent: agent.to_owned(),
            launch_key: None,
            launched: false,
            worktree: None,
            worktree_id: None,
            session: None,
            terminal: None,
            phase: Phase::Starting,
            checked: None,
            step: None,
            said: None,
            progress: Vec::new(),
            outbox: Vec::new(),
            summary: None,
            asks: Vec::new(),
            used: Vec::new(),
            note: None,
            misses: 0,
            tries: 0,
            retry_at: 0,
            updated_at: at,
            seen_at: at,
            resume: false,
            approval: None,
            include_merge: false,
            merge_approval: None,
            receipt: false,
            quota: None,
            kind: Kind::Work,
            review: None,
            awaiting: None,
        }
    }

    fn writer(&self, session: &Session) -> Result<wire::VesselClient, String> {
        if self.execution.paused { return Err("本轮已停写，请在换机面板核对执行权".into()); }
        session.client.for_execution(self.execution.round, self.launch_key.as_deref())
    }

    fn pin(&self) -> Option<ReturnPin> {
        let check = self.checked.as_ref()?;
        let command = CardCheck::parse(&self.card.criteria)?;
        if self.kind != Kind::Work || !check.passed || check.exit_code != Some(0)
            || check.files.is_empty() || !git::sha(&self.base) || !git::sha(&check.commit)
            || self.base == check.commit || self.base.len() != check.commit.len()
            || check.output_sha256.len() != 64 || !git::sha(&check.output_sha256)
        { return None; }
        Some(ReturnPin {
            base_sha: self.base.clone(), head_sha: check.commit.clone(),
            command_sha256: command_hash(command), output_sha256: check.output_sha256.clone(),
            checked_at: check.at,
        })
    }
}

impl ReturnPin {
    fn bind<'a>(&self, locked: &'a Locked, card: &Help, step: Step) -> Result<&'a wire::BoardTask, StepError> {
        let task = locked.task.as_ref().ok_or("任务板没有这张卡")?;
        if task.worker != card.to_member || !matches!(locked.access.as_str(), "handback" | "merge" | "owner") {
            return Err("当前成员没有这张卡的交回权限".into());
        }
        if locked.base != self.base_sha || task.command_sha256 != self.command_sha256
            || locked.command_sha256.as_ref() != Some(&self.command_sha256)
        {
            return Err(StepError::Rework("锁定的基线或验收命令已变，请重新核对并验收".into()));
        }
        if matches!(step, Step::Test | Step::Return | Step::Merge)
            && (task.head_sha != self.head_sha || !task.commit)
        {
            return Err("舰艇尚未确认本次提交，不能提交验收结果".into());
        }
        if matches!(step, Step::Return | Step::Merge) && (!task.test || task.output_sha256 != self.output_sha256) {
            return Err("本次测试的回执尚未核实，请核对测试证据".into());
        }
        Ok(task)
    }
}

/// 四种关注态：无事、等你、没看过、出错。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Attention {
    Quiet,
    You,
    Unseen,
    Error,
}

/// 推荐动作的风险。「全部按推荐」只批安全的。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    Safe,
    Risky,
}

/// 推荐的下一步。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Advice {
    HandBack,
    Nudge,
    OpenOrca,
    Retry,
    /// 审查卡：交「通过」。
    Pass,
    /// 审查卡：交「要改」。
    Rework,
}

#[derive(Clone, Debug, Serialize)]
pub struct CardView {
    pub base_sha: String,
    pub device: String,
    pub round: u64,
    pub paused: bool,
    pub accepted: bool,
    pub launched: bool,
    pub observed_at: Option<i64>,
    pub missing: bool,
    pub permission: bool,
    pub scope: String,
    pub run_id: String,
    pub project: String,
    pub work_id: String,
    pub goal: String,
    /// 交给智能体的说明；和目标一样时不重复。
    pub prompt: Option<String>,
    /// 锁定的验收命令。
    pub criteria: Vec<String>,
    pub agent: String,
    pub phase: Phase,
    /// 交回做到哪一步。
    pub step: Option<Step>,
    pub pin: Option<ReturnPin>,
    pub receipt: bool,
    pub include_merge: bool,
    pub attention: Attention,
    pub advice: Option<Advice>,
    pub risk: Option<Risk>,
    pub reason: Option<String>,
    pub note: Option<String>,
    pub worktree: Option<PathBuf>,
    pub checked: Option<Checked>,
    pub said: Option<Said>,
    /// 它经舰桥的工具报的进展。
    pub progress: Vec<Note>,
    /// 它做完交的说明。
    pub summary: Option<Note>,
    /// 它问你的话、它想出的卡。
    pub asks: Vec<Ask>,
    /// 它取过的知识。
    pub used: Vec<Used>,
    /// 停在额度上：几点恢复、几点自动接着做。
    pub quota: Option<quota::Hold>,
    /// 做活，还是审别人交回的活。
    pub kind: Kind,
    /// 审查：审查卡上是起草的报告；做活的卡上是审查人退回的意见。
    pub review: Option<Review>,
    /// 交回了，在等谁审查。
    pub awaiting: Option<String>,
    pub updated_at: i64,
}

impl CardView {
    pub fn notification_keys(&self) -> Vec<String> {
        if self.paused { return Vec::new(); }
        let prefix = format!("{}:{}:{}:{}:{}", self.scope, self.project, self.work_id, self.run_id, self.round);
        let mut keys: Vec<_> = self.asks.iter().filter(|q| q.reply.is_none())
            .map(|q| format!("{prefix}:ask:{}", q.id)).collect();
        if self.permission { keys.push(format!("{prefix}:permission")); }
        if keys.is_empty() && matches!(self.attention, Attention::You | Attention::Error) {
            keys.push(format!("{prefix}:{:?}", self.phase));
        }
        keys
    }
}

/// 本机所有卡的执行记录。
pub struct CardBoard {
    vessel: Option<Arc<Vessel>>,
    file: PathBuf,
    codex_quota: QuotaProbe,
    runs: Mutex<BTreeMap<String, Run>>,
    lanes: Mutex<BTreeSet<String>>,
    /// 舰桥的工具在本机的地址；舰桥起来后才有。
    tools: Mutex<Option<String>>,
    /// 每张卡这一次的工具令牌，只存摘要。
    keys: Mutex<BTreeMap<String, [u8; 32]>>,
    /// 要弹给你的额度提醒；同一件事只提醒一次。
    notices: Mutex<Vec<String>>,
    told: Mutex<BTreeSet<String>>,
    /// 记录里没了、工作树还在 Orca 里的卡（第 5 步的清理建议）。
    leftovers: Mutex<Vec<tidy::Leftover>>,
    /// 用完的工作树最近一次核的结果。
    tidy: Mutex<tidy::Tidy>,
}

/// 一张卡同一时间只做一件事。
struct Lane<'a> {
    board: &'a CardBoard,
    work: String,
}

impl Drop for Lane<'_> {
    fn drop(&mut self) {
        self.board.lanes.lock().remove(&self.work);
    }
}

/// 任务板上这张卡锁定的东西，和你在这个项目的权限。
struct Locked {
    base: String,
    command_sha256: Option<String>,
    default_ref: String,
    access: String,
    /// 任务板上这张卡：档位、审查、能不能合（第 4 步）。
    task: Option<wire::BoardTask>,
}

impl CardBoard {
    #[cfg(test)]
    pub(crate) fn open(state_dir: &Path) -> Self {
        Self::load_state(state_dir, None)
    }

    fn load_state(state_dir: &Path, vessel: Option<Arc<Vessel>>) -> Self {
        let file = state_dir.join(RUNS_FILE);
        Self {
            vessel,
            runs: Mutex::new(load(&file)),
            file,
            codex_quota: QuotaProbe::open(state_dir),
            lanes: Mutex::default(),
            tools: Mutex::default(),
            keys: Mutex::default(),
            notices: Mutex::default(),
            told: Mutex::default(),
            leftovers: Mutex::new(tidy::load(state_dir)),
            tidy: Mutex::default(),
        }
    }

    /// 记一条要弹给你的提醒；同一个 `key` 只记一次。
    fn notice(&self, key: String, text: String) {
        if self.told.lock().insert(key) {
            self.notices.lock().push(text);
        }
    }

    /// 取走还没弹的提醒。
    pub fn take_notices(&self) -> Vec<String> {
        std::mem::take(&mut *self.notices.lock())
    }

    /// 这种智能体的额度用完了没有：有卡停在额度上、它说的恢复时间还没到，就到那时为止。
    /// 只按智能体分：Orca 不告诉舰桥它用的是哪个账号。
    pub fn exhausted(&self, agent: &str) -> Option<i64> {
        let now = now();
        self.runs
            .lock()
            .values()
            .filter(|run| self.allowed(run) && !run.execution.paused && run.misses == 0
                && run.agent == agent && run.phase == Phase::Waiting)
            .filter_map(|run| run.quota.as_ref().filter(|hold| !hold.slot_reset).and_then(|hold| hold.until))
            .filter(|until| *until > now)
            .max()
    }

    /// 额度用完时不派新卡：直接说几点恢复，不偷偷排队（参考项目第 9 节）。
    fn refuse_when_spent(&self, agent: &str) -> Result<(), String> {
        match self.exhausted(agent) {
            Some(until) => Err(format!(
                "{} 额度用完，{} 恢复；到时候再出卡，舰桥不替你排队",
                quota::agent_name(agent),
                quota::clock(until, now())
            )),
            None => Ok(()),
        }
    }

    fn lane(&self, work: &str) -> Result<Lane<'_>, String> {
        if !self.lanes.lock().insert(work.to_owned()) {
            return Err("这张卡正在处理上一件事，稍后再试".into());
        }
        Ok(Lane {
            board: self,
            work: work.to_owned(),
        })
    }

    fn get(&self, work: &str) -> Option<Run> {
        self.runs.lock().get(work).filter(|run| self.allowed(run)).cloned()
    }

    /// 先落盘再改内存：写不进去就当没发生。记录太多被裁掉的卡，工作树另记下来等清理。
    /// 卡进入终态/出错、更换工作树或被裁掉时，立即撤销对应工具令牌并清理小纸条。
    fn store(&self, run: &Run) -> Result<(), String> {
        if !self.allowed(run) {
            return Err("执行归属已失效，保留原卡记录".into());
        }
        let (replaced, dropped) = {
            let mut runs = self.runs.lock();
            let mut next = runs.clone();
            let old_review = if run.kind == Kind::Review && !run.scope.is_empty() {
                let old = next.values().find(|r| r.kind == Kind::Review && r.scope == run.scope
                    && r.card.project_id == run.card.project_id && r.card.work_id == run.card.work_id
                    && r.run_id != run.run_id).map(|r| r.run_id.clone());
                old.and_then(|key| next.remove(&key))
            } else { None };
            let replaced = next.insert(run.key().to_owned(), run.clone())
                .filter(|previous| previous.worktree != run.worktree)
                .or(old_review);
            let dropped = trim(&mut next);
            save(&self.file, &next)?;
            *runs = next;
            (replaced, dropped)
        };
        if let Some(old) = replaced {
            self.disarm(old.key(), Some(&old.repo), old.worktree.as_deref());
            if old.kind == Kind::Review { self.retire(&[old], true); }
        }
        for old in &dropped {
            self.disarm(old.key(), Some(&old.repo), old.worktree.as_deref());
        }
        if matches!(run.phase, Phase::Returned | Phase::Merged | Phase::Broken) {
            self.disarm(run.key(), Some(&run.repo), run.worktree.as_deref());
        }
        self.retire(&dropped, false);
        // 卡合并了、审查交了：用完的工作树多了一棵，提前核。
        if tidy::leftover(run, false).is_some() {
            self.tidy_soon();
        }
        Ok(())
    }

    pub fn worktree(&self, work: &str) -> Option<PathBuf> {
        self.get(work).and_then(|run| run.worktree)
    }

    pub async fn original_worktree(&self, id: &str) -> Result<PathBuf, String> {
        let run = self.get(id).ok_or(MISSING)?;
        let path = run.worktree.as_deref().ok_or("尚未核实原工作树")?;
        let tree = orca::checked_worktree(&run.repo, path, &run.base, true).await?;
        if self.get(id).as_ref().and_then(|r| r.worktree.as_deref()) != Some(path) {
            return Err("原现场已变化，请刷新".into());
        }
        Ok(tree)
    }

    pub fn views(&self) -> Vec<CardView> {
        let runs = self.runs.lock();
        let mut views: Vec<_> = runs.values().filter(|run| self.allowed(run) &&
            !runs.values().any(|newer| newer.scope == run.scope && newer.kind == run.kind
                && newer.card.project_id == run.card.project_id && newer.card.work_id == run.card.work_id
                && newer.execution.round > run.execution.round)).map(view).collect();
        views.sort_by_key(|view| std::cmp::Reverse(view.updated_at));
        views
    }

    /// 你看过了：「没看过」消掉。
    pub fn seen(&self, work: &str) -> Result<(), String> {
        let _lane = self.lane(work)?;
        let mut run = self.get(work).ok_or(MISSING)?;
        run.seen_at = now().max(run.updated_at);
        self.store(&run)
    }

    /// 一句话出卡，出给自己，马上在 Orca 里开工。
    pub async fn create(
        &self,
        vessel: &Vessel,
        desk: &Desk,
        project: &str,
        goal: &str,
        agent: &str,
        check: Option<CardCheck>,
        request: &str,
        scope: &str,
    ) -> Result<CardView, String> {
        let session = vessel.authorized_session(project)?;
        if session.launch_binding != scope {
            return Err("登录身份已变化，请重新核对出卡目标".into());
        }
        if !orca::CARD_AGENTS.contains(&agent) {
            return Err("Orca 里不能起这个智能体".into());
        }
        if !session.projects.get(project).is_some_and(|(_, path)| path.is_some()) {
            return Err("请先在「舰艇项目」拉取并关联本机仓库，再出卡给自己".into());
        }
        // 本机开工需要从项目舱读取锁定的任务，单有设备授权只能查看清单和收发卡。
        if !session.client.has_member_token() {
            return Err("本机开工需要成员授权。请在「连接舰艇 → 高级选项」补充成员令牌，尚未创建任务卡。".into());
        }
        desk.orca.card_ready(desk.state_dir(), agent).await?;
        self.refuse_when_spent(agent)?;
        let current = vessel.live_project(project, scope)?;
        if !Arc::ptr_eq(&session, &current) {
            return Err("登录身份已变化，请重新核对出卡目标".into());
        }
        let card = session
            .client
            .create_card(project, goal, None, check, request)
            .await?;
        if !vessel.still(&session) || card.help.to_member != session.member {
            return Err("连接或收件人已变化，请在原身份下核对卡号".into());
        }
        if card.status == super::CardState::Returned {
            return Err("原卡已交回，请查看结果".into());
        }
        let id = card.help.work_id.clone();
        self.begin(vessel, desk, &session, card.help, agent)
            .await
            .map_err(|reason| format!("卡 {id} 已创建，启动未完成。请在原卡继续。{reason}"))
    }

    /// 收件箱里出给你的卡，在 Orca 里开工；已经开过工的原样返回。
    pub async fn start(
        &self,
        vessel: &Vessel,
        desk: &Desk,
        project: &str,
        work: &str,
        agent: &str,
        scope: &str,
    ) -> Result<CardView, String> {
        let session = vessel.live_project(project, scope)?;
        let help = if let Some(run) = self.owned(project, work) {
            run.card
        } else {
            self.refuse_when_spent(agent)?;
            let offer = session.inbox.lock().help.get(&(project.to_owned(), work.to_owned())).cloned();
            match offer {
                Some(help) => help,
                None => {
                    let row = session.client.find_card(project, work).await?;
                    if row.card.status == super::CardState::Returned {
                        return Err("该卡已交回".into());
                    }
                    row.card.help
                }
            }
        };
        self.begin(vessel, desk, &session, help, agent).await
    }

    async fn begin(
        &self,
        vessel: &Vessel,
        desk: &Desk,
        session: &Arc<Session>,
        help: Help,
        agent: &str,
    ) -> Result<CardView, String> {
        if !orca::CARD_AGENTS.contains(&agent) {
            return Err("Orca 里不能起这个智能体".into());
        }
        if !session.kernel_card(&help) {
            return Err("这张卡不在舰艇任务板上，舰桥还不能替它开工".into());
        }
        let path = session
            .authorized_project(&help)
            .ok_or("请先在「舰艇已连接」设置中为该项目填写本机 Git 仓库目录")?
            .clone();
        let _starting = self.lane(&format!("start:{}:{}", help.project_id, help.work_id))?;
        if !vessel.still(session) || !session.client.has_member_token() {
            return Err("本机开工需要当前成员授权".into());
        }
        let id = match self.owned(&help.project_id, &help.work_id) {
            Some(run) => run.run_id,
            None => self.new_run_id(&help)?,
        };
        let _lane = self.lane(&id)?;
        if self.get(&id).is_none() {
            if help.task == Some(true) && session.client.lookup_execution(&help, None).await?.is_some() {
                return Err("已存在本卡执行记录，请打开「换机接手」核对原机和轮次".into());
            }
            desk.orca.card_ready(desk.state_dir(), agent).await?;
            let repo = git::project_root(&path).await?;
            let locked = locked_task(session, &help).await?;
            ensure_base(&repo, &locked).await?;
            self.store(&Run::worker(session, id.clone(), help.clone(), repo, locked.base, agent))?;
        }
        let run = self.get(&id).ok_or(MISSING)?;
        if run.execution.paused { return Err("本机已停写，请先核对交接状态".into()); }
        if run.kind != Kind::Work {
            return Err("这张卡在本机是审查，不能接着做".into());
        }
        if run.phase != Phase::Starting {
            return Ok(view(&run));
        }
        let run = self.launch(vessel, desk, session, run).await?;
        Ok(view(&run))
    }

    async fn launch(
        &self,
        vessel: &Vessel,
        desk: &Desk,
        session: &Arc<Session>,
        mut run: Run,
    ) -> Result<Run, String> {
        if !self.allowed(&run) || !vessel.still(session) { return Err(MISSING.into()); }
        desk.orca.card_ready(desk.state_dir(), &run.agent).await?;
        let who = session.client.whoami().await?;
        if who.member != session.member || session.client.help_binding(&who) != session.launch_binding
            || !vessel.still(session) || !self.allowed(&run)
        { return Err("当前设备或成员授权已变化".into()); }
        if run.kind == Kind::Work && run.card.task == Some(true) && !run.execution.dispatched {
            let found = session.client.find_card(&run.card.project_id, &run.card.work_id).await?;
            if found.card.help != run.card { return Err("卡片内容已变化，请刷新后再开工".into()); }
            if let Some(link) = found.parent {
                if link.agent != run.agent { return Err("此子任务只支持同级 Codex".into()); }
                run.execution.paths = link.paths;
            }
        }
        run.execution.device = who.device;
        run.execution.round = run.execution.round.max(1);
        if run.execution.round_base.is_none() { run.execution.round_base = Some(run.base.clone()); }
        // 1 启动授权：钥匙先记进本机，再报舰艇；同一把钥匙重报，舰艇原样认。
        if !run.launched {
            let mut claim = match LaunchRecord::open(
                &desk.help_launch_dir(),
                &run.card,
                &session.launch_binding,
            ) {
                Ok(claim) => Some(claim),
                Err(_) if run.launch_key.is_some() => None,
                Err(error) => return Err(error),
            };
            let key = match (&claim, &run.launch_key) {
                (Some(claim), _) => claim.key().to_owned(),
                (None, Some(key)) => key.clone(),
                (None, None) => return Err("本机启动记录不可读".into()),
            };
            if run.launch_key.as_deref() != Some(key.as_str()) {
                run.launch_key = Some(key.clone());
                self.store(&run)?;
            }
            if !run.execution.accepted {
                session.client.accept(&run.card).await?;
                run.execution.accepted = true;
                self.store(&run)?;
            }
            if !vessel.still(session) || !self.allowed(&run) { return Err(MISSING.into()); }
            if run.card.task == Some(true) {
                run.writer(session)?.launch_worker(&run.card, &key).await?;
            } else {
                session.client.launch(&run.card, &key).await?;
            }
            if let Some(claim) = claim.as_mut() {
                claim.consume()?;
            }
            run.launched = true;
            self.store(&run)?;
        }
        if !vessel.still(session) {
            return Err("舰艇连接已变更，智能体未启动".into());
        }
        // 2 Orca：先按名字认领，找不到才新建。提示只在新建时发一次。
        // 审查卡的工作树从交回的提交长出来，名字带上提交，改了再交回就是新的一棵。
        let name = match run.kind {
            Kind::Work => format!("bridge-{}", run.card.work_id),
            Kind::Review => format!("bridge-review-{}-{}", run.card.work_id, &run.base[..8]),
        };
        let name = if run.execution.round > 1 { format!("{name}-r{}", run.execution.round) } else { name };
        let start_at = run.execution.round_base.clone().unwrap_or_else(|| run.base.clone());
        let (path, worktree_id, terminal) = match desk.orca.find_worktree(&run.repo, &name, &start_at).await? {
            Some(path) if run.execution.dispatched => (path, None, None),
            Some(_) => return Err("同名工作树不属于本次启动，未接管".into()),
            None if run.execution.dispatched => {
                return Err("Orca 启动结果未确认，未找到原工作树，未再次启动".into());
            }
            None => {
                if !vessel.still(session) || !self.allowed(&run) { return Err(MISSING.into()); }
                let text = match run.kind {
                    Kind::Work => {
                        let mut text = prompt(&run.card);
                        if !run.execution.paths.is_empty() {
                            text.push_str(&format!("\n本卡是同级子任务，只能改这些相对路径下的文件。\n- {}\n", run.execution.paths.join("\n- ")));
                        }
                        text
                    }
                    Kind::Review => review_prompt(&run),
                };
                let repo = run.repo.clone();
                let agent = run.agent.clone();
                let launched = desk.orca.launch(&AgentLaunch {
                    repo: &repo, name: &name, base: &start_at, agent: &agent, prompt: &text,
                }, || {
                    // 预检拒绝可重试。真正发出创建请求前先持久化，中途重启只查回原工作树。
                    if !vessel.still(session) || !self.allowed(&run) { return Err(MISSING.into()); }
                    run.execution.dispatched = true;
                    self.store(&run)
                }).await?;
                (launched.path, launched.worktree_id, launched.terminal)
            }
        };
        self.unretire(&path);
        run.worktree = Some(path);
        run.worktree_id = worktree_id;
        run.terminal = terminal.or(run.terminal.take());
        run.phase = Phase::Working;
        run.note = None;
        run.misses = 0;
        run.tries = 0;
        run.updated_at = now();
        self.store(&run)?;
        self.arm(&run);
        Ok(run)
    }

    /// 看 Orca 里每张在做的卡：起动中的接着起，停手的转去验收，你在 Orca 里又让它改的重新盯。返回界面要不要刷新。
    pub async fn watch(&self, vessel: &Vessel, desk: &Desk) -> bool {
        let live: Vec<String> = self
            .runs
            .lock()
            .values()
            .filter(|run| watched(run.phase) && !run.execution.paused && self.allowed(run))
            .map(|run| run.key().to_owned())
            .collect();
        if live.is_empty() {
            return false;
        }
        let Ok(session) = vessel.session() else {
            return false;
        };
        let mut rows = desk.orca.agents(desk.state_dir()).await;
        let mut changed = false;
        for work in live {
            let Ok(_lane) = self.lane(&work) else { continue };
            let Some(run) = self.get(&work) else { continue };
            // 等 Orca 回话的这几秒里，这张卡可能已经交回、合并了：只看还在干活的（真机 P1-6）。
            if run.execution.paused || !watched(run.phase) {
                continue;
            }
            if !vessel.still(&session) { break; }
            let before = (run.phase, run.note.clone(), run.session.clone(), run.execution.permission, run.misses > 0);
            let after = match run.phase {
                // 额度用完时不起新的智能体，等它恢复。
                Phase::Starting if run.retry_at <= now() && self.exhausted(&run.agent).is_none() => {
                    self.retry_launch(vessel, desk, &session, run).await
                }
                Phase::Starting => continue,
                _ => match &mut rows {
                    Ok(rows) => {
                        desk.orca.verify_terminal(desk.state_dir(), rows, run.worktree_id.as_deref(), run.worktree.as_deref(), run.terminal.as_deref()).await;
                        if !vessel.still(&session) || !self.allowed(&run) { continue; }
                        self.observe(run, rows).await
                    }
                    // Orca 关了或连不上，也算没看到，连着 6 次就转「出错」（真机 P2-9）。
                    Err(_) => self.unseen(run, ORCA_DOWN),
                },
            };
            if after.misses == 0 && after.worktree.is_some() && watched(after.phase)
                && !self.keys.lock().contains_key(after.key()) { self.arm(&after); }
            // 你答过、还没送的话：它停着就送过去。
            let after = if after.misses == 0 && !after.execution.permission && undelivered(&after) && idle(after.phase) {
                self.deliver(desk, after).await
            } else {
                after
            };
            // 额度恢复的时间到了：替你让它接着做。
            let after = if after.misses == 0 && !after.execution.permission && !open_question(&after) && resume_due(&after) { self.resume(desk, after).await } else { after };
            changed |= before != (after.phase, after.note.clone(), after.session.clone(), after.execution.permission, after.misses > 0);
        }
        changed
    }

    async fn retry_launch(
        &self,
        vessel: &Vessel,
        desk: &Desk,
        session: &Arc<Session>,
        run: Run,
    ) -> Run {
        let work = run.key().to_owned();
        let fallback = run.clone();
        match self.launch(vessel, desk, session, run).await {
            Ok(run) => run,
            Err(error) => {
                let mut run = self.get(&work).unwrap_or(fallback);
                run.tries = run.tries.saturating_add(1);
                run.retry_at = now() + RETRY_SECS;
                run.note = Some(error);
                if run.tries >= RETRY_LIMIT {
                    run.phase = Phase::Broken;
                }
                run.updated_at = now();
                let _ = self.store(&run);
                run
            }
        }
    }

    /// 停在额度上。已经在等额度的照旧；刚撞上的记下几点恢复、几点自动接着做，提醒一次。
    fn hold(&self, run: &mut Run, limit: quota::Limit, now: i64, usage: Option<Usage>) -> (Phase, Option<String>) {
        if run.phase == Phase::Waiting && run.quota.as_ref().is_some_and(|hold| {
            let added_slot_reset = limit.slot_reset && hold.until.is_none();
            let lost_slot_reset = hold.slot_reset && usage.is_some_and(|sample| !sample.exhausted);
            !added_slot_reset && !lost_slot_reset
        }) {
            return (run.phase, run.note.clone());
        }
        let hold = quota::hold(run.quota.as_ref(), limit, now);
        let name = quota::agent_name(&run.agent);
        match hold.until {
            Some(until) => self.notice(
                format!("{}:out:{}", run.agent, until / 60),
                format!(
                    "{name} 额度用完，{} 恢复{}",
                    quota::clock(until, now),
                    if hold.resume_at.is_some() { "，到时候舰桥让卡接着做" } else { "" }
                ),
            ),
            None => self.notice(
                format!("{}:out:{}", run.agent, now / 3600),
                format!("{name} 额度用完，它没说几点恢复"),
            ),
        }
        let note = quota::note(&hold, now);
        run.quota = Some(hold);
        (Phase::Waiting, Some(note))
    }

    /// 额度恢复的时间到了：替你跟它说一句接着做。说不上就停下，交给你。
    async fn resume(&self, desk: &Desk, mut run: Run) -> Run {
        let Some(mut hold) = run.quota.clone() else { return run };
        hold.tries = hold.tries.saturating_add(1);
        hold.resumed_at = now();
        hold.resume_at = None;
        run.quota = Some(hold.clone());
        let fallback = run.clone();
        match self.say(desk, run, RESUME.into()).await {
            Ok(run) if run.phase == Phase::Working => {
                self.notice(
                    format!("{}:back:{}", run.agent, hold.until.unwrap_or(hold.resumed_at) / 60),
                    format!("{} 额度恢复了，舰桥让停在额度上的卡接着做", quota::agent_name(&run.agent)),
                );
                run
            }
            // 没送到：额度已经恢复，照普通的「等你」处理，卡上写着去 Orca 看。
            Ok(run) => self.unhold(run),
            Err(error) => {
                let mut run = fallback;
                run.note = Some(format!("额度恢复了，但没能让它接着做（{error}）：去 Orca 里跟它说"));
                run.updated_at = now();
                self.unhold(run)
            }
        }
    }

    fn unhold(&self, mut run: Run) -> Run {
        run.quota = None;
        let _ = self.store(&run);
        run
    }

    /// 这一轮没看到它的智能体：在做、等你的卡记一次，连着 6 次转「出错」。
    fn unseen(&self, mut run: Run, why: &str) -> Run {
        run.execution.permission = false;
        if matches!(run.phase, Phase::Working | Phase::Waiting) {
            run.misses = run.misses.saturating_add(1);
            run.note = Some(why.into());
            if run.misses >= MISS_LIMIT {
                run.phase = Phase::Broken;
                run.note = Some(why.into());
                run.updated_at = now();
            }
            let _ = self.store(&run);
        }
        run
    }

    async fn observe(&self, mut run: Run, rows: &[AgentRow]) -> Run {
        let Some(path) = run.worktree.clone() else {
            return run;
        };
        let row = match orca::original_agent(rows, run.worktree_id.as_deref(), &path,
            run.session.as_deref(), run.terminal.as_deref()) {
            Ok(row) => row,
            Err(why) => {
                self.keys.lock().remove(run.key());
                return self.unseen(run, why);
            }
        };
        run.worktree_id = Some(row.worktree_id.clone());
        run.execution.confirmed_at = Some(now());
        run.execution.permission = matches!(row.state.as_str(), "blocked" | "permission");
        run.misses = 0;
        let usage = if run.agent == "codex" {
            self.codex_quota.sample(&row.worktree_id, row.orca_session_id.as_deref())
        } else {
            None
        };
        // 它说额度快用完了：提醒一次（同一个 5 小时里只提醒一次）。
        if row.preview.as_deref().is_some_and(quota::near) || usage.is_some_and(|sample| sample.near) {
            self.notice(
                format!("{}:near:{}", run.agent, now() / (5 * 3600)),
                format!("{} 额度快用完了：它说用了 90% 以上", quota::agent_name(&run.agent)),
            );
        }
        if let Some(id) = &row.orca_session_id {
            run.session = Some(id.clone());
        }
        match &row.address {
            Some(address) if address.starts_with("orca_session_id:") => run.session = Some(address.clone()),
            Some(address) => run.terminal = Some(address.clone()),
            None => {}
        }
        let reported = (row.updated_at / 1000.0) as i64;
        let since = run
            .said
            .as_ref()
            .map(|said| said.at)
            .max(run.checked.as_ref().map(|checked| checked.at))
            .unwrap_or(0);
        let fresh = reported > since;
        let state = row.state.as_str();
        let (phase, note) = if matches!(run.phase, Phase::Ready | Phase::Failed) {
            // 验收之后你在 Orca 里又让它改：结果作废，重新盯。只认工作树真的变了：
            // 它交完证据又在终端里打一句总结，不算又在改（真机报告第 5 部分第 3 条）。
            let changed = fresh
                && match run.checked.as_ref() {
                    Some(checked) => moved(&path, &checked.commit).await,
                    None => false,
                };
            match state {
                "working" if changed => (Phase::Working, None),
                "done" if changed => (Phase::Verifying, None),
                _ => (run.phase, run.note.clone()),
            }
        } else {
            let now = now();
            let limit = if matches!(state, "blocked" | "waiting" | "done") {
                row.preview.as_deref().and_then(|text| quota::limit(text, now))
                    .map(|limit| quota::with_slot_reset(limit, usage.and_then(|value| value.recovery), now))
            } else {
                None
            };
            if limit.is_some() { run.execution.permission = false; }
            match (state, limit) {
                // 未收下的消息不是开工信号。旧停手画面既不能清掉提醒，也不能触发验收。
                ("done", _) | (_, Some(_)) if run.said.as_ref().is_some_and(|s|
                    reported <= s.at && !matches!(s.delivery, Delivery::Sent { .. })) => (Phase::Waiting, run.note.clone()),
                // 刚发过话，列表里还是上一轮的画面（停手，或还是那句额度用完）：当它在做。
                ("done", _) | (_, Some(_)) if !fresh => (Phase::Working, None),
                // 停在额度上：照它说的几点恢复，到时候自动接着做（参考项目第 9 节）。
                (_, Some(limit)) => self.hold(&mut run, limit, now, usage),
                ("blocked" | "permission", None) => (Phase::Waiting, Some("运行许可只能在原 Orca 会话处理".into())),
                ("waiting", None) => (Phase::Waiting, Some("它在 Orca 里等你".into())),
                // 它问了你还没答（或答了还没送到）：停下是在等你，不去验收。
                ("done", None) if awaiting(&run) => (Phase::Waiting, Some(awaiting_note(&run))),
                // 审查卡：交了报告就等你定；没交就停了，去 Orca 看一眼。不跑验收。
                ("done", None) if run.kind == Kind::Review => {
                    if run.review.as_ref().is_some_and(|review| !review.text.is_empty()) {
                        (Phase::Ready, None)
                    } else {
                        (Phase::Waiting, Some("它停了，还没交审查报告".into()))
                    }
                }
                ("done", None) => match changed_from(&path, &run.base).await {
                    Ok(true) => {
                        run.quota = None;
                        (Phase::Verifying, None)
                    }
                    Ok(false) => (Phase::Waiting, Some("它停了，没有改动".into())),
                    Err(error) => (Phase::Waiting, Some(error)),
                },
                _ => (Phase::Working, None),
            }
        };
        if (phase, &note) != (run.phase, &run.note) {
            run.phase = phase;
            run.note = note;
            run.updated_at = now();
        }
        let _ = self.store(&run);
        run
    }

    /// 停手的卡跑验收；交回做了一半的接着走。返回界面要不要刷新。
    pub async fn work(&self, vessel: &Vessel) -> bool {
        let due: Vec<String> = self
            .runs
            .lock()
            .values()
            .filter(|run| {
                !run.execution.paused && (run.phase == Phase::Verifying
                    || (run.phase == Phase::Returning && run.retry_at <= now()))
            })
            .map(|run| run.key().to_owned())
            .collect();
        let mut changed = false;
        for work in due {
            let Ok(_lane) = self.lane(&work) else { continue };
            let Some(run) = self.get(&work) else { continue };
            match run.phase {
                Phase::Verifying => {
                    if !self.keys.lock().contains_key(run.key()) { self.arm(&run); }
                    self.check(run).await;
                    changed = true;
                }
                Phase::Returning => {
                    if let Ok(session) = vessel.session() {
                        let _ = self.advance(vessel, &session, run).await;
                        changed = true;
                    }
                }
                _ => {}
            }
        }
        changed
    }

    /// 把新主线合进这张卡的工作树。合得进：请舰艇换基线，本机重验，过了接着交回。
    /// 合并前先核对工作树是否仍是上次通过验收的提交且干净；若有新增改动，转重新验收并交给人重审。
    /// 有冲突：退回合并前，转「验收没过」，推荐「让它接着改」，话里写明哪些文件冲突。
    async fn catch_up(
        &self,
        session: &Session,
        run: &mut Run,
        path: &Path,
        default_ref: &str,
        main: &str,
    ) -> Result<(), String> {
        let unchanged = match run.checked.as_ref().filter(|checked| checked.passed) {
            Some(checked) => pow::require_head(path, &checked.commit).await.is_ok(),
            None => false,
        };
        if !unchanged {
            run.phase = Phase::Verifying;
            run.resume = false;
            run.step = None;
            run.tries = 0;
            run.retry_at = 0;
            run.note = Some("验收后又有改动，重新验收".into());
            run.updated_at = now();
            self.store(run)?;
            return Ok(());
        }
        match merge_main(path, main).await? {
            Some(conflicts) => {
                run.phase = Phase::Failed;
                run.checked = None;
                run.resume = false;
                run.note = Some(format!(
                    "主线前进了，和这张卡的改动冲突（{}）：把舰艇上的主线合进来、解决冲突",
                    conflicts.join("、")
                ));
            }
            None => {
                let rebased = run.writer(session)?.pod_rebase(&run.card.project_id, &run.card.work_id).await?;
                let base = rebased["base_sha"]
                    .as_str()
                    .filter(|sha| git::sha(sha))
                    .ok_or("舰艇没有给出新的基线")?;
                run.base = base.to_owned();
                run.receipt = false;
                if base != main {
                    ensure_commit(path, default_ref, base).await?;
                    if let Some(conflicts) = merge_main(path, base).await? {
                        run.phase = Phase::Failed;
                        run.checked = None;
                        run.resume = false;
                        run.note = Some(format!(
                            "主线前进了，和这张卡的改动冲突（{}）：把舰艇上的主线合进来、解决冲突",
                            conflicts.join("、")
                        ));
                        run.step = None;
                        run.tries = 0;
                        run.retry_at = 0;
                        run.updated_at = now();
                        self.store(run)?;
                        return Ok(());
                    }
                }
                run.phase = Phase::Verifying;
                run.resume = true;
                run.note = Some("主线前进了：新主线已经合进来，重新验收后请确认新版".into());
            }
        }
        run.step = None;
        run.tries = 0;
        run.retry_at = 0;
        run.updated_at = now();
        self.store(run)?;
        Ok(())
    }

    async fn check(&self, mut run: Run) -> Run {
        let resume = std::mem::take(&mut run.resume);
        run.approval = None;
        run.include_merge = false;
        run.merge_approval = None;
        run.receipt = false;
        run.step = None;
        match verify_run(&run).await {
            Ok(checked) => {
                run.phase = if checked.passed { Phase::Ready } else { Phase::Failed };
                run.note = resume.then(|| if checked.passed {
                    "基线已更新，新版验收通过，请重新确认交回".into()
                } else { "新主线合进来以后验收没过".into() });
                run.checked = Some(checked);
            }
            Err((phase, error)) => {
                run.phase = phase;
                run.note = Some(error);
                run.checked = None;
            }
        }
        run.updated_at = now();
        let _ = self.store(&run);
        run
    }

    /// 你要它重新验收。
    pub fn verify(&self, work: &str) -> Result<CardView, String> {
        let _lane = self.lane(work)?;
        let mut run = self.get(work).ok_or(MISSING)?;
        if run.kind == Kind::Review {
            return Err("审查卡不跑验收".into());
        }
        if run.phase == Phase::Returned && run.worktree.is_some() && view(&run).receipt {
            run.include_merge = false;
            run.phase = Phase::Returning;
            run.step = Some(Step::Return);
        } else if run.worktree.is_some() && matches!(run.phase, Phase::Waiting | Phase::Ready | Phase::Failed) {
            run.phase = Phase::Verifying;
        } else {
            return Err("这张卡现在不能验收".into());
        }
        run.note = None;
        run.updated_at = now();
        self.store(&run)?;
        Ok(view(&run))
    }

    /// 交回：点一次就走，后面每一步都记进度，断了从断点接着走。
    pub async fn hand_back(
        &self, vessel: &Vessel, work: &str, pin: &ReturnPin, include_merge: bool,
    ) -> Result<CardView, String> {
        let session = vessel.session()?;
        let _lane = self.lane(work)?;
        let mut run = self.get(work).ok_or(MISSING)?;
        if run.kind == Kind::Review {
            return Err("审查卡交的是审查：点「通过」或「要改」".into());
        }
        if run.pin().as_ref() != Some(pin) {
            return Err("提交、基线或验收已变化，请核对新版后再交回".into());
        }
        match run.phase {
            Phase::Returning if run.approval.as_ref() == Some(pin) && run.include_merge == include_merge => {}
            Phase::Ready => {
                let checked = run
                    .checked
                    .clone()
                    .filter(|checked| checked.passed)
                    .ok_or("还没有通过的验收")?;
                let path = run.worktree.clone().ok_or(MISSING)?;
                if pow::require_head(&path, &checked.commit).await.is_err() {
                    run.phase = Phase::Verifying;
                    run.note = Some("验收后又有改动，重新验收".into());
                    run.updated_at = now();
                    self.store(&run)?;
                    return Err("验收后又有改动，已重新验收".into());
                }
                if run.card.task == Some(true) {
                    let row = session.client.find_card(&run.card.project_id, &run.card.work_id).await?;
                    if row.card.help != run.card || !vessel.still(&session) { return Err("原卡已变化".into()); }
                    if row.children.iter().any(|c| blocks_return(c.required, &c.phase)) {
                        return Err("仍有子任务在执行，或必需子任务未交回，请查看子任务进度".into());
                    }
                }
                run.approval = Some(pin.clone());
                run.include_merge = include_merge;
                run.receipt = false;
                run.phase = Phase::Returning;
                run.step = Some(Step::Push);
                run.tries = 0;
                run.retry_at = 0;
                run.note = None;
                // 上次的审查意见改完了，这次交回等新的审查。
                run.review = None;
                run.awaiting = None;
                run.updated_at = now();
                self.store(&run)?;
            }
            _ => return Err("这张卡现在不能交回".into()),
        }
        let run = self.advance(vessel, &session, run).await?;
        Ok(view(&run))
    }

    async fn advance(
        &self,
        vessel: &Vessel,
        session: &Arc<Session>,
        mut run: Run,
    ) -> Result<Run, String> {
        match self.steps(vessel, session, &mut run).await {
            Ok(()) => Ok(run),
            Err(StepError::Rework(error)) => {
                run.phase = Phase::Failed;
                run.checked = None;
                run.step = None;
                run.resume = false;
                run.tries = 0;
                run.retry_at = 0;
                run.note = Some(error.clone());
                run.updated_at = now();
                self.store(&run)?;
                Err(error)
            }
            Err(StepError::Retryable(error)) => {
                run.tries = run.tries.saturating_add(1);
                run.note = Some(error.clone());
                run.retry_at = now() + RETRY_SECS;
                if run.tries >= RETRY_LIMIT {
                    run.phase = Phase::Broken;
                }
                run.updated_at = now();
                self.store(&run)?;
                Err(error)
            }
        }
    }

    async fn steps(
        &self,
        vessel: &Vessel,
        session: &Arc<Session>,
        run: &mut Run,
    ) -> Result<(), StepError> {
        let checked = run
            .checked
            .clone()
            .filter(|checked| checked.passed)
            .ok_or_else(|| StepError::Retryable("还没有通过的验收".into()))?;
        let path = run
            .worktree
            .clone()
            .ok_or_else(|| StepError::Retryable(MISSING.into()))?;
        let card = run.card.clone();
        if !session.kernel_card(&card) {
            return Err(StepError::Retryable("这张卡不在舰艇任务板上".into()));
        }
        let client = run.writer(session)?;
        let commit = checked.commit.clone();
        let pin = run.pin().filter(|pin| run.approval.as_ref() == Some(pin))
            .ok_or_else(|| StepError::Rework("这版还没有确认，请重新验收并确认交回".into()))?;
        while let Some(step) = run.step {
            if !vessel.still(session) || !self.allowed(run) {
                return Err(StepError::Retryable("舰艇连接或授权已变更，稍后接着交回".into()));
            }
            let locked = locked_task(session, &card).await?;
            let task = pin.bind(&locked, &card, step)?;
            if !vessel.still(session) || !self.allowed(run) {
                return Err("项目授权或登录已变化，请刷新后核对".into());
            }
            let can_merge = run.include_merge && task.reviewers.is_empty()
                && matches!(locked.access.as_str(), "merge" | "owner");
            let approved = run.merge_approval.as_ref().filter(|pin| pin.matches(task));
            // 主线在交回前、两步之间或重连前都可能前进。旧确认不能用于新基线。
            if !task.ready && !task.merged
                && ((step == Step::Return && (run.receipt || task.reviewers.is_empty()))
                    || (step == Step::Merge && can_merge && run.receipt && approved.is_some()))
                && let Some(main) = main_moved(&path, &locked).await
                && main != commit
            {
                return self.catch_up(session, run, &path, &locked.default_ref, &main)
                    .await.map_err(StepError::Retryable);
            }
            let next = match step {
                Step::Push => {
                    pow::require_head(&path, &pin.head_sha).await.map_err(StepError::Rework)?;
                    push(&path, &run.base, &commit, &card.branch)
                        .await
                        .map_err(|err| match err {
                            PushError::Blocked(msg) => StepError::Rework(msg),
                            PushError::Transient(msg) => StepError::Retryable(msg),
                        })?;
                    Some(Step::Handback)
                }
                Step::Handback if task.head_sha == commit && task.commit => Some(Step::Test),
                Step::Handback => {
                    client.pod_evidence(
                            &card.project_id,
                            &PodEvidence::Handback {
                                work_id: card.work_id.clone(),
                                head_sha: commit.clone(),
                            },
                        )
                        .await?;
                    Some(Step::Test)
                }
                Step::Test if task.test && task.output_sha256 == pin.output_sha256 => Some(Step::Return),
                Step::Test => {
                    let digest = pin.command_sha256.clone();
                    client.pod_evidence(
                            &card.project_id,
                            &PodEvidence::Test {
                                work_id: card.work_id.clone(),
                                head_sha: commit.clone(),
                                command_sha256: digest,
                                output_sha256: checked.output_sha256.clone(),
                                exit_code: 0,
                            },
                        )
                        .await?;
                    Some(Step::Return)
                }
                Step::Return => {
                    // 只有本次基线、提交和测试全部相符才认回执。
                    if !run.receipt {
                        if review::waits(task) {
                            // 审查会增加新证据，合并需另行核对。
                            run.include_merge = false;
                            let reviewers = task.reviewers.join("、");
                            run.phase = Phase::Returned;
                            run.note = Some(format!("等 {reviewers} 审查"));
                            run.awaiting = Some(reviewers);
                            run.updated_at = now();
                            self.store(run)?;
                            return Ok(());
                        }
                        client.submit_locked(
                                &card,
                                &HelpProof {
                                    base_sha: run.base.clone(),
                                    head_sha: commit.clone(),
                                    test_exit_code: 0,
                                    diff_stat: checked.files.clone(),
                                    review: "pass".into(),
                                    summary: "本机锁定测试通过".into(),
                                },
                                &pin.command_sha256, &pin.output_sha256,
                            )
                            .await?;
                        run.receipt = true;
                    }
                    if can_merge {
                        run.merge_approval = Some(wire::MergePin::for_task(task)?);
                        Some(Step::Merge)
                    } else {
                        run.phase = Phase::Returned;
                        None
                    }
                }
                Step::Merge => {
                    if !run.receipt || !run.include_merge {
                        return Err("缺少当前版本的回执或合并确认".into());
                    }
                    if approved.is_some() && task.merged {
                        // 同版已合并是历史事实，不依赖现在还能否合并。
                        run.phase = Phase::Merged;
                    } else if let Some(merge) = approved.filter(|_| can_merge && !task.merge_blocked) {
                        if !task.ready { return Err("当前版本暂时不能合并，请重试并核对主线".into()); }
                        // 回执不明时留在本步，重读标记后再决定是否追上主线。
                        session.client.merge_pinned(&card.project_id, merge).await?;
                        run.phase = Phase::Merged;
                    } else {
                        run.phase = Phase::Returned;
                    }
                    None
                }
            };
            run.step = next;
            // 只计同一步连续失败。上一份回执核实后，下一步有独立的重试次数。
            run.tries = 0;
            run.retry_at = 0;
            run.note = None;
            run.updated_at = now();
            self.store(run)?;
        }
        Ok(())
    }

    /// 给智能体发话（默认是「让它接着改」）。先记「要发」再发；说不清送没送到就停在「不知道」。
    pub async fn nudge(&self, desk: &Desk, work: &str, text: Option<String>) -> Result<CardView, String> {
        let _lane = self.lane(work)?;
        let run = self.get(work).ok_or(MISSING)?;
        if !matches!(
            run.phase,
            Phase::Working | Phase::Waiting | Phase::Ready | Phase::Failed
        ) {
            return Err("这张卡现在不能发话".into());
        }
        let mut run = run;
        // 停在额度上的卡，你点「让它接着改」：替你说额度恢复了；重新数自动接着做的次数。
        let held = run.phase == Phase::Waiting && run.quota.is_some();
        if let Some(hold) = run.quota.as_mut().filter(|_| held) {
            hold.tries = 0;
            hold.resumed_at = now();
            hold.resume_at = None;
        }
        let text = text
            .map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| if held { RESUME.into() } else { nudge_message(&run) });
        let mut run = self.say(desk, run, text).await?;
        if held && run.phase != Phase::Working {
            run = self.unhold(run);
        }
        Ok(view(&run))
    }

    /// 发一句话给它：先记「要发」再发，说不清送没送到就停在「不知道」。调用方占着这张卡的车道。
    async fn say(&self, desk: &Desk, mut run: Run, text: String) -> Result<Run, String> {
        if run.session.is_none() && run.terminal.is_none() {
            return Err("还没在 Orca 里找到它，去 Orca 里跟它说".into());
        }
        if run.execution.permission { return Err("运行许可须在原会话处理，未发送任何文字".into()); }
        if !run.scope.is_empty() {
            let mut rows = desk.orca.agents(desk.state_dir()).await?;
            let path = run.worktree.as_deref().ok_or("原工作树已失联")?;
            desk.orca.verify_terminal(desk.state_dir(), &mut rows, run.worktree_id.as_deref(), run.worktree.as_deref(), run.terminal.as_deref()).await;
            let row = orca::original_agent(&rows, run.worktree_id.as_deref(), path,
                run.session.as_deref(), run.terminal.as_deref())?;
            if matches!(row.state.as_str(), "blocked" | "permission") || !self.allowed(&run) {
                return Err("会话在等运行许可或授权已变化，未发送答复".into());
            }
        }
        // 能按会话发，Orca 会排在这一轮之后送；只能敲终端时，要等它停手。
        let chat = run.session.is_some() && desk.orca.can_chat(desk.state_dir()).await;
        if !chat && run.phase == Phase::Working {
            return Err("它在忙，等它停手再说".into());
        }
        run.said = Some(Said {
            text: text.clone(),
            at: now(),
            delivery: Delivery::Unknown,
        });
        self.store(&run)?;
        let sent = desk
            .orca
            .send(
                desk.state_dir(),
                run.session.as_deref().filter(|_| chat),
                run.terminal.as_deref(),
                &text,
            )
            .await;
        let delivery = match sent {
            Sent::Accepted(request) => Delivery::Sent { request },
            Sent::Refused => Delivery::Refused,
            Sent::Unknown => Delivery::Unknown,
        };
        match delivery {
            Delivery::Sent { .. } => {
                run.phase = Phase::Working;
                run.note = None;
            }
            Delivery::Refused => run.note = Some("Orca 没收这句话，去 Orca 里跟它说".into()),
            Delivery::Unknown => run.note = Some("不确定话送到没有，去 Orca 看一眼".into()),
        }
        if let Some(said) = run.said.as_mut() {
            said.delivery = delivery;
        }
        run.updated_at = now();
        self.store(&run)?;
        Ok(run)
    }

    /// 出错的卡再试一次：从它停下的地方接着走。
    pub fn retry(&self, work: &str) -> Result<CardView, String> {
        let _lane = self.lane(work)?;
        let mut run = self.get(work).ok_or(MISSING)?;
        if run.phase != Phase::Broken {
            return Err("这张卡没有出错".into());
        }
        run.phase = if run.step.is_some() {
            Phase::Returning
        } else if run.worktree.is_none() {
            Phase::Starting
        } else {
            Phase::Working
        };
        run.tries = 0;
        run.retry_at = 0;
        run.misses = 0;
        run.note = None;
        run.updated_at = now();
        self.store(&run)?;
        if run.phase == Phase::Working {
            self.arm(&run);
        }
        Ok(view(&run))
    }
}

fn blocks_return(required: bool, phase: &str) -> bool {
    phase == "running" || (required && phase != "returned")
}

fn visible_change(path: &str) -> bool {
    !path.starts_with(".bridge/artifacts/")
}

fn view(run: &Run) -> CardView {
    let (attention, advice, risk, reason) = judge(run);
    CardView {
        base_sha: run.base.clone(),
        device: run.execution.device.clone(),
        round: run.execution.round,
        paused: run.execution.paused,
        accepted: run.execution.accepted,
        launched: run.launched,
        observed_at: run.execution.confirmed_at,
        missing: run.misses > 0,
        permission: run.execution.permission,
        scope: run.scope.clone(),
        run_id: run.run_id.clone(),
        project: run.card.project_id.clone(),
        work_id: run.card.work_id.clone(),
        goal: run.card.goal.clone(),
        prompt: (run.card.prompt.trim() != run.card.goal.trim()).then(|| run.card.prompt.clone()),
        criteria: run.card.criteria.clone(),
        agent: run.agent.clone(),
        phase: run.phase,
        step: run.step,
        pin: run.pin(),
        receipt: run.receipt && run.approval.is_some() && run.approval == run.pin(),
        include_merge: run.include_merge,
        attention,
        advice,
        risk,
        reason,
        note: run.note.clone(),
        worktree: run.worktree.clone(),
        checked: run.checked.clone().map(|mut result| {
            // 交付物可只授权存在状态，不把文件名从另一条桌面路径带出去。
            result.files.retain(|file| visible_change(&file.path));
            result.test_config.retain(|path| visible_change(path));
            result
        }),
        said: run.said.clone(),
        progress: run.progress.clone(),
        summary: run.summary.clone(),
        asks: run.asks.clone(),
        used: run.used.clone(),
        quota: run.quota.clone(),
        kind: run.kind,
        review: run.review.clone(),
        awaiting: run.awaiting.clone(),
        updated_at: run.updated_at,
    }
}

/// 关注态、推荐动作、风险和一句理由。
fn judge(run: &Run) -> (Attention, Option<Advice>, Option<Risk>, Option<String>) {
    if run.execution.paused { return (Attention::Quiet, None, None, run.note.clone()); }
    let unknown = run
        .said
        .as_ref()
        .is_some_and(|said| said.delivery == Delivery::Unknown);
    match run.phase {
        Phase::Broken => (Attention::Error, Some(Advice::Retry), None, run.note.clone()),
        _ if run.misses > 0 => (Attention::Error, Some(Advice::OpenOrca), None, run.note.clone()),
        _ if run.execution.permission => (Attention::You, Some(Advice::OpenOrca), None,
            Some("运行许可须在原会话处理，文字答复不会授权".into())),
        Phase::Working | Phase::Waiting if run.asks.iter().filter_map(|a| a.reply.as_ref()).any(|r| !r.sent && r.delivery.is_some()) =>
            (Attention::You, Some(Advice::OpenOrca), None, Some("答复送达未确认，请到原会话核对".into())),
        // 它问了你还没答：主按钮在「它问你」那张金卡上。
        Phase::Waiting if open_question(run) => {
            (Attention::You, None, None, Some(awaiting_note(run)))
        }
        // 你答过了，等它停手就送过去。
        Phase::Waiting if undelivered(run) => (Attention::Quiet, None, None, None),
        // 停在额度上，到点舰桥自动让它接着做：不用你管。
        Phase::Waiting if run.quota.as_ref().is_some_and(|hold| hold.resume_at.is_some()) => {
            (Attention::Quiet, None, None, run.note.clone())
        }
        // 审查卡：报告写好了，照它的建议推荐，你看过再定。
        Phase::Ready if run.kind == Kind::Review => {
            let review = run.review.as_ref();
            if review.is_none_or(|review| review.evidence.is_none()) {
                return (Attention::You, Some(Advice::Nudge), Some(Risk::Safe),
                    Some("请让智能体补交绑定 SHA 的审查报告".into()));
            }
            let pass = review.and_then(|review| review.verdict) == Some(Verdict::Pass);
            let note = if review.is_some_and(|review| review.refused) {
                "舰艇没收这份报告：可以只交结论".to_owned()
            } else if pass {
                "它审完了，建议通过".to_owned()
            } else {
                "它审完了，建议要改".to_owned()
            };
            (
                Attention::You,
                Some(if pass { Advice::Pass } else { Advice::Rework }),
                Some(Risk::Safe),
                Some(note),
            )
        }
        Phase::Returned if run.kind == Kind::Review => (Attention::Quiet, None, None, None),
        // 停在额度上、交给你了（没说几点恢复，或自动接着做了 3 次）：恢复后点「让它接着改」。
        Phase::Waiting if run.quota.is_some() => (
            Attention::You,
            Some(Advice::Nudge),
            Some(Risk::Safe),
            run.note.clone(),
        ),
        Phase::Ready => {
            let checked = run.checked.as_ref();
            let touched: Vec<_> = checked.into_iter().flat_map(|c| &c.test_config)
                .filter(|path| visible_change(path)).map(String::as_str).collect();
            if touched.is_empty() {
                let files = checked.map_or(0, |c| c.files.iter().filter(|f| visible_change(&f.path)).count());
                (
                    Attention::You,
                    Some(Advice::HandBack),
                    Some(Risk::Safe),
                    Some(format!("验收通过，改了 {files} 个文件")),
                )
            } else {
                (
                    Attention::You,
                    Some(Advice::HandBack),
                    Some(Risk::Risky),
                    Some(format!("改了验收命令所在的文件：{}，请先看一眼", touched.join("、"))),
                )
            }
        }
        Phase::Failed => (
            Attention::You,
            Some(Advice::Nudge),
            Some(Risk::Safe),
            Some(run.note.clone().unwrap_or_else(|| "验收没过，让它接着改".into())),
        ),
        Phase::Waiting => (
            Attention::You,
            Some(Advice::OpenOrca),
            Some(Risk::Safe),
            Some(run.note.clone().unwrap_or_else(|| "它在 Orca 里等你".into())),
        ),
        Phase::Working if unknown => (
            Attention::You,
            Some(Advice::OpenOrca),
            Some(Risk::Safe),
            Some("不确定话送到没有，去 Orca 看一眼".into()),
        ),
        Phase::Returned | Phase::Merged if run.updated_at > run.seen_at => {
            (Attention::Unseen, None, None, None)
        }
        _ => (Attention::Quiet, None, None, None),
    }
}

fn prompt(card: &Help) -> String {
    let mut text = format!("任务目标：{}\n", card.goal);
    if card.prompt.trim() != card.goal.trim() {
        text.push_str(&format!("任务说明：{}\n", card.prompt));
    }
    text.push_str(&format!("验收命令：{}\n", card.criteria.join(" ")));
    text.push_str(
        "做法：\n- 只在这个工作树里改，改完用 git commit 提交。\n- 不要推送，交回由舰桥来做。\n- 做完就停下，舰桥会自动跑上面的验收命令；没过会把输出发给你。\n",
    );
    text.push_str(
        "舰桥的工具（MCP 服务 bridge）：card_get 看卡和机主的答复；knowledge 查这个项目的文档和 Skill（op 填 search、list 或 read）；card_progress 报一句进展；ask_owner 问机主，问完就停下，答复会在你停手后送来；submit_evidence 做完交一段说明，交完就停下；card_create 请别人帮忙或拆新卡，机主点头才出。没有这些工具就照上面做。\n",
    );
    text
}

fn failure_message(run: &Run) -> String {
    let command = run.card.criteria.join(" ");
    match &run.checked {
        Some(checked) if !checked.passed => {
            let tail = tail_of(&checked.tail, 1500);
            let code = checked
                .exit_code
                .map_or_else(|| "未知".to_owned(), |code| code.to_string());
            format!(
                "验收没过：`{command}` 退出码 {code}。输出最后几行：\n{tail}\n请修好后提交（git commit），然后停下。"
            )
        }
        _ => format!(
            "请接着改，改完提交（git commit）后停下。验收命令：`{command}`。{}",
            run.note.as_deref().unwrap_or("")
        ),
    }
}

/// 「让它接着改」替你说的话：审查卡催它交报告；审查要改的把意见给它；别的把验收的结果给它。
fn nudge_message(run: &Run) -> String {
    match (run.kind, &run.review) {
        (Kind::Review, _) => REVIEW_NUDGE.into(),
        (Kind::Work, Some(review)) if run.phase == Phase::Failed && review.verdict == Some(Verdict::Fail) => {
            rework_message(run, review)
        }
        _ => failure_message(run),
    }
}

/// 额度恢复后替你发给它的话。
const RESUME: &str = "额度恢复了，接着做刚才没做完的事；做完提交（git commit）后停下。";

/// 停在额度上、自动接着做的时间到了。
fn resume_due(run: &Run) -> bool {
    run.phase == Phase::Waiting
        && run.quota.as_ref().and_then(|hold| hold.resume_at).is_some_and(|at| at <= now())
}

fn command_hash(check: CardCheck) -> String {
    let bytes = serde_json::to_vec(check.argv()).expect("static argument list");
    hex::encode(ring::digest::digest(&ring::digest::SHA256, &bytes))
}

fn validate_criteria(criteria: &[String], digest: Option<&str>) -> Result<CardCheck, String> {
    let check = CardCheck::parse(criteria).ok_or("本机舰桥不支持这张卡的验收命令，请核对验收方式和版本")?;
    if let Some(expected) = digest {
        if command_hash(check) != expected {
            return Err("卡片的验收命令与任务板锁定的摘要不符，请重新核对".into());
        }
    }
    Ok(check)
}

/// 改了它，验收命令本身就可能变了。
fn test_config(path: &str) -> bool {
    if !visible_change(path) { return false; }
    let name = path.rsplit('/').next().unwrap_or(path);
    matches!(
        name,
        "package.json"
            | "Cargo.toml"
            | "pyproject.toml"
            | "setup.py"
            | "setup.cfg"
            | "tox.ini"
            | "pytest.ini"
            | "conftest.py"
    ) || path.starts_with(".cargo/")
}

async fn verify_run(run: &Run) -> Result<Checked, (Phase, String)> {
    let path = run
        .worktree
        .clone()
        .ok_or((Phase::Broken, "这张卡还没有工作树".to_owned()))?;
    let suite = validate_criteria(&run.card.criteria, None).map_err(|error| (Phase::Broken, error))?;
    commit_all(&path, &run.card.goal)
        .await
        .map_err(|error| (Phase::Failed, error))?;
    let head = git::resolve(&path, "HEAD")
        .await
        .map_err(|error| (Phase::Failed, error))?;
    if head == run.base {
        return Err((Phase::Waiting, "它停了，没有改动".into()));
    }
    let (proof, output) = pow::verify(&path, &run.card.work_id, &run.base, &run.execution.paths, suite)
        .await
        .map_err(|error| (Phase::Failed, error))?;
    let files = pow::diff_files(&path, &run.base, &proof.commit)
        .await
        .map_err(|error| (Phase::Failed, error))?;
    if files.len() > 100 {
        return Err((
            Phase::Failed,
            "改动超过 100 个文件，轻档收不下，请拆小一点".into(),
        ));
    }
    let test_config = files
        .iter()
        .map(|file| file.path.clone())
        .filter(|path| test_config(path))
        .collect();
    Ok(Checked {
        passed: proof.ancestry && proof.scope && proof.exit_code == Some(0) && !files.is_empty(),
        commit: proof.commit,
        exit_code: proof.exit_code,
        files,
        output_sha256: hex::encode(ring::digest::digest(&ring::digest::SHA256, output.as_bytes())),
        tail: tail_of(&output, TAIL),
        test_config,
        at: now(),
    })
}

/// 智能体没提交的改动，舰桥替它提交。不跑仓库的钩子。
async fn commit_all(path: &Path, goal: &str) -> Result<(), String> {
    let status = git::git_text(
        path,
        &["status", "--porcelain", "-z", "--untracked-files=normal"],
        64 * 1024,
    )
    .await?;
    if status.is_empty() {
        return Ok(());
    }
    let message: String = goal
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("bridge card")
        .chars()
        .take(72)
        .collect();
    for args in [
        &["add", "-A"][..],
        &["commit", "--quiet", "--no-verify", "-m", message.as_str()][..],
    ] {
        let (status, _) = capture(git::command(path).args(args), Duration::from_secs(60), 16 * 1024).await?;
        if !status.success() {
            return Err("替智能体提交改动失败，去 Orca 看一眼".into());
        }
    }
    Ok(())
}

async fn changed_from(path: &Path, base: &str) -> Result<bool, String> {
    let head = git::resolve(path, "HEAD").await?;
    let dirty = !git::git_text(
        path,
        &["status", "--porcelain", "-z", "--untracked-files=normal"],
        64 * 1024,
    )
    .await?
    .is_empty();
    Ok(head != base || dirty)
}

async fn moved(path: &Path, commit: &str) -> bool {
    pow::require_head(path, commit).await.is_err()
}

#[derive(Debug, PartialEq, Eq)]
enum PushError {
    Blocked(String),
    Transient(String),
}

enum StepError {
    Rework(String),
    Retryable(String),
}

impl From<String> for StepError {
    fn from(message: String) -> Self {
        Self::Retryable(message)
    }
}

impl From<&str> for StepError {
    fn from(message: &str) -> Self {
        Self::Retryable(message.to_owned())
    }
}

async fn scan_push_objects(path: &Path, base: &str, commit: &str) -> Result<(), String> {
    if !git::sha(base)
        || !git::sha(commit)
        || base == commit
        || !git::ancestor(path, base, commit).await
    {
        return Err("无法完整审查待推送 Git 对象，已拒绝推送".into());
    }
    // 始终扫描 commit 全部可达历史（不按本地基线排除），彻底消除与远端状态漂移的 TOCTOU 窗口。
    crate::bundle_handover::verify_sensitive_history(path, commit, None)
        .await
        .map_err(|err| {
            if err.contains("历史含凭证或私有路径") {
                "待推送历史含敏感路径或凭证文件，已拒绝推送".to_owned()
            } else {
                "无法完整审查待推送 Git 对象，已拒绝推送".to_owned()
            }
        })?;
    crate::bundle_handover::secrets::scan(path, commit, None)
        .await
        .map_err(|err| {
            if err.contains("疑似凭证") {
                "待推送历史正文含疑似凭证，已拒绝推送".to_owned()
            } else {
                "无法完整审查待推送 Git 对象，已拒绝推送".to_owned()
            }
        })?
        .record("handback-push");
    Ok(())
}

async fn push(path: &Path, base: &str, commit: &str, branch: &str) -> Result<(), PushError> {
    if !git::sha(base)
        || !git::sha(commit)
        || !wire::branch(branch)
        || !branch.starts_with("handback/")
    {
        return Err(PushError::Blocked("交回分支无效".into()));
    }
    scan_push_objects(path, base, commit)
        .await
        .map_err(PushError::Blocked)?;
    let target = format!("{commit}:refs/heads/{branch}");
    let (status, output) = capture_tail(
        git::command(path)
            .env("GIT_ALLOW_PROTOCOL", "ssh:https:file")
            .args([
                "push",
                "--quiet",
                "--no-verify",
                "--no-follow-tags",
                "--recurse-submodules=no",
                "origin",
                target.as_str(),
            ]),
        Duration::from_secs(120),
        16 * 1024,
    )
    .await
    .map_err(|_| PushError::Transient("推送交回分支超时".into()))?;
    if !status.success() {
        return Err(PushError::Transient(push_failure(&output)));
    }
    Ok(())
}

/// git 输出里给人看的行：去掉 `remote:` 前缀和控制字符，每行最多 200 字。
fn git_lines(output: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(output)
        .lines()
        .map(|line| {
            let line = line.trim().trim_start_matches("remote:").trim();
            line.chars().filter(|ch| !ch.is_control()).take(200).collect::<String>()
        })
        .filter(|line| !line.is_empty())
        .collect()
}

/// 最后一行报错（`error:`、`fatal:`、`!`、`CONFLICT` 开头的）。
fn last_error_line(output: &[u8]) -> Option<String> {
    git_lines(output).into_iter().rev().find(|line| {
        line.starts_with("error:") || line.starts_with("fatal:") || line.starts_with('!') || line.starts_with("CONFLICT")
    })
}

/// 推不上时说清为什么：舰艇门卫拦下的照它的原话；别的取 git 最后一行报错（真机 P0-1）。
fn push_failure(output: &[u8]) -> String {
    if let Some(line) = git_lines(output).into_iter().find(|line| line.contains("门卫")) {
        return format!("舰艇门卫拦下了推送：{line}");
    }
    match last_error_line(output) {
        Some(line) => format!("推不上交回分支：{line}"),
        None => "推不上交回分支：看看本机仓库的 origin 是不是舰艇".into(),
    }
}

async fn locked_task(session: &Session, help: &Help) -> Result<Locked, String> {
    let pod = session.client.task_for_work(&help.project_id, &help.work_id).await?;
    let task = pod["tasks"]
        .as_array()
        .and_then(|tasks| tasks.iter().find(|task| task["work_id"] == help.work_id.as_str()))
        .ok_or("任务板上没有这张卡")?;
    let base = task["base_sha"]
        .as_str()
        .filter(|sha| git::sha(sha))
        .ok_or("舰艇没有给出这张卡锁定的基线，请先升级舰艇")?
        .to_owned();
    let digest = task.pointer("/acceptance/command_sha256").and_then(Value::as_str);
    validate_criteria(&help.criteria, digest)?;
    Ok(Locked {
        base,
        command_sha256: digest.map(str::to_owned),
        default_ref: pod
            .pointer("/project/default_ref")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        access: pod
            .pointer("/project/access")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        task: wire::board_tasks(&pod).into_iter().find(|task| task.work_id == help.work_id),
    })
}

/// 锁定的基线要在本机：没有就从 origin 拉默认分支。
async fn ensure_base(repo: &Path, locked: &Locked) -> Result<(), String> {
    ensure_commit(repo, &locked.default_ref, &locked.base).await
}

async fn ensure_commit(repo: &Path, default_ref: &str, commit: &str) -> Result<(), String> {
    let object = format!("{commit}^{{commit}}");
    if git::git_text(repo, &["cat-file", "-e", &object], 1024).await.is_ok() {
        return Ok(());
    }
    let branch = default_ref
        .strip_prefix("refs/heads/")
        .ok_or("项目舱没有可验证的默认分支")?;
    fetch_base(repo, branch).await?;
    git::git_text(repo, &["cat-file", "-e", &object], 1024)
        .await
        .map(|_| ())
        .map_err(|_| "舰艇锁定的基线在本机拉不到，请稍后再试".into())
}

/// 主线是不是离开了这张卡锁的基线：拉一下默认分支看它的头。拉不到就当没动，照原来的错重试。
async fn main_moved(path: &Path, locked: &Locked) -> Option<String> {
    let branch = locked.default_ref.strip_prefix("refs/heads/")?;
    let head = fetch_base(path, branch).await.ok()?;
    (head != locked.base).then_some(head)
}

/// 把主线合进工作树：合得进回 `None`；有冲突就退回合并前，回冲突的文件（最多 8 个）。
async fn merge_main(path: &Path, main: &str) -> Result<Option<Vec<String>>, String> {
    if !git::sha(main) {
        return Err("主线提交无效".into());
    }
    let (status, output) = capture_tail(
        git::command(path).args(["merge", "--no-edit", "-m", "合进舰艇的主线", main]),
        Duration::from_secs(120),
        16 * 1024,
    )
    .await
    .map_err(|_| "把主线合进来超时")?;
    if status.success() {
        return Ok(None);
    }
    let listed = git::git_text(path, &["diff", "--name-only", "--diff-filter=U", "-z"], 64 * 1024)
        .await
        .unwrap_or_default();
    let conflicts: Vec<String> = listed.split('\0').filter(|file| !file.is_empty()).take(8).map(str::to_owned).collect();
    let _ = capture(git::command(path).args(["merge", "--abort"]), Duration::from_secs(60), 1024).await;
    if conflicts.is_empty() {
        return Err(match last_error_line(&output) {
            Some(line) => format!("没能把主线合进来：{line}"),
            None => "没能把主线合进来".into(),
        });
    }
    Ok(Some(conflicts))
}

fn tail_of(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let mut start = text.len() - limit;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_owned()
}

fn now() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

/// 记录太多时，先丢最早结束且没有未决提问/出卡的卡；还在走的卡和有未决事项的卡不丢。回丢掉的卡。
fn trim(runs: &mut BTreeMap<String, Run>) -> Vec<Run> {
    let mut dropped = Vec::new();
    while runs.len() > RUN_LIMIT {
        let Some(oldest) = runs
            .values()
            .filter(|run| {
                matches!(run.phase, Phase::Merged | Phase::Returned | Phase::Broken)
                    && !run.asks.iter().any(Ask::open) && !run.unsettled_notes()
            })
            .min_by_key(|run| run.updated_at)
            .map(|run| run.key().to_owned())
        else {
            break;
        };
        dropped.extend(runs.remove(&oldest));
    }
    dropped
}

fn load(file: &Path) -> BTreeMap<String, Run> {
    let read = || -> Option<BTreeMap<String, Run>> {
        let meta = std::fs::symlink_metadata(file).ok()?;
        if !meta.is_file() || meta.len() > FILE_LIMIT {
            return None;
        }
        let runs: BTreeMap<String, Run> = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
        Some(
            runs.into_iter()
                .filter(|(work, run)| {
                    *work == run.key()
                        && run.card.validate()
                        && git::sha(&run.base)
                        && orca::CARD_AGENTS.contains(&run.agent.as_str())
                })
                .collect(),
        )
    };
    read().unwrap_or_default()
}

fn save(file: &Path, runs: &BTreeMap<String, Run>) -> Result<(), String> {
    let parent = file.parent().ok_or("卡的记录目录无效")?;
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|_| "卡的记录不可创建")?;
    serde_json::to_writer(&mut temp, runs).map_err(|_| "卡的记录不可编码")?;
    if temp.as_file().metadata().map_err(|_| "无法核对卡的记录大小")?.len() > FILE_LIMIT {
        return Err("本机卡记录已达上限，原记录完整保留".into());
    }
    temp.as_file().sync_all().map_err(|_| "卡的记录无法同步")?;
    temp.persist(file).map_err(|_| "卡的记录不可保存")?;
    Ok(())
}

mod identity;
mod transfer;
mod children;
mod inspection;
mod knowledge;
mod quota;
mod handover;
mod review;
mod notes;

pub use handover::HotHandover;
mod tidy;
mod tools;

pub use tidy::{Tidied, TidyTarget, TidyView};

use tools::{awaiting, awaiting_note, idle, open_question, undelivered};

#[cfg(test)]
mod tests;
