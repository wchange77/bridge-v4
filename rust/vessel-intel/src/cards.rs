//! 卡：一句话出卡。底层是一张帮忙卡加任务板上锁定的任务（自己的卡轻档，给别人的卡标准档：出卡人审一次），
//! 讨论长在卡自己的话题里：审查报告、接卡人报的进展和说明都进这里。
use std::collections::BTreeSet;

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    App, Error, Identity, Permission, Result,
    acl::slug,
    chat::{append, checked_text, tell_project},
    components::ComponentId,
    daily::{DAY, civil_from_days, local_offset},
    decode, digest,
    guard::{self, ActionContext, ApiError, GuardDecision, Surface, Verdict},
    help::{
        Card, CardStatus, Details, PageQuery, audit_help_allowed, authorize_help, card_row, check_help_guard, checked,
        lookup,
    },
    link::{LinkKind, enqueue},
    now_sql, write_intent,
};

/// 待与发卡事务原子落库的宿主舱任务行（由原生任务板推迟至同一 SQLite 事务写入，提交前对外不可见）。
pub struct PendingPodTask {
    pub project: String,
    pub work_id: String,
    pub document: String,
    pub source_ref: String,
}

/// 宿主锁定的任务：基线、交回分支和验收命令。
pub struct NewTask {
    pub work_id: String,
    pub repo: String,
    /// 交回分支，不带 `refs/heads/`。
    pub branch: String,
    pub base_sha: String,
    pub command: Vec<String>,
    /// 非空时由发卡事务在同一 SQLite 事务内原子写入 `vessel_pod_tasks` 与 `card_create` 审计行。
    pub pending_pod_task: Option<PendingPodTask>,
}

/// 宿主的任务板。出卡时先锁定任务，再记卡。
pub trait TaskFactory: Send + Sync {
    /// 原生 Git 门卫固定交回分支，直到执行归属事务完成。
    fn execution_source(&self, _scope: &crate::ProofScope<'_>) -> Result<crate::ExecutionSource<'_>> {
        Err(Error::Unavailable)
    }

    /// 只允许原生任务板在子卡创建事务前绑定不可扩大的验收范围。
    fn scope_child(&self, _task: &mut PendingPodTask, _paths: &[String], _base: &str) -> Result<()> {
        Err(Error::Unavailable)
    }

    /// 同一数据库快照中的工程任务。未接入或读取失败时不把未知当作“没有任务”。
    fn card_task(&self, _db: &rusqlite::Connection, _scope: &crate::ProofScope<'_>) -> Option<bool> { None }
    /// `command` 为空时由宿主按仓库认验收命令。给了 `reviewer` 是标准档（他在交回的提交上审一次），没给是轻档。
    fn create_card(&self, project: &str, issuer: &str, worker: &str, title: &str, command: Option<Vec<String>>,
        reviewer: Option<&str>) -> Result<NewTask>;
    /// 审查人对任务当前交回的提交下结论（pass / fail）。不是这张卡的审查人回 Forbidden，
    /// 提交不是当前交回的回 Conflict。`is_link` 表示调用方持 `bvl_` 令牌，仅限标准档。
    #[allow(clippy::too_many_arguments)]
    fn review(&self, project: &str, reviewer: &str, work_id: &str, head_sha: &str, verdict: &str, report_sha256: &str,
        is_link: bool) -> Result<()>;
    fn merged(&self, project: &str, work_id: &str) -> bool;
    /// 原生宿主一次读取本项目的合并标记。其他宿主仍可只实现单卡查询。
    fn merged_work_ids(&self, _project: &str) -> Option<BTreeSet<String>> { None }
    /// 每日一帖用：这个项目里等审查的任务，和还没在这次交回的提交上给结论的审查人。
    /// 档位不是轻档、交回了提交、验收的提交和测试都过了才算。只看任务板记下的证据，不跑 git。
    fn waiting_reviews(&self, project: &str) -> Vec<(String, Vec<String>)>;
    /// 发卡失败或请求中途取消时的补偿清理（仅自定义/外部任务板需要；原生任务板走同事务原子写入无需删表）。
    fn rollback_card(&self, _project: &str, _work_id: &str) {}
}

/// `card_requests` 未完成占位的最大租约秒数；超时后允许同号重试回收，防崩溃后永久 409。
const REQUEST_LEASE_SECS: i64 = 120;

pub(crate) fn migrate_card_requests(db: &mut rusqlite::Connection) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    for name in ["lease_token", "input_sha256"] {
        let exists: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM pragma_table_info('card_requests') WHERE name=?1)",
            [name],
            |row| row.get(0),
        )?;
        if !exists {
            tx.execute_batch(&format!("ALTER TABLE card_requests ADD COLUMN {name} TEXT;"))?;
        }
    }
    tx.commit()?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewCard {
    parent: Option<crate::children::Parent>,
    goal: String,
    #[serde(default)]
    to_member: Option<String>,
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    command: Option<Vec<String>>,
    /// 出卡人给的请求号。同一个号再来，原样返回第一次出的卡，客户端可以放心重试。
    #[serde(default)]
    request_id: Option<String>,
}

/// 一个请求号现在的样子：没用过（附本次独占租约令牌）、已经出过卡、正在出。
enum Request {
    Fresh(String),
    Done(Box<Card>),
    Busy,
}

pub(crate) fn request_id(value: Option<&str>) -> Result<Option<String>> {
    let Some(id) = value else { return Ok(None) };
    if !(8..=64).contains(&id.len()) || !id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) {
        return Err(Error::Invalid);
    }
    Ok(Some(id.to_owned()))
}

/// 保留“自动选验收命令”和“显式指定命令”的区别，规范化规则与出卡一致。
fn input_digest(to: &str, goal: &str, prompt: Option<&str>, command: Option<&[String]>) -> String {
    let goal = goal.trim();
    let prompt = prompt.map(str::trim).filter(|v| !v.is_empty()).unwrap_or(goal);
    digest(&json!([to.trim(), goal, prompt, command]).to_string())
}

fn reserve_at(app: &App, project: &str, member: &str, request: &str, input: &str, now: i64) -> Result<Request> {
    let mut db = app.0.database.lock()?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let existing: Option<(Option<String>, i64, Option<String>)> = tx
        .query_row(
            "SELECT work_id, created_at, input_sha256 FROM card_requests WHERE project_id=?1 AND member=?2 AND request_id=?3",
            params![project, member, request],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let found = match existing {
        None => {
            let lease_token: String = tx.query_row("SELECT lower(hex(randomblob(16)))", [], |r| r.get(0))?;
            tx.execute(
                "INSERT INTO card_requests(project_id,member,request_id,created_at,lease_token,input_sha256) VALUES (?1,?2,?3,?4,?5,?6)",
                params![project, member, request, now, lease_token, input],
            )?;
            Request::Fresh(lease_token)
        }
        Some((_, _, Some(hash))) if hash != input => return Err(Error::Conflict),
        Some((Some(work), _, hash)) => {
            let card = lookup(app, &tx, project, &work)?.ok_or(Error::Conflict)?;
            let details = &card.details;
            if card.from_member != member || details.work_id != work {
                return Err(Error::Conflict);
            }
            // 升级前没有摘要，只可从已锁定的卡复原目标、提示、收件人及已落定的命令。
            if hash.is_none() && ![None, Some(details.criteria.as_slice())].into_iter().any(|command|
                input_digest(&details.to_member, &details.goal, Some(&details.prompt), command) == input)
            {
                return Err(Error::Conflict);
            }
            Request::Done(Box::new(card))
        }
        Some((None, created_at, _)) if now.saturating_sub(created_at) >= REQUEST_LEASE_SECS => {
            let lease_token: String = tx.query_row("SELECT lower(hex(randomblob(16)))", [], |r| r.get(0))?;
            tx.execute(
                "UPDATE card_requests SET created_at=?4, lease_token=?5, input_sha256=?6
                 WHERE project_id=?1 AND member=?2 AND request_id=?3 AND work_id IS NULL",
                params![project, member, request, now, lease_token, input],
            )?;
            Request::Fresh(lease_token)
        }
        Some((None, _, _)) => Request::Busy,
    };
    tx.commit()?;
    Ok(found)
}

/// 出卡失败或连接取消时按本次 `lease_token` 精确释放占位，绝不误删过期接管后的新租约。
fn release(app: &App, project: &str, member: &str, request: &str, lease_token: &str) {
    if let Ok(db) = app.0.database.lock() {
        let _ = db.execute(
            "DELETE FROM card_requests
             WHERE project_id=?1 AND member=?2 AND request_id=?3 AND work_id IS NULL AND lease_token=?4",
            params![project, member, request, lease_token],
        );
    }
}

/// RAII 守卫：HTTP Future 取消或提前错误返回时仅释放本租约 `lease_token` 对应的占位。
struct RequestLeaseGuard {
    app: App,
    project: String,
    member: String,
    request: String,
    lease_token: String,
    armed: bool,
}

impl RequestLeaseGuard {
    fn new(app: &App, project: &str, member: &str, request: &str, lease_token: String) -> Self {
        Self {
            app: app.clone(),
            project: project.to_owned(),
            member: member.to_owned(),
            request: request.to_owned(),
            lease_token,
            armed: true,
        }
    }

    fn token(&self) -> &str {
        &self.lease_token
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for RequestLeaseGuard {
    fn drop(&mut self) {
        if self.armed {
            release(&self.app, &self.project, &self.member, &self.request, &self.lease_token);
        }
    }
}

/// RAII 守卫：发卡事务提交前发生校验失败、SQL 错误或 Future 取消时补偿撤销刚创建的任务，不留孤儿任务。
struct TaskRollbackGuard {
    tasks: std::sync::Arc<dyn TaskFactory>,
    project: String,
    work_id: String,
    armed: bool,
}

impl TaskRollbackGuard {
    fn new(tasks: std::sync::Arc<dyn TaskFactory>, project: &str, work_id: &str) -> Self {
        Self {
            tasks,
            project: project.to_owned(),
            work_id: work_id.to_owned(),
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TaskRollbackGuard {
    fn drop(&mut self) {
        if self.armed {
            self.tasks.rollback_card(&self.project, &self.work_id);
        }
    }
}

/// 看板上的一张卡：待接、在做、待验收、已合并。
#[derive(Serialize)]
struct BoardCard {
    #[serde(flatten)]
    card: Card,
    stage: &'static str,
    /// 接卡人在卡的话题里最新的一句；话题第一条是出卡时的目标，不算。
    progress: Option<Progress>,
    /// 这张卡最新的一次审查。
    review: Option<LatestReview>,
}

#[derive(Serialize)]
struct Progress {
    text: String,
    at: i64,
}

#[derive(Serialize)]
struct LatestReview {
    reviewer: String,
    head_sha: String,
    verdict: String,
    /// 报告原文。
    text: String,
    at: i64,
}

/// 看板上看不到的卡（不在、或细节过不了检查）也不能审、不能报进展。
fn card_of(app: &App, project: &str, work_id: &str) -> Result<Card> {
    let found = lookup(app, &*app.0.database.lock()?, project, work_id)?;
    let card = found.ok_or(Error::NotFound)?;
    checked(app, project, &card.details)?;
    Ok(card)
}

pub(crate) fn title_of(goal: &str) -> String {
    let line = goal.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or_default();
    line.chars().take(80).collect()
}

fn card_guard(
    app: &App,
    caller: &Identity,
    headers: &HeaderMap,
    project: &str,
    member: &str,
) -> std::result::Result<(GuardDecision, bool), ApiError> {
    let confirmed = guard::confirmed_by_human(app, caller, headers)?;
    let decision = app.evaluate_guard(&ActionContext {
        ts: now_sql(),
        actor: member,
        project_id: project,
        work_id: None,
        surface: Surface::Help,
        action: "card",
        target: project,
        is_write_or_egress: true,
        is_read: false,
        is_authorized_project: true,
        confirmed,
    })?;
    if decision.verdict == Verdict::Block || (decision.verdict == Verdict::Confirm && !confirmed) {
        let _ = app.record_guard_decision(project, member, None, Surface::Help, "card", project, &decision, None);
        return Err(ApiError::Guard(decision));
    }
    Ok((decision, confirmed))
}

fn check_privacy<T>(
    app: &App,
    project: &str,
    actor: &str,
    work_id: Option<&str>,
    action: &str,
    outcome: Result<T>,
) -> Result<T> {
    if let Err(Error::Forbidden) = outcome {
        guard::record_denied_probe(
            app,
            project,
            actor,
            work_id,
            Surface::Help,
            action,
            work_id.unwrap_or(project),
            &["sensitive_probe"],
            "privacy_rejected",
        );
    }
    outcome
}

async fn create(
    State(app): State<App>,
    Path(project): Path<String>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> std::result::Result<(StatusCode, Json<Card>), ApiError> {
    write_intent(&headers)?;
    let who = authorize_help(&app, &headers, &project, Permission::Write, "card", None)?;
    let issuer = who.member().ok_or(Error::Forbidden)?.to_owned();
    if payload.get("parent").is_some_and(Value::is_null) { return Err(Error::Invalid.into()); }
    let input: NewCard = decode(payload)?;
    if let Some(parent) = &input.parent {
        if !matches!(who, Identity::Link(_)) { return Err(Error::Forbidden.into()); }
        if input.request_id.is_none() { return Err(Error::Invalid.into()); }
        check_privacy(&app, &project, &issuer, None, "card", parent.validate(&app, &project))?;
    }
    let Some(request) = request_id(input.request_id.as_deref())? else {
        return make(&app, &who, &headers, &project, issuer, input, None).await;
    };
    let hash = input_digest(input.to_member.as_deref().unwrap_or(&issuer), &input.goal, input.prompt.as_deref(), input.command.as_deref());
    let hash = match &input.parent {
        Some(parent) => digest(&json!([hash,parent]).to_string()),
        None => hash,
    };
    let lease_token = match reserve_at(&app, &project, &issuer, &request, &hash, now_sql())? {
        Request::Done(card) if card.visible(&app, &project) => return Ok((StatusCode::OK, Json(*card))),
        Request::Done(_) => return Err(Error::Forbidden.into()),
        Request::Busy => return Err(Error::Conflict.into()),
        Request::Fresh(token) => token,
    };
    let mut lease = RequestLeaseGuard::new(&app, &project, &issuer, &request, lease_token);
    let made = make(&app, &who, &headers, &project, issuer, input, Some((&request, lease.token()))).await;
    if made.is_ok() {
        lease.disarm();
    }
    made
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn insert_card_tx(
    app: &App,
    tx: &Transaction<'_>,
    project: &str,
    issuer: &str,
    title: &str,
    details: &Details,
    status: CardStatus,
    request: Option<(&str, &str)>,
    pending_pod_task: Option<&PendingPodTask>,
    ts: i64,
) -> Result<i64> {
    if let Some(pod_task) = pending_pod_task {
        let inserted = tx.execute(
            "INSERT INTO vessel_pod_tasks(project,work_id,document) VALUES (?1,?2,?3) ON CONFLICT(project,work_id) DO NOTHING",
            params![pod_task.project, pod_task.work_id, pod_task.document],
        )?;
        if inserted != 1 {
            return Err(Error::Conflict);
        }
        guard::insert_audit_event(
            tx,
            ts,
            Some(&pod_task.work_id),
            &pod_task.project,
            issuer,
            Surface::Pod,
            "card_create",
            &pod_task.source_ref,
            &[],
            Verdict::Allow,
            "ok",
        )?;
    }
    let thread_id: i64 = tx.query_row(
        "INSERT INTO chat_threads(project_id,id,title,created_by,request_id,created_at)
        SELECT ?1,coalesce(max(id),0)+1,?2,?3,?4,?5 FROM chat_threads WHERE project_id=?1 RETURNING id",
        params![project, title, issuer, details.work_id, ts],
        |row| row.get(0),
    )?;
    let content = serde_json::to_string(details).map_err(|_| Error::Storage)?;
    tx.execute(
        "INSERT INTO help_cards(project_id,work_id,thread_id,from_member,to_member,details,status,created_at)
        VALUES (?,?,?,?,?,?,?,?)",
        params![project, details.work_id, thread_id, issuer, details.to_member, content, status.as_str(), ts],
    )?;
    append(tx, project, thread_id, "member", issuer, &details.goal, Some(&details.work_id))?;
    if let Some((request, lease_token)) = request {
        let bound = tx.execute(
            "UPDATE card_requests SET work_id=?1, lease_token=NULL
             WHERE project_id=?2 AND member=?3 AND request_id=?4 AND work_id IS NULL AND lease_token=?5",
            params![details.work_id, project, issuer, request, lease_token],
        )?;
        if bound != 1 {
            return Err(Error::Conflict);
        }
    }
    let kind = if status == CardStatus::Accepted { LinkKind::HelpAccepted } else { LinkKind::HelpOffered };
    enqueue(tx, project, &details.to_member, kind, &details.work_id)?;
    tell_project(app, tx, project, LinkKind::ChatUpdated, &thread_id.to_string())?;
    Ok(thread_id)
}

fn check_plugin_privacy<T>(
    app: &App,
    project: &str,
    actor: &str,
    plugin_id: &str,
    work_id: Option<&str>,
    outcome: Result<T>,
) -> Result<T> {
    if let Err(Error::Forbidden) = outcome {
        guard::record_denied_probe(
            app,
            project,
            actor,
            work_id,
            Surface::Pod,
            "plugin_dispatch",
            plugin_id,
            &["sensitive_probe"],
            "privacy_rejected",
        );
    }
    outcome
}

fn plugin_dispatch_record(
    conn: &rusqlite::Connection,
    plugin_id: &str,
    project: &str,
    work_id: &str,
) -> Result<Option<Value>> {
    conn.query_row(
        "SELECT id, plugin_id, project_id, work_id, goal, to_member, dispatched_by, created_at
         FROM vessel_plugin_dispatches
         WHERE plugin_id=?1 AND project_id=?2 AND work_id=?3
         ORDER BY created_at DESC, id DESC LIMIT 1",
        params![plugin_id, project, work_id],
        |row| {
            Ok(json!({
                "id": row.get::<_, String>(0)?,
                "plugin_id": row.get::<_, String>(1)?,
                "project_id": row.get::<_, String>(2)?,
                "work_id": row.get::<_, String>(3)?,
                "goal": row.get::<_, String>(4)?,
                "to_member": row.get::<_, String>(5)?,
                "dispatched_by": row.get::<_, String>(6)?,
                "created_at": row.get::<_, i64>(7)?,
            }))
        },
    )
    .optional()
    .map_err(Into::into)
}

impl App {
    /// 自研插件派发子任务：与 `cards` 同链路创建锁定任务、帮忙卡、话题和通知，并原子记录 `vessel_plugin_dispatches`。
    /// 隐私拦截与门卫校验均发生在创建锁定任务之前，绝不产生孤儿任务。
    /// - `is_plugin_token == true`（`bvp_` 常驻插件自调）：强制显式指定 `to_member` 且不可退化为免审轻档，
    ///   探针与门卫审计隔离在 `plugin:<id>` 主体下，不污染审批管理员；
    /// - `is_plugin_token == false`（人类成员手动派发）：透传 `confirmed_by_human`，需要确认时回 `ApiError::Guard`（409 `needs_confirm`）。
    #[allow(clippy::too_many_arguments)]
    pub fn dispatch_plugin_subtask(
        &self,
        plugin_id: &str,
        project: &str,
        actor: &str,
        goal: &str,
        to_member: Option<&str>,
        prompt: Option<&str>,
        command: Option<Vec<String>>,
        request_id: Option<&str>,
        is_plugin_token: bool,
        confirmed_by_human: bool,
    ) -> std::result::Result<Value, ApiError> {
        if !self.component_enabled(ComponentId::Cards) {
            return Err(Error::NotFound.into());
        }
        if !slug(plugin_id) {
            return Err(Error::Invalid.into());
        }
        if !slug(project)
            || !self
                .0
                .access
                .project(project)
                .is_some_and(|info| info.public_engineering)
            || !slug(actor)
            || !self.0.access.permits(actor, project, Permission::Write)
        {
            return Err(Error::Forbidden.into());
        }
        let target_member = if is_plugin_token {
            let explicit = to_member
                .map(str::trim)
                .filter(|member| !member.is_empty())
                .ok_or(Error::Invalid)?;
            if explicit == actor {
                // 插件令牌不能给审批人自己派免审轻档卡，须指定其他写成员由审批人走标准档审查。
                return Err(Error::Invalid.into());
            }
            explicit.to_owned()
        } else {
            to_member
                .map(str::trim)
                .filter(|member| !member.is_empty())
                .unwrap_or(actor)
                .to_owned()
        };
        if !slug(&target_member) || !self.0.access.permits(&target_member, project, Permission::Write) {
            return Err(Error::Forbidden.into());
        }

        let audit_actor = if is_plugin_token {
            format!("plugin:{plugin_id}")
        } else {
            actor.to_owned()
        };
        let effective_confirmed = !is_plugin_token && confirmed_by_human;

        // 先过隐私校验（覆盖 plugin_id / goal / prompt / command / request_id），拒私记 probe 且绝不建孤儿任务。
        check_plugin_privacy(
            self,
            project,
            &audit_actor,
            plugin_id,
            None,
            self.safe(Some(project), plugin_id),
        )?;
        let goal = goal.trim().to_owned();
        check_plugin_privacy(
            self,
            project,
            &audit_actor,
            plugin_id,
            None,
            checked_text(self, project, &goal, 640),
        )?;
        let prompt = prompt
            .map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| goal.clone());
        check_plugin_privacy(
            self,
            project,
            &audit_actor,
            plugin_id,
            None,
            checked_text(self, project, &prompt, 8_192),
        )?;
        if let Some(ref argv) = command {
            if !(1..=12).contains(&argv.len()) {
                return Err(Error::Invalid.into());
            }
            for item in argv {
                check_plugin_privacy(
                    self,
                    project,
                    &audit_actor,
                    plugin_id,
                    None,
                    checked_text(self, project, item, 256),
                )?;
                if item.chars().any(char::is_control) {
                    return Err(Error::Invalid.into());
                }
            }
        }
        let scoped_request = match request_id {
            None => None,
            Some(rid) => {
                check_plugin_privacy(
                    self,
                    project,
                    &audit_actor,
                    plugin_id,
                    None,
                    self.safe(Some(project), rid),
                )?;
                if !slug(rid) || rid.len() > 64 {
                    return Err(Error::Invalid.into());
                }
                let domain = if is_plugin_token { "plugin-tok" } else { "plugin-mem" };
                Some(format!("{domain}:{plugin_id}:{rid}"))
            }
        };

        // 门卫写检查（Surface::Pod, action "plugin_dispatch"）。
        let decision = self.evaluate_guard(&ActionContext {
            ts: now_sql(),
            actor: &audit_actor,
            project_id: project,
            work_id: None,
            surface: Surface::Pod,
            action: "plugin_dispatch",
            target: plugin_id,
            is_write_or_egress: true,
            is_read: false,
            is_authorized_project: true,
            confirmed: effective_confirmed,
        })?;
        if decision.verdict == Verdict::Block
            || (decision.verdict == Verdict::Confirm && !effective_confirmed)
        {
            let _ = self.record_guard_decision(
                project,
                &audit_actor,
                None,
                Surface::Pod,
                "plugin_dispatch",
                plugin_id,
                &decision,
                None,
            );
            return Err(ApiError::Guard(decision));
        }

        let tasks = self.0.tasks.clone().ok_or(Error::Unavailable)?;

        // Pre-flight privacy & project config checks BEFORE reserving lease or creating task.
        let title = title_of(&goal);
        check_plugin_privacy(
            self,
            project,
            &audit_actor,
            plugin_id,
            None,
            self.safe(Some(project), &title),
        )?;
        check_plugin_privacy(
            self,
            project,
            &audit_actor,
            plugin_id,
            None,
            self.safe(Some(project), &target_member),
        )?;
        let _project_cfg = self.0.access.project(project).ok_or(Error::Forbidden)?;

        let mut lease = if let Some(ref req) = scoped_request {
            let hash = input_digest(&target_member, &goal, Some(&prompt), command.as_deref());
            match reserve_at(self, project, actor, req, &hash, now_sql())? {
                Request::Done(card) => {
                    if !card.visible(self, project) {
                        return Err(Error::Forbidden.into());
                    }
                    let work_id = card.details.work_id.clone();
                    let dispatch = {
                        let db = self.0.database.lock()?;
                        plugin_dispatch_record(&db, plugin_id, project, &work_id)?
                    };
                    return Ok(json!({
                        "card": *card,
                        "work_id": work_id,
                        "dispatch": dispatch,
                        "replayed": true,
                    }));
                }
                Request::Busy => return Err(Error::Conflict.into()),
                Request::Fresh(token) => Some(RequestLeaseGuard::new(self, project, actor, req, token)),
            }
        } else {
            None
        };

        let outcome = (|| -> std::result::Result<Value, ApiError> {
            let reviewer = if is_plugin_token {
                Some(actor)
            } else {
                (target_member != actor).then_some(actor)
            };
            let task = tasks.create_card(project, actor, &target_member, &title, command, reviewer)?;
            let mut task_guard = TaskRollbackGuard::new(tasks.clone(), project, &task.work_id);
            let pending_pod = task.pending_pod_task;
            let details = Details {
                work_id: task.work_id,
                repo: task.repo,
                branch: task.branch,
                goal: goal.clone(),
                prompt,
                criteria: task.command,
                to_member: target_member.clone(),
            };
            check_plugin_privacy(
                self,
                project,
                &audit_actor,
                plugin_id,
                Some(&details.work_id),
                checked(self, project, &details),
            )?;
            let status = if !is_plugin_token && details.to_member == actor {
                CardStatus::Accepted
            } else {
                CardStatus::Offered
            };
            let ts = now_sql();
            let offset = local_offset(ts);
            let (year, month, day) = civil_from_days((ts + offset).div_euclid(DAY));
            let (thread_id, dispatch_id) = {
                let mut db = self.0.database.lock()?;
                let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let req_lease = scoped_request
                    .as_deref()
                    .and_then(|r| lease.as_ref().map(|g| (r, g.token())));
                let thread_id = insert_card_tx(
                    self,
                    &tx,
                    project,
                    actor,
                    &title,
                    &details,
                    status,
                    req_lease,
                    pending_pod.as_ref(),
                    ts,
                )?;
                let mut notify = BTreeSet::new();
                notify.insert(actor);
                notify.insert(details.to_member.as_str());
                for member in notify {
                    enqueue(&tx, project, member, LinkKind::HelpUpdated, &details.work_id)?;
                }
                let hex: String =
                    tx.query_row("SELECT lower(hex(randomblob(6)))", [], |r| r.get(0))?;
                let dispatch_id = format!("plgdisp-{year:04}{month:02}{day:02}-{hex}");
                tx.execute(
                    "INSERT INTO vessel_plugin_dispatches(
                         id, plugin_id, project_id, work_id, goal, to_member, dispatched_by, created_at
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        dispatch_id,
                        plugin_id,
                        project,
                        details.work_id,
                        details.goal,
                        details.to_member,
                        actor,
                        ts
                    ],
                )?;
                tx.commit()?;
                task_guard.disarm();
                if let Some(ref mut g) = lease {
                    g.disarm();
                }
                (thread_id, dispatch_id)
            };
            self.0.link_changed.send_replace(());
            let mut flags = decision.risk_flags;
            if decision.verdict == Verdict::Confirm && effective_confirmed {
                flags.push("confirmed_by_human".into());
            }
            let _ = self.record_audit_raw(
                project,
                &audit_actor,
                Some(&details.work_id),
                Surface::Pod,
                "plugin_dispatch",
                plugin_id,
                &flags,
                Verdict::Allow,
                "ok",
            );
            let work_id = details.work_id.clone();
            let dispatch = json!({
                "id": dispatch_id,
                "plugin_id": plugin_id,
                "project_id": project,
                "work_id": work_id,
                "goal": details.goal,
                "to_member": details.to_member,
                "dispatched_by": actor,
                "created_at": ts,
            });
            let card = Card {
                card_type: "vessel-help",
                task: Some(true),
                thread_id,
                from_member: actor.to_owned(),
                details,
                status,
                proof: None,
            };
            Ok(json!({
                "card": card,
                "work_id": work_id,
                "dispatch": dispatch,
                "replayed": false,
            }))
        })();
        outcome
    }
}

async fn make(
    app: &App,
    who: &Identity,
    headers: &HeaderMap,
    project: &str,
    issuer: String,
    input: NewCard,
    request: Option<(&str, &str)>,
) -> std::result::Result<(StatusCode, Json<Card>), ApiError> {
    let goal = input.goal.trim().to_owned();
    check_privacy(app, project, &issuer, None, "card", checked_text(app, project, &goal, 640))?;
    let prompt = input
        .prompt
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| goal.clone());
    check_privacy(app, project, &issuer, None, "card", checked_text(app, project, &prompt, 8_192))?;
    if let Some(ref argv) = input.command {
        if !(1..=12).contains(&argv.len()) {
            return Err(Error::Invalid.into());
        }
        for item in argv {
            if item.trim().is_empty() || item.len() > 256 || item.chars().any(char::is_control) {
                return Err(Error::Invalid.into());
            }
            check_privacy(app, project, &issuer, None, "card", checked_text(app, project, item, 256))?;
        }
    }
    let to_member = input.to_member.map_or_else(|| issuer.clone(), |member| member.trim().to_owned());
    if !slug(&to_member) || !app.0.access.permits(&to_member, project, Permission::Write) {
        return Err(Error::Forbidden.into());
    }
    let title = title_of(&goal);
    check_privacy(app, project, &issuer, None, "card", app.safe(Some(project), &title))?;
    check_privacy(app, project, &issuer, None, "card", app.safe(Some(project), &to_member))?;
    let _project_cfg = app.0.access.project(project).ok_or(Error::Forbidden)?;
    let tasks = app.0.tasks.clone().ok_or(Error::Unavailable)?;
    let (decision, confirmed) = card_guard(app, who, headers, project, &issuer)?;
    let (task, mut task_guard) = {
        // 给别人的卡是标准档，出卡人审一次；自己的卡是轻档。
        // 在 spawn_blocking 内部构造 TaskRollbackGuard：即使外层 HTTP Future 在等待期间取消，
        // JoinHandle 丢弃返回值时也会自动触发 rollback_card，零孤儿任务。
        let reviewer = (to_member != issuer).then(|| issuer.clone());
        let (project_bg, issuer_bg, worker_bg, title_bg, command_bg, tasks_bg) = (
            project.to_owned(),
            issuer.clone(),
            to_member.clone(),
            title.clone(),
            input.command,
            tasks.clone(),
        );
        tokio::task::spawn_blocking(move || {
            let task = tasks_bg.create_card(
                &project_bg,
                &issuer_bg,
                &worker_bg,
                &title_bg,
                command_bg,
                reviewer.as_deref(),
            )?;
            let guard = TaskRollbackGuard::new(tasks_bg, &project_bg, &task.work_id);
            Ok::<_, Error>((task, guard))
        })
        .await
        .map_err(|_| Error::Unavailable)??
    };
    let pending_pod = task.pending_pod_task;
    let details = Details {
        work_id: task.work_id,
        repo: task.repo,
        branch: task.branch,
        goal,
        prompt,
        criteria: task.command,
        to_member,
    };
    check_privacy(app, project, &issuer, Some(&details.work_id), "card", checked(app, project, &details))?;
    // 自己的卡直接算接了；给别人的卡等对方接。
    let status = if details.to_member == issuer { CardStatus::Accepted } else { CardStatus::Offered };
    let thread_id = if let Some(parent) = input.parent {
        let (app, project, issuer, headers, card) =
            (app.clone(), project.to_owned(), issuer.clone(), headers.clone(), details.clone());
        let (id, lease) = request.ok_or(Error::Invalid)?;
        let request = (id.to_owned(),lease.to_owned());
        let pending = pending_pod.ok_or(Error::Unavailable)?;
        let needs_confirmation = decision.verdict == Verdict::Confirm;
        let thread = tokio::task::spawn_blocking(move || {
            parent.dispatch(&app,&project,&issuer,&headers,&card,(&request.0,&request.1),pending,needs_confirmation)
        }).await.map_err(|_| Error::Unavailable)??;
        task_guard.disarm();
        thread
    } else {
        let mut db = app.0.database.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let thread_id = insert_card_tx(
            app,
            &tx,
            project,
            &issuer,
            &title,
            &details,
            status,
            request,
            pending_pod.as_ref(),
            now_sql(),
        )?;
        tx.commit()?;
        task_guard.disarm();
        thread_id
    };
    app.0.link_changed.send_replace(());
    audit_help_allowed(app, project, &issuer, &details.work_id, "card", decision, confirmed);
    Ok((
        StatusCode::CREATED,
        Json(Card { card_type: "vessel-help", task: Some(true), thread_id, from_member: issuer, details, status, proof: None }),
    ))
}

async fn board(
    State(app): State<App>,
    Path(project): Path<String>,
    Query(page): Query<PageQuery>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, ApiError> {
    const LIMIT: usize = 200;
    let who = authorize_help(&app, &headers, &project, Permission::Read, "cards", None)?;
    // 不在数据库锁内读 Git。同一快照既决定窗口，也用于标记已交回卡的阶段。
    let merged_ids = {
        let tasks = app.0.tasks.clone();
        let project = project.clone();
        tokio::task::spawn_blocking(move || tasks.and_then(|t| t.merged_work_ids(&project)))
            .await
            .map_err(|_| Error::Unavailable)?
    };
    let markers = merged_ids.as_ref().map(serde_json::to_string).transpose().map_err(|_| Error::Storage)?;
    let mut cards = {
        let db = app.0.database.lock()?;
        let mut statement = db.prepare(
            "SELECT thread_id,from_member,details,status,proof FROM help_cards WHERE project_id=?1
            ORDER BY work_id IN (SELECT value FROM json_each(?4)), created_at DESC, work_id DESC LIMIT ?2 OFFSET ?3",
        )?;
        statement.query_map(params![project, LIMIT as i64 + 1, page.offset.unwrap_or(0), markers],
            |row| Ok(card_row(row)?.with_task(&app, &db, &project)))?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    let scanned = cards.len();
    cards.truncate(LIMIT);
    let items = board_rows(app.clone(), project.clone(), cards, merged_ids).await?;
    if app.project(&headers, &project, Permission::Read)?.member() != who.member() {
        return Err(Error::Forbidden.into());
    }
    Ok(page.finish(items, LIMIT, scanned))
}

pub(crate) fn unavailable_card(error: ApiError) -> ApiError {
    match error {
        ApiError::Core(Error::Forbidden) => Error::NotFound.into(),
        other => other,
    }
}

async fn fetch(
    State(app): State<App>,
    Path((project, work)): Path<(String, String)>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, ApiError> {
    let who = authorize_help(&app, &headers, &project, Permission::Read, "cards", None)
        .map_err(unavailable_card)?;
    let card = lookup(&app, &*app.0.database.lock()?, &project, &work)?
        .filter(|card| card.details.work_id == work).ok_or(Error::NotFound)?;
    let mut rows = board_rows(app.clone(), project.clone(), vec![card], None).await?;
    let mut document = json!(rows.pop().ok_or(Error::NotFound)?);
    crate::children::describe(&app, &project, &work, &mut document)?;
    let current = app.project(&headers, &project, Permission::Read).map_err(|err| unavailable_card(err.into()))?;
    if current.member() != who.member() {
        return Err(Error::NotFound.into());
    }
    Ok(Json(document))
}

async fn request_card(
    State(app): State<App>,
    Path((project, request)): Path<(String, String)>,
    headers: HeaderMap,
) -> std::result::Result<Json<Card>, ApiError> {
    let who = authorize_help(&app, &headers, &project, Permission::Read, "card_request", None)
        .map_err(unavailable_card)?;
    let member = who.member().ok_or(Error::NotFound)?;
    request_id(Some(&request))?;
    let card = {
        let db = app.0.database.lock()?;
        let work: Option<String> = db.query_row(
            "SELECT work_id FROM card_requests WHERE project_id=?1 AND member=?2 AND request_id=?3",
            params![project, member, request], |row| row.get(0),
        ).optional()?.ok_or(Error::NotFound)?;
        let work = work.ok_or(Error::Conflict)?;
        lookup(&app, &db, &project, &work)?.filter(|card| card.details.work_id == work && card.from_member == member)
            .ok_or(Error::NotFound)?
    };
    if !card.visible(&app, &project) {
        return Err(Error::NotFound.into());
    }
    let current = app.project(&headers, &project, Permission::Read).map_err(|err| unavailable_card(err.into()))?;
    if current.member() != Some(member) {
        return Err(Error::NotFound.into());
    }
    Ok(Json(card))
}

async fn board_rows(app: App, project: String, cards: Vec<Card>, merged_ids: Option<BTreeSet<String>>) -> Result<Vec<BoardCard>> {
    let rows = {
        let db = app.0.database.lock()?;
        let mut said = db.prepare(
            "SELECT text,created_at FROM chat_messages AS m WHERE project_id=?1 AND thread_id=?2 AND author=?3 AND kind='member'
            AND id>(SELECT min(id) FROM chat_messages WHERE project_id=?1 AND thread_id=?2)
            AND NOT EXISTS(SELECT 1 FROM card_posts p WHERE p.project_id=?1 AND p.thread_id=?2
                AND p.message_id=m.id AND (p.work_id<>?4 OR p.kind='followup')) ORDER BY id DESC LIMIT 1",
        )?;
        let mut reviewed = db.prepare(
            "SELECT reviewer,head_sha,verdict,report,created_at FROM card_reviews WHERE project_id=?1 AND work_id=?2
            ORDER BY created_at DESC, rowid DESC LIMIT 1",
        )?;
        let mut rows = Vec::with_capacity(cards.len());
        for card in cards {
            let progress = said
                .query_row(params![project, card.thread_id, card.details.to_member, card.details.work_id], |row| {
                    Ok(Progress { text: row.get(0)?, at: row.get(1)? })
                })
                .optional()?;
            let review = reviewed
                .query_row(params![project, card.details.work_id], |row| {
                    Ok(LatestReview {
                        reviewer: row.get(0)?,
                        head_sha: row.get(1)?,
                        verdict: row.get(2)?,
                        text: row.get(3)?,
                        at: row.get(4)?,
                    })
                })
                .optional()?;
            rows.push((card, progress, review));
        }
        rows
    };
    // 非原生任务板可能要单独读 Git，仍放到阻塞线程里。
    let cards = tokio::task::spawn_blocking(move || {
        let tasks = app.0.tasks.clone();
        // 话里的私密内容随时可能加进拦截名单：看板上照聊天的办法替换掉。
        let screened = |text: String| if app.safe(Some(&project), &text).is_ok() { text } else { "[内容已拦截]".into() };
        rows.into_iter()
            .filter(|(card, _, _)| card.visible(&app, &project))
            .map(|(card, progress, review)| {
                let merged = || match &merged_ids {
                    Some(ids) => ids.contains(&card.details.work_id),
                    None => tasks.as_ref().is_some_and(|t| t.merged(&project, &card.details.work_id)),
                };
                let stage = match card.status {
                    CardStatus::Offered => "open",
                    CardStatus::Accepted => "doing",
                    CardStatus::Returned if merged() => "merged",
                    CardStatus::Returned => "verify",
                };
                let progress = progress.map(|said| Progress { text: screened(said.text), ..said });
                let review = review.map(|seen| LatestReview { text: screened(seen.text), ..seen });
                BoardCard { card, stage, progress, review }
            })
            .collect::<Vec<_>>()
    })
    .await
    .map_err(|_| Error::Unavailable)?;
    Ok(cards)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewReview {
    head_sha: String,
    verdict: String,
    report: String,
}

fn git_hash(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// 审查人对卡当前交回的提交下结论：结论记进任务板的证据，报告进卡的话题，出卡人和接卡人都收到提醒。
async fn review(
    State(app): State<App>,
    Path((project, work_id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> std::result::Result<Json<Value>, ApiError> {
    write_intent(&headers)?;
    let who = authorize_help(&app, &headers, &project, Permission::Write, "review", Some(&work_id))?;
    let reviewer = who.member().ok_or(Error::Forbidden)?.to_owned();
    let NewReview { head_sha, verdict, report } = decode(payload)?;
    if !git_hash(&head_sha) || !matches!(verdict.as_str(), "pass" | "fail") {
        return Err(Error::Invalid.into());
    }
    check_privacy(&app, &project, &reviewer, Some(&work_id), "review", checked_text(&app, &project, &report, 8_000))?;
    let card = card_of(&app, &project, &work_id)?;
    let tasks = app.0.tasks.clone().ok_or(Error::Unavailable)?;
    let (decision, confirmed) = check_help_guard(&app, &who, &headers, &project, &reviewer, &work_id, "review")?;
    let is_link = matches!(who, Identity::Link(_));
    {
        let report_sha256 = digest(&report);
        let (project, reviewer, work_id, head_sha, verdict) =
            (project.clone(), reviewer.clone(), work_id.clone(), head_sha.clone(), verdict.clone());
        tokio::task::spawn_blocking(move || {
            tasks.review(&project, &reviewer, &work_id, &head_sha, &verdict, &report_sha256, is_link)
        })
        .await
        .map_err(|_| Error::Unavailable)??;
    }
    {
        let mut db = app.0.database.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT OR REPLACE INTO card_reviews(project_id,work_id,reviewer,head_sha,verdict,report,created_at)
            VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![project, work_id, reviewer, head_sha, verdict, report, now_sql()],
        )?;
        // 同一个提交、同一个结论，话题里只说一次。
        let request = format!("review-{}-{verdict}", &head_sha[..16]);
        let said = tx
            .query_row(
                "SELECT 1 FROM chat_messages WHERE project_id=?1 AND thread_id=?2 AND author=?3 AND request_id=?4",
                params![project, card.thread_id, reviewer, request],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        if !said {
            let word = if verdict == "pass" { "通过" } else { "要改" };
            append(&tx, &project, card.thread_id, "member", &reviewer, &format!("审查：{word}\n\n{report}"), Some(&request))?;
            tell_project(&app, &tx, &project, LinkKind::ChatUpdated, &card.thread_id.to_string())?;
        }
        enqueue(&tx, &project, &card.from_member, LinkKind::HelpReviewed, &work_id)?;
        if card.details.to_member != card.from_member {
            enqueue(&tx, &project, &card.details.to_member, LinkKind::HelpReviewed, &work_id)?;
        }
        tx.commit()?;
    }
    app.0.link_changed.send_replace(());
    audit_help_allowed(&app, &project, &reviewer, &work_id, "review", decision, confirmed);
    Ok(Json(json!({"ok": true, "work_id": work_id, "verdict": verdict, "head_sha": head_sha})))
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum NoteKind {
    Progress,
    Summary,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewNote {
    kind: NoteKind,
    text: String,
    request_id: String,
}

/// 接卡人（他的智能体）报进展、写说明：进卡的话题，出卡人收到提醒。同一个请求号只记一次。
async fn note(
    State(app): State<App>,
    Path((project, work_id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> std::result::Result<(StatusCode, Json<Value>), ApiError> {
    write_intent(&headers)?;
    let who = authorize_help(&app, &headers, &project, Permission::Write, "note", Some(&work_id))?;
    let member = who.member().ok_or(Error::Forbidden)?.to_owned();
    let input: NewNote = decode(payload)?;
    let request = request_id(Some(&input.request_id))?.ok_or(Error::Invalid)?;
    check_privacy(&app, &project, &member, Some(&work_id), "note", checked_text(&app, &project, &input.text, 2_000))?;
    let card = card_of(&app, &project, &work_id)?;
    if card.details.to_member != member {
        return Err(Error::Forbidden.into());
    }
    let (decision, confirmed) = check_help_guard(&app, &who, &headers, &project, &member, &work_id, "note")?;
    let kind = match input.kind {
        NoteKind::Progress => "progress",
        NoteKind::Summary => "summary",
    };
    let (message_id, source_id, created) = {
        let mut db = app.0.database.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if app.project(&headers, &project, Permission::Write)?.member() != Some(&member) {
            return Err(Error::Forbidden.into());
        }
        crate::execution::check_writer(&tx, &app, &headers, &project, &work_id, &member)?;
        let post = crate::discussion::Post {
            author: &member, request: &request, kind, text: input.text.trim(), target: None,
        };
        let found = post.write(&app, &tx, &project, &card)?;
        if found.2 && card.from_member != member {
            enqueue(&tx, &project, &card.from_member, LinkKind::HelpProgress, &work_id)?;
        }
        tx.commit()?;
        found
    };
    if created {
        app.0.link_changed.send_replace(());
    }
    audit_help_allowed(&app, &project, &member, &work_id, "note", decision, confirmed);
    Ok((StatusCode::CREATED, Json(json!({"ok": true, "message_id": message_id, "source_id":source_id}))))
}

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/v1/projects/{project}/cards", get(board).post(create))
        .route("/v1/projects/{project}/cards/{work_id}", get(fetch))
        .route("/v1/projects/{project}/card-requests/{request_id}", get(request_card))
        .route("/v1/projects/{project}/cards/{work_id}/review", post(review))
        .route("/v1/projects/{project}/cards/{work_id}/notes", post(note).get(crate::discussion::note_receipt))
        .route("/v1/projects/{project}/card-decisions", get(crate::discussion::decisions))
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    };

    use axum::{body::Body, http::Request};
    use http_body_util::BodyExt;
    use serde_json::json;
    use tower::ServiceExt;

    use super::*;

    /// 出过的卡：work_id、审查人。
    type Made = (String, Option<String>);
    /// 交来的审查：work_id、审查人、提交、结论、报告摘要。
    type Reviewed = (String, String, String, String, String);

    /// 假的任务板：记下出卡时给的审查人和交来的审查。当前交回的提交总是 `HEAD`。
    #[derive(Default)]
    struct FakeTasks {
        made: AtomicU32,
        rolled_back: AtomicU32,
        batch: Mutex<Option<BTreeSet<String>>>,
        cards: Mutex<Vec<Made>>,
        strict: Mutex<Vec<String>>,
        reviews: Mutex<Vec<Reviewed>>,
        review_links: Mutex<Vec<bool>>,
    }

    const HEAD: &str = "2222222222222222222222222222222222222222";

    impl TaskFactory for FakeTasks {
        fn card_task(&self, _: &rusqlite::Connection, scope: &crate::ProofScope<'_>) -> Option<bool> {
            Some(self.cards.lock().unwrap().iter().any(|(work, _)| work == scope.work_id))
        }

        fn create_card(&self, project: &str, issuer: &str, worker: &str, title: &str, command: Option<Vec<String>>,
            reviewer: Option<&str>) -> Result<NewTask> {
            assert_eq!(project, "alpha");
            assert!(!title.is_empty() && title.chars().count() <= 80 && !title.contains('\n'));
            let n = self.made.fetch_add(1, Ordering::SeqCst) + 1;
            let work_id = format!("wk-20261204-0100-{n:04x}");
            // 审查人只能是出卡人，而且不是接卡人自己。
            assert!(reviewer.is_none_or(|member| member == issuer && member != worker));
            self.cards.lock().unwrap().push((work_id.clone(), reviewer.map(str::to_owned)));
            Ok(NewTask {
                branch: format!("handback/{worker}/{work_id}"),
                work_id,
                repo: "demo/alpha".into(),
                base_sha: "1".repeat(40),
                command: command.unwrap_or_else(|| vec!["cargo".into(), "test".into(), "--locked".into()]),
                pending_pod_task: None,
            })
        }

        fn review(&self, _: &str, reviewer: &str, work_id: &str, head_sha: &str, verdict: &str, report_sha256: &str,
            is_link: bool) -> Result<()> {
            let cards = self.cards.lock().unwrap();
            let card = cards.iter().find(|card| card.0 == work_id).ok_or(Error::NotFound)?;
            if is_link && self.strict.lock().unwrap().iter().any(|w| w == work_id) {
                return Err(Error::Forbidden);
            }
            if card.1.as_deref() != Some(reviewer) {
                return Err(Error::Forbidden);
            }
            if head_sha != HEAD {
                return Err(Error::Conflict);
            }
            let mut reviews = self.reviews.lock().unwrap();
            reviews.push((work_id.into(), reviewer.into(), head_sha.into(), verdict.into(), report_sha256.into()));
            self.review_links.lock().unwrap().push(is_link);
            Ok(())
        }

        fn merged(&self, _: &str, work_id: &str) -> bool {
            assert!(self.batch.lock().unwrap().is_none(), "批读后不应逐卡查 Git");
            work_id.ends_with("0001")
        }

        fn merged_work_ids(&self, project: &str) -> Option<BTreeSet<String>> {
            let batch = self.batch.lock().unwrap().clone();
            if batch.is_some() { assert_eq!(project, "alpha"); }
            batch
        }

        fn waiting_reviews(&self, _: &str) -> Vec<(String, Vec<String>)> {
            Vec::new()
        }

        fn rollback_card(&self, _: &str, work_id: &str) {
            self.rolled_back.fetch_add(1, Ordering::SeqCst);
            self.cards.lock().unwrap().retain(|(w, _)| w != work_id);
        }
    }

    const ALICE: &str = concat!("bm_", "card_fixture_alice_member_0123456789ab");
    const ALICE_LINK: &str = concat!("bvl_", "card_fixture_alice_link_0123456789abc");
    const READER: &str = concat!("bm_", "card_fixture_read_only_token_01234567890");
    const BOB: &str = concat!("bm_", "card_fixture_bob_member_0123456789abcd");
    const CAROL: &str = concat!("bm_", "card_fixture_carol_member_0123456789a");
    const BOB_LINK: &str = concat!("bvl_", "card_fixture_bob_link_0123456789abcde");

    fn fixture(tasks: bool) -> App {
        let cfg: crate::AccessConfig = serde_json::from_value(json!({
            "projects": { "alpha": { "public_engineering": true, "repos": ["demo/alpha"] } },
            "grants": { "alice": { "alpha": "write" }, "bob": { "alpha": "write" }, "carol": { "alpha": "write" },
                "reader": { "alpha": "read" } },
            "tokens": [
                { "kind": "member", "member": "alice", "sha256": crate::digest(ALICE) },
                { "kind": "link", "member": "alice", "sha256": crate::digest(ALICE_LINK) },
                { "kind": "member", "member": "bob", "sha256": crate::digest(BOB) },
                { "kind": "member", "member": "carol", "sha256": crate::digest(CAROL) },
                { "kind": "member", "member": "reader", "sha256": crate::digest(READER) },
                { "kind": "link", "member": "bob", "sha256": crate::digest(BOB_LINK) }
            ]
        }))
        .unwrap();
        let app = App::new(crate::Database::memory().unwrap(), cfg, crate::Outbound::default()).unwrap();
        if tasks { app.with_task_factory(Arc::new(FakeTasks::default())).unwrap() } else { app }
    }

    /// 接上假任务板，测试能看它记下了什么。
    fn with_tasks() -> (App, Arc<FakeTasks>) {
        let tasks = Arc::new(FakeTasks::default());
        (fixture(false).with_task_factory(tasks.clone()).unwrap(), tasks)
    }

    fn events(app: &App, member: &str, kind: &str) -> Vec<String> {
        let db = app.0.database.lock().unwrap();
        let mut statement = db
            .prepare("SELECT reference FROM link_events WHERE project_id='alpha' AND member_id=?1 AND kind=?2 ORDER BY seq")
            .unwrap();
        statement.query_map([member, kind], |r| r.get(0)).unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap()
    }

    fn thread(app: &App, thread: i64) -> Vec<(String, String)> {
        let db = app.0.database.lock().unwrap();
        let mut statement = db
            .prepare("SELECT author,text FROM chat_messages WHERE project_id='alpha' AND thread_id=?1 ORDER BY id")
            .unwrap();
        statement.query_map([thread], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap()
    }

    async fn card_on_board(app: &App, work_id: &str) -> Value {
        let (code, board) = send(app, "GET", "/v1/projects/alpha/cards", ALICE, None).await;
        assert_eq!(code, 200, "{board}");
        board.as_array().unwrap().iter().find(|card| card["work_id"] == work_id).cloned().unwrap()
    }

    async fn send(app: &App, method: &str, uri: &str, token: &str, payload: Option<Value>) -> (u16, Value) {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header("authorization", format!("Bearer {token}"))
            .header("x-bridge", "1")
            .header("content-type", "application/json");
        let body = payload.map_or_else(Body::empty, |v| Body::from(v.to_string()));
        let resp = crate::router(app.clone()).oneshot(req.body(body).unwrap()).await.unwrap();
        let code = resp.status().as_u16();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (code, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    #[tokio::test]
    async fn stale_reply_checks_member_before_recording_a_guard_decision() {
        use crate::guard::{Surface, Verdict, insert_audit_event};
        let app = fixture(false);
        let root = "/v1/projects/alpha/threads";
        let thread = json!({"title":"核对讨论","request_id":"member-check"});
        assert_eq!(send(&app, "POST", root, BOB, Some(thread)).await.0, 201);
        let path = &format!("{root}/1/messages");
        let now = crate::now_sql();
        {
            let db = app.0.database.lock().unwrap();
            for n in 0..16 {
                insert_audit_event(&db, now - 7200 + n * 300, None, "alpha", "bob",
                    Surface::Mcp, "recall_read", "", &[], Verdict::Allow, "bytes=16384").unwrap();
            }
        }
        let audit = || app.0.database.lock().unwrap().query_row(
            "SELECT count(*) FROM call_audit WHERE actor='bob' AND action='chat_new_message'",
            [], |r| r.get::<_, i64>(0)).unwrap();
        let before = audit();
        let reply = |who| Some(json!({"expected_member":who,"request_id":"message-1","text":"核实"}));
        assert_eq!(send(&app, "POST", path, BOB, reply("alice")).await.0, 403);
        assert_eq!(audit(), before);
        assert_eq!(send(&app, "POST", path, BOB, reply("bob")).await.0, 409);
        assert_eq!(audit(), before+1);
    }

    fn stages(board: &Value) -> Vec<(String, String)> {
        board
            .as_array()
            .unwrap()
            .iter()
            .map(|c| (c["work_id"].as_str().unwrap().to_owned(), c["stage"].as_str().unwrap().to_owned()))
            .collect()
    }

    #[tokio::test]
    async fn board_pages_keep_older_unmerged_returns_and_accepted_cards() {
        let (app, tasks) = with_tasks();
        let work = |i: usize| format!("wk-20261204-0100-{i:04x}");
        let proof = json!({"base_sha":"1".repeat(40),"head_sha":HEAD,"test_exit_code":0,
            "diff_stat":[{"path":"src/a.rs","insertions":1,"deletions":0}],"review":"pass","summary":"done"}).to_string();
        app.0.database.lock().unwrap().execute(
            "INSERT INTO chat_threads(project_id,id,title,created_by,request_id,created_at)
            VALUES ('alpha',1,'work','alice','thread',1)", []).unwrap();
        for n in 1..=201 {
            let id = work(n);
            let details = json!({"work_id":id,"repo":"demo/alpha","branch":format!("handback/bob/{id}"),
                "goal":"work","prompt":"test","criteria":["true"],"to_member":"bob"}).to_string();
            let status = if n == 2 { "accepted" } else { "returned" };
            app.0.database.lock().unwrap().execute(
                "INSERT INTO help_cards(project_id,work_id,thread_id,from_member,to_member,details,status,proof,created_at)
                VALUES ('alpha',?1,1,'alice','bob',?2,?3,?4,?5)",
                params![id, details, status, (n != 2).then_some(&proof), n as i64]).unwrap();
            if !matches!(n, 100 | 101 | 200 | 201) { continue; }
            *tasks.batch.lock().unwrap() = Some((3..=n).map(work).collect());
            let (code, board) = send(&app, "GET", "/v1/projects/alpha/cards", ALICE, None).await;
            assert_eq!(code, 200);
            let expected: Vec<_> = [2, 1].into_iter().chain((3..=n).rev()).take(200)
                .map(|i| (work(i), match i { 1 => "verify", 2 => "doing", _ => "merged" }.to_owned())).collect();
            assert_eq!(stages(&board), expected);
            if n == 201 {
                let (code, tail) = send(&app, "GET", "/v1/projects/alpha/cards?offset=200", ALICE, None).await;
                assert_eq!(code, 200);
                assert_eq!(stages(&tail["items"]), vec![(work(3), "merged".to_owned())]);
                assert_eq!(tail["complete"], true);
            }
        }
    }

    #[tokio::test]
    async fn one_sentence_cards_lock_a_task_open_a_thread_and_reach_the_worker() {
        let (app, tasks) = with_tasks();
        let goal = "把导出按钮挪到右上角\n细节见话题";
        let (code, own) =
            send(&app, "POST", "/v1/projects/alpha/cards", ALICE, Some(json!({"goal": format!("  {goal} ")}))).await;
        assert_eq!(code, 201, "{own}");
        assert_eq!(own["status"], "accepted");
        assert_eq!((own["from_member"].as_str(), own["to_member"].as_str()), (Some("alice"), Some("alice")));
        assert_eq!((own["goal"].as_str(), own["prompt"].as_str()), (Some(goal), Some(goal)));
        assert_eq!(own["criteria"], json!(["cargo", "test", "--locked"]));
        let own_id = own["work_id"].as_str().unwrap().to_owned();
        assert_eq!(own["branch"], format!("handback/alice/{own_id}"));

        let (code, given) = send(&app, "POST", "/v1/projects/alpha/cards", ALICE,
            Some(json!({"goal":"修一下登录页","to_member":"bob","command":["make","check"]}))).await;
        assert_eq!(code, 201, "{given}");
        assert_eq!(given["status"], "offered");
        assert_eq!(given["criteria"], json!(["make", "check"]));
        let given_id = given["work_id"].as_str().unwrap().to_owned();
        // 自己的卡是轻档、没有审查人；给别人的卡是标准档，出卡人审。
        let made = tasks.cards.lock().unwrap().clone();
        assert_eq!(made, vec![(own_id.clone(), None), (given_id.clone(), Some("alice".to_owned()))]);
        {
            let db = app.0.database.lock().unwrap();
            let mut statement =
                db.prepare("SELECT member_id,kind,reference FROM link_events WHERE project_id='alpha'").unwrap();
            let events = statement
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap();
            assert!(events.contains(&("alice".into(), "help-accepted".into(), own_id.clone())), "{events:?}");
            assert!(events.contains(&("bob".into(), "help-offered".into(), given_id.clone())), "{events:?}");
            let thread = own["thread_id"].as_i64().unwrap();
            let first: (String, String) = db
                .query_row(
                    "SELECT author,text FROM chat_messages WHERE project_id='alpha' AND thread_id=?1 ORDER BY id LIMIT 1",
                    [thread],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(first, ("alice".into(), goal.into()));
            let title: String = db
                .query_row("SELECT title FROM chat_threads WHERE project_id='alpha' AND id=?1", [thread], |r| r.get(0))
                .unwrap();
            assert_eq!(title, "把导出按钮挪到右上角");
        }

        // 不能派给没有写权限的人；目标不能是空的；不认识的字段拒收。
        let post = |payload: Value| send(&app, "POST", "/v1/projects/alpha/cards", ALICE, Some(payload));
        assert_eq!(post(json!({"goal":"x","to_member":"reader"})).await.0, 403);
        assert_eq!(post(json!({"goal":"x","to_member":"Bad Name"})).await.0, 403);
        assert_eq!(post(json!({"goal":"   "})).await.0, 400);
        assert_eq!(post(json!({"goal":"x","level":"strict"})).await.0, 400);

        // 看板：给 bob 的待接、自己的在做；bob 接了就在做。
        let (code, board) = send(&app, "GET", "/v1/projects/alpha/cards", BOB, None).await;
        assert_eq!(code, 200, "{board}");
        assert_eq!(stages(&board), vec![(given_id.clone(), "open".into()), (own_id.clone(), "doing".into())]);
        assert_eq!(send(&app, "POST", &format!("/v1/projects/alpha/help/{given_id}/accept"), BOB, None).await.0, 200);
        let (_, board) = send(&app, "GET", "/v1/projects/alpha/cards", ALICE, None).await;
        assert_eq!(stages(&board), vec![(given_id.clone(), "doing".into()), (own_id.clone(), "doing".into())]);

        // 交回之后待验收；宿主合并过的算已合并。
        let proof = json!({"base_sha":"1".repeat(40),"head_sha":"2".repeat(40),"test_exit_code":0,
            "diff_stat":[{"path":"src/a.rs","insertions":1,"deletions":0}],"review":"pass","summary":"done"}).to_string();
        app.0.database.lock().unwrap()
            .execute("UPDATE help_cards SET status='returned',proof=?1 WHERE project_id='alpha'", [proof])
            .unwrap();
        let (_, board) = send(&app, "GET", "/v1/projects/alpha/cards", ALICE, None).await;
        assert_eq!(stages(&board), vec![(given_id, "verify".into()), (own_id, "merged".into())]);
    }

    #[tokio::test]
    async fn shared_work_cases_preserve_project_and_thread_identity() {
        let cases: Vec<Value> = serde_json::from_str(include_str!("../../../desktop/scripts/work-cases.json")).unwrap();
        let cfg: crate::AccessConfig = serde_json::from_value(json!({
            "projects":{"alpha":{"public_engineering":true,"repos":["alpha"]},
                        "beta":{"public_engineering":true,"repos":["beta"]},
                        "gamma":{"public_engineering":true,"repos":["gamma"]}},
            "grants":{"alice":{"alpha":"write","beta":"write","gamma":"write"},"bob":{"alpha":"write"}},
            "tokens":[{"kind":"link","member":"alice","sha256":crate::digest(ALICE_LINK)},
                      {"kind":"member","member":"bob","sha256":crate::digest(BOB)}]
        })).unwrap();
        let tasks = Arc::new(FakeTasks::default());
        let app = App::new(crate::Database::memory().unwrap(), cfg, crate::Outbound::default()).unwrap()
            .with_task_factory(tasks.clone()).unwrap();
        {
            let db = app.0.database.lock().unwrap();
            for row in &cases {
                let project = row["project_id"].as_str().unwrap();
                let thread = row["thread_id"].as_i64().unwrap();
                db.execute("INSERT INTO chat_threads VALUES (?1,?2,'T','alice',?3,1)",
                    params![project,thread,row["case"].as_str()]).unwrap();
                let Some(work) = row["work_id"].as_str() else { continue };
                let details = json!({"work_id":work,"repo":row["repo"],"branch":row["branch"],"goal":row["goal"],
                    "prompt":row["goal"],"criteria":row["criteria"],"to_member":row["to_member"]});
                db.execute("INSERT INTO help_cards VALUES (?1,?2,?3,?4,?5,?6,?7,NULL,1)",
                    params![project,work,thread,row["from_member"].as_str(),row["to_member"].as_str(),
                        details.to_string(),row["status"].as_str()]).unwrap();
                if let Some(req) = row["request_id"].as_str() {
                    tasks.cards.lock().unwrap().push((work.to_owned(), None));
                    db.execute("INSERT INTO card_requests(project_id,member,request_id,work_id,created_at)
                        VALUES (?1,'alice',?2,?3,1)", params![project,req,work]).unwrap();
                }
            }
        }
        for row in &cases {
            let path = format!("/v1/projects/{}", row["project_id"].as_str().unwrap());
            let Some(work) = row["work_id"].as_str() else {
                let (_, board) = send(&app, "GET", &format!("{path}/cards"), ALICE_LINK, None).await;
                assert!(board.as_array().unwrap().iter().all(|r| r["thread_id"] != row["thread_id"]));
                continue;
            };
            let (code, card) = send(&app, "GET", &format!("{path}/cards/{work}"), ALICE_LINK, None).await;
            assert_eq!(code, 200, "{row}");
            for key in ["work_id", "thread_id", "repo", "from_member", "to_member", "status", "task"] {
                assert_eq!(card[key], row[key], "{key} {row}");
            }
            if let Some(request) = row["request_id"].as_str() {
                let (_, found) = send(&app, "GET", &format!("{path}/card-requests/{request}"), ALICE_LINK, None).await;
                assert_eq!(found["work_id"], work);
            }
            if row["project_id"] == "beta" {
                assert_eq!(send(&app, "GET", &format!("{path}/cards/{work}"), BOB, None).await.0, 404);
            }
        }
    }

    #[tokio::test]
    async fn find_old_work_and_page_past_both_default_windows() {
        let app = fixture(true);
        let first = "/v1/projects/alpha/cards";
        let inbox = "/v1/projects/alpha/help";
        let work = |n: i32| format!("wk-20261204-0100-{n:04x}");
        {
            let mut db = app.0.database.lock().unwrap();
            let tx = db.transaction().unwrap();
            for n in 1..=201 {
                let id = work(n);
                let details = json!({"work_id":id,"repo":"demo/alpha","branch":format!("handback/bob/{id}"),
                    "goal":format!("任务 {n}"),"prompt":"修正日期","criteria":["check"],"to_member":"bob"});
                tx.execute("INSERT INTO chat_threads VALUES ('alpha',?1,'任务','alice',?2,?1)", params![n,id]).unwrap();
                tx.execute("INSERT INTO help_cards VALUES ('alpha',?1,?2,'alice','bob',?3,'offered',NULL,?2)",
                    params![id,n,details.to_string()]).unwrap();
            }
            let proof = json!({"base_sha":"1".repeat(40),"head_sha":HEAD,"test_exit_code":0,
                "diff_stat":[{"path":"src/a.rs","insertions":1,"deletions":0}],"review":"pass","summary":"ok"});
            tx.execute("UPDATE help_cards SET status='returned',proof=?1 WHERE thread_id=2", [proof.to_string()]).unwrap();
            tx.execute("INSERT INTO card_reviews VALUES ('alpha',?1,'alice',?2,'pass','已复核',5)", params![work(2),HEAD]).unwrap();
            tx.commit().unwrap();
        }
        for (route, limit) in [(inbox, 100), (first, 200)] {
            let (code, rows) = send(&app, "GET", route, ALICE_LINK, None).await;
            assert_eq!(code, 200);
            assert_eq!(rows.as_array().unwrap().len(), limit);
            assert!(rows.as_array().unwrap().iter().all(|r| r["work_id"] != work(1)));
            let mut seen = BTreeSet::new();
            let mut offset = 0;
            loop {
                let (code, page) = send(&app, "GET", &format!("{route}?offset={offset}"), ALICE_LINK, None).await;
                assert_eq!(code, 200);
                assert_eq!(page["limit"], limit);
                assert_eq!(page["offset"], offset);
                for row in page["items"].as_array().unwrap() {
                    assert!(seen.insert(row["work_id"].as_str().unwrap().to_owned()));
                }
                if seen.len() == 201 {
                    assert_eq!(page["complete"], true);
                    assert_eq!(page["next_offset"], Value::Null);
                    break;
                }
                offset += limit;
                assert_eq!(page["complete"], false);
                assert_eq!(page["next_offset"], offset);
            }
            assert!(seen.contains(&work(1)));
            assert_eq!(send(&app, "GET", &format!("{route}?offset=-1"), ALICE, None).await.0, 400);
        }
        for position in [100, 101, 200, 201] {
            let id = work(202 - position);
            let (code, card) = send(&app, "GET", &format!("{first}/{id}"), BOB_LINK, None).await;
            assert_eq!(code, 200);
            assert_eq!(card["work_id"], id);
            if position == 200 {
                assert_eq!(card["stage"], "verify");
                assert_eq!(card["review"]["text"], "已复核");
            }
        }
        let absent = send(&app, "GET", &format!("{first}/{}", work(202)), ALICE, None).await;
        assert_eq!(absent.0, 404);
        assert_eq!(send(&app, "GET", &format!("/v1/projects/other/cards/{}", work(1)), ALICE, None).await, absent);
        assert_eq!(send(&app, "GET", inbox, CAROL, None).await.1, json!([]));
    }

    #[tokio::test]
    async fn recover_the_issuers_request_and_reject_changed_input() {
        let (app, tasks) = with_tasks();
        let uri = "/v1/projects/alpha/cards";
        let request = "/v1/projects/alpha/card-requests/reconnect-01";
        let body = json!({"goal":"修复导出日期","to_member":"bob","request_id":"reconnect-01"});
        let (code, original) = send(&app, "POST", uri, ALICE_LINK, Some(body.clone())).await;
        assert_eq!(code, 201);
        let recovered = send(&app, "GET", request, ALICE, None).await;
        assert_eq!(recovered, (200, original.clone()));
        let missing = send(&app, "GET", request, BOB, None).await;
        assert_eq!(missing.0, 404);
        assert_eq!(send(&app, "GET", &request.replace("alpha", "other"), ALICE, None).await, missing);
        for (key, value) in [("goal",json!("换目标")),("to_member",json!("alice")),
            ("prompt",json!("改了指令")),("command",json!(["cargo","test","--locked"]))] {
            let mut changed = body.clone();
            changed[key] = value;
            assert_eq!(send(&app, "POST", uri, ALICE, Some(changed)).await.0, 409, "{key}");
        }
        assert_eq!(send(&app, "POST", uri, ALICE, Some(body)).await, recovered);
        assert_eq!(tasks.made.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_request_number_makes_card_creation_safe_to_retry() {
        let app = fixture(true);
        let post = |payload: Value| send(&app, "POST", "/v1/projects/alpha/cards", ALICE, Some(payload));
        let (code, first) = post(json!({"goal":"补上导出测试","request_id":"req-0001-abcd"})).await;
        assert_eq!(code, 201, "{first}");
        // 同一个号再来：原样返回第一张，不再出卡。
        let (code, again) = post(json!({"goal":"补上导出测试","request_id":"req-0001-abcd"})).await;
        assert_eq!((code, &again["work_id"]), (200, &first["work_id"]), "{again}");
        // 别人用同一个号，是别人的卡。
        let (code, bob) =
            send(&app, "POST", "/v1/projects/alpha/cards", BOB, Some(json!({"goal":"x","request_id":"req-0001-abcd"}))).await;
        assert_eq!(code, 201, "{bob}");
        assert_ne!(bob["work_id"], first["work_id"]);
        // 号的格式不对拒收；出卡失败放掉号，修好再用同一个号能出。
        assert_eq!(post(json!({"goal":"x","request_id":"short"})).await.0, 400);
        assert_eq!(post(json!({"goal":"x","request_id":"has space 0001"})).await.0, 400);
        assert_eq!(post(json!({"goal":"x","to_member":"reader","request_id":"req-0002-abcd"})).await.0, 403);
        assert_eq!(post(json!({"goal":"x","request_id":"req-0002-abcd"})).await.0, 201);
        // 正在出的号（租约未过期、还没有卡）回冲突，让客户端稍后再试。
        app.0.database.lock().unwrap()
            .execute(
                "INSERT INTO card_requests(project_id,member,request_id,created_at) VALUES ('alpha','alice','req-0003-abcd',?1)",
                params![now_sql()],
            )
            .unwrap();
        assert_eq!(post(json!({"goal":"x","request_id":"req-0003-abcd"})).await.0, 409);
        let (_, board) = send(&app, "GET", "/v1/projects/alpha/cards", ALICE, None).await;
        assert_eq!(board.as_array().unwrap().len(), 3, "{board}");
    }

    #[tokio::test]
    async fn cards_need_a_host_task_board() {
        let app = fixture(false);
        assert_eq!(send(&app, "POST", "/v1/projects/alpha/cards", ALICE, Some(json!({"goal":"x"}))).await.0, 503);
        let (code, board) = send(&app, "GET", "/v1/projects/alpha/cards", ALICE, None).await;
        assert_eq!((code, board), (200, json!([])));
    }

    #[tokio::test]
    async fn the_issuer_reviews_a_card_for_someone_else_into_its_thread_and_board() {
        let (app, tasks) = with_tasks();
        let (code, card) =
            send(&app, "POST", "/v1/projects/alpha/cards", ALICE, Some(json!({"goal":"修一下登录页","to_member":"bob"}))).await;
        assert_eq!(code, 201, "{card}");
        let work = card["work_id"].as_str().unwrap().to_owned();
        let thread_id = card["thread_id"].as_i64().unwrap();
        let uri = format!("/v1/projects/alpha/cards/{work}/review");
        let report = "看过了：改动只在登录页，测试也补了。";
        let body = |head: &str, verdict: &str, report: &str| json!({"head_sha": head, "verdict": verdict, "report": report});
        assert_eq!(card_on_board(&app, &work).await["review"], Value::Null);

        // 格式不对：提交号、结论、空报告、太长的报告、不认识的字段。
        for bad in [body("abc", "pass", report), body(HEAD, "ok", report), body(HEAD, "pass", "  "),
            body(HEAD, "pass", &"长".repeat(2_700)), json!({"head_sha":HEAD,"verdict":"pass","report":report,"score":5})] {
            assert_eq!(send(&app, "POST", &uri, ALICE, Some(bad.clone())).await.0, 400, "{bad}");
        }
        // 不是这张卡的审查人：403；不是当前交回的提交：409；私密内容：403；没有这张卡：404。
        assert_eq!(send(&app, "POST", &uri, CAROL, Some(body(HEAD, "pass", report))).await.0, 403);
        assert_eq!(send(&app, "POST", &uri, BOB, Some(body(HEAD, "pass", report))).await.0, 403);
        assert_eq!(send(&app, "POST", &uri, ALICE, Some(body(&"3".repeat(40), "pass", report))).await.0, 409);
        assert_eq!(send(&app, "POST", &uri, ALICE, Some(body(HEAD, "pass", "附上一段私密日志"))).await.0, 403);
        let missing = "/v1/projects/alpha/cards/wk-20261204-0100-ffff/review";
        assert_eq!(send(&app, "POST", missing, ALICE, Some(body(HEAD, "pass", report))).await.0, 404);
        assert!(tasks.reviews.lock().unwrap().is_empty());
        assert_eq!(thread(&app, thread_id).len(), 1);

        let (code, done) = send(&app, "POST", &uri, ALICE, Some(body(HEAD, "pass", report))).await;
        assert_eq!(code, 200, "{done}");
        assert_eq!(done, json!({"ok": true, "work_id": work, "verdict": "pass", "head_sha": HEAD}));
        // 结论记进任务板：审查人、提交、结论、报告的摘要。
        let recorded = tasks.reviews.lock().unwrap().clone();
        let expected = (work.clone(), "alice".to_owned(), HEAD.to_owned(), "pass".to_owned(), crate::digest(report));
        assert_eq!(recorded, vec![expected]);
        // 看板带上这次审查；话题多一条审查人的话；出卡人、接卡人各收到一条提醒。
        let seen = card_on_board(&app, &work).await;
        assert_eq!(seen["review"]["reviewer"], "alice");
        assert_eq!((&seen["review"]["head_sha"], &seen["review"]["verdict"]), (&json!(HEAD), &json!("pass")));
        assert_eq!((seen["review"]["text"].as_str(), seen["review"]["at"].is_i64()), (Some(report), true));
        assert_eq!((&seen["stage"], &seen["from_member"], &seen["thread_id"]), (&json!("open"), &json!("alice"), &json!(thread_id)));
        let said = thread(&app, thread_id);
        assert_eq!(said.last().unwrap(), &("alice".to_owned(), format!("审查：通过\n\n{report}")));
        assert_eq!(events(&app, "alice", "help-reviewed"), vec![work.clone()]);
        assert_eq!(events(&app, "bob", "help-reviewed"), vec![work.clone()]);

        // 同一个结论再交一次：话题里不重复说。
        assert_eq!(send(&app, "POST", &uri, ALICE, Some(body(HEAD, "pass", report))).await.0, 200);
        assert_eq!(thread(&app, thread_id).len(), said.len());
        // 改成要改：话题多一条，看板显示最新的结论。
        assert_eq!(send(&app, "POST", &uri, ALICE, Some(body(HEAD, "fail", "登录失败的提示还是英文。"))).await.0, 200);
        let said = thread(&app, thread_id);
        assert_eq!(said.last().unwrap(), &("alice".to_owned(), "审查：要改\n\n登录失败的提示还是英文。".to_owned()));
        let seen = card_on_board(&app, &work).await;
        assert_eq!((&seen["review"]["verdict"], &seen["review"]["text"]), (&json!("fail"), &json!("登录失败的提示还是英文。")));
        // 没有 X-Bridge 不收。
        let req = Request::builder().method("POST").uri(&uri).header("authorization", format!("Bearer {ALICE}"))
            .header("content-type", "application/json").body(Body::from(body(HEAD, "pass", report).to_string())).unwrap();
        assert_eq!(crate::router(app.clone()).oneshot(req).await.unwrap().status().as_u16(), 403);
    }

    #[tokio::test]
    async fn the_worker_reports_progress_into_the_card_thread_once_per_request() {
        let (app, _) = with_tasks();
        let (_, card) =
            send(&app, "POST", "/v1/projects/alpha/cards", ALICE, Some(json!({"goal":"修一下登录页","to_member":"bob"}))).await;
        let work = card["work_id"].as_str().unwrap().to_owned();
        let thread_id = card["thread_id"].as_i64().unwrap();
        let uri = format!("/v1/projects/alpha/cards/{work}/notes");
        let note = |kind: &str, text: &str, request: &str| json!({"kind": kind, "text": text, "request_id": request});
        assert_eq!(card_on_board(&app, &work).await["progress"], Value::Null);

        let (code, first) = send(&app, "POST", &uri, BOB, Some(note("progress", " 在改登录页的样式 ", "note-0001-abcd"))).await;
        assert_eq!(code, 201, "{first}");
        assert_eq!(first["ok"], true);
        let message_id = first["message_id"].as_i64().unwrap();
        assert_eq!(thread(&app, thread_id).last().unwrap(), &("bob".to_owned(), "进展：在改登录页的样式".to_owned()));
        // 同一个请求号再来：原样返回，不重复记；文字不同是冲突。
        let (code, again) = send(&app, "POST", &uri, BOB, Some(note("progress", " 在改登录页的样式 ", "note-0001-abcd"))).await;
        assert_eq!((code, again["message_id"].as_i64()), (201, Some(message_id)));
        assert_eq!(send(&app, "POST", &uri, BOB, Some(note("progress", "换了说法", "note-0001-abcd"))).await.0, 409);
        assert_eq!(thread(&app, thread_id).len(), 2);
        // 只有接卡人能报；格式不对 400；私密内容 403。
        assert_eq!(send(&app, "POST", &uri, ALICE, Some(note("progress", "x", "note-0002-abcd"))).await.0, 403);
        assert_eq!(send(&app, "POST", &uri, CAROL, Some(note("progress", "x", "note-0002-abcd"))).await.0, 403);
        for bad in [note("done", "x", "note-0002-abcd"), note("progress", " ", "note-0002-abcd"),
            note("progress", &"a".repeat(2_001), "note-0002-abcd"), note("progress", "x", "short"),
            json!({"kind":"progress","text":"x","request_id":"note-0002-abcd","at":1})] {
            assert_eq!(send(&app, "POST", &uri, BOB, Some(bad.clone())).await.0, 400, "{bad}");
        }
        assert_eq!(send(&app, "POST", &uri, BOB, Some(note("progress", "贴一段聊天记录", "note-0002-abcd"))).await.0, 403);
        // 说明也进话题；看板上是接卡人最新的一句。
        let (code, _) = send(&app, "POST", &uri, BOB, Some(note("summary", "按钮挪好了，补了两条测试。", "note-0003-abcd"))).await;
        assert_eq!(code, 201);
        let progress = card_on_board(&app, &work).await["progress"].clone();
        assert_eq!((progress["text"].as_str(), progress["at"].is_i64()), (Some("说明：按钮挪好了，补了两条测试。"), true));
        // 出卡人每条新的话收到一次提醒；接卡人自己不收。
        assert_eq!(events(&app, "alice", "help-progress"), vec![work.clone(), work.clone()]);
        assert!(events(&app, "bob", "help-progress").is_empty());

        // 自己的卡：话题第一条是自己写的目标，不算进展；自己报的进展不提醒自己。
        let (_, own) = send(&app, "POST", "/v1/projects/alpha/cards", ALICE, Some(json!({"goal":"补上导出测试"}))).await;
        let own_id = own["work_id"].as_str().unwrap().to_owned();
        assert_eq!(card_on_board(&app, &own_id).await["progress"], Value::Null);
        let own_notes = format!("/v1/projects/alpha/cards/{own_id}/notes");
        assert_eq!(send(&app, "POST", &own_notes, ALICE, Some(note("progress", "写了一半", "note-0004-abcd"))).await.0, 201);
        assert_eq!(card_on_board(&app, &own_id).await["progress"]["text"], "进展：写了一半");
        assert_eq!(events(&app, "alice", "help-progress").len(), 2);
    }

    #[tokio::test]
    async fn note_receipts_require_the_author_card_and_persisted_message_link() {
        let app = fixture(true);
        let (_,card) = send(&app,"POST","/v1/projects/alpha/cards",ALICE,
            Some(json!({"goal":"查回进展","to_member":"bob"}))).await;
        let work = card["work_id"].as_str().unwrap();
        let id = card["thread_id"].as_i64().unwrap();
        let route = format!("/v1/projects/alpha/cards/{work}/notes");
        let lookup = format!("{route}?request_id=check-note-1");
        assert_eq!(send(&app,"GET",&lookup,BOB_LINK,None).await.0,404);
        let note = json!({"kind":"summary","request_id":"check-note-1","text":" 今天补了两项 "});
        let (code,posted) = send(&app,"POST",&route,BOB_LINK,Some(note.clone())).await;
        assert_eq!(code,201,"{posted}");
        let (code,receipt) = send(&app,"GET",&lookup,BOB,None).await;
        assert_eq!(code,200,"{receipt}");
        assert_eq!(receipt["message_id"],posted["message_id"]);
        assert_eq!(receipt["source_id"],posted["source_id"]);
        assert_eq!(receipt["text_sha256"],digest("今天补了两项"));
        assert_eq!((receipt["project_id"].as_str(),receipt["thread_id"].as_i64()),(Some("alpha"),Some(id)));
        assert_eq!((receipt["author"].as_str(),receipt["kind"].as_str()),(Some("bob"),Some("summary")));
        assert!(receipt["at"].is_i64() && receipt["round"].is_null());
        assert!(!receipt.to_string().contains("今天补了两项"));
        assert_eq!(send(&app,"GET",&lookup,BOB_LINK,None).await.1,receipt);
        assert_eq!(send(&app,"GET",&lookup,ALICE,None).await.0,404);
        assert_eq!(send(&app,"GET",&format!("{lookup}&request_id=check-note-1"),BOB,None).await.0,400);
        let mut other = note.clone();
        other["kind"] = json!("progress");
        assert_eq!(send(&app,"POST",&route,BOB,Some(other)).await.0,409);
        for _ in 0..10 {
            assert_eq!(send(&app,"POST",&route,BOB,Some(note.clone())).await.1,posted);
        }
        assert_eq!(events(&app,"alice","help-progress"),vec![work.to_owned()]);
        // 旧消息碰巧说了同一句话也不能挪用，尤其是同一话题上的另一张卡。
        crate::chat::post_member_message(&app,"alpha",id,"bob","说明：今天补了两项",Some("check-note-2")).unwrap();
        let mut old = note.clone();
        old["request_id"] = json!("check-note-2");
        assert_eq!(send(&app,"POST",&route,BOB,Some(old)).await.0,409);
        assert_eq!(send(&app,"GET",&lookup.replace("check-note-1","check-note-2"),BOB,None).await.0,404);
        app.0.database.lock().unwrap().execute("UPDATE chat_messages SET text='说明：新说法'
            WHERE project_id='alpha' AND thread_id=?1 AND request_id='check-note-1'",[id]).unwrap();
        assert_eq!(send(&app,"GET",&lookup,BOB,None).await.0,404);
        assert_eq!(send(&app,"POST",&route,BOB,Some(note.clone())).await.0,409);
        // 跨项目查回不泄露存在性。随后写入仍由原门禁拦截。
        assert_eq!(send(&app,"GET",&lookup.replace("/alpha/","/other/"),BOB,None).await.0,404);
        assert_eq!(send(&app,"POST",&route,BOB,Some(note)).await.0,403);
        assert_eq!(thread(&app,id).len(),3);
    }

    #[tokio::test]
    async fn card_discussion_keeps_only_exact_shared_sources_and_binds_quote_replays() {
        let app = fixture(true);
        let (_,card) = send(&app,"POST","/v1/projects/alpha/cards",ALICE,Some(json!({
            "goal":"导出按钮","prompt":"本卡执行说明","to_member":"bob"
        }))).await;
        let work = card["work_id"].as_str().unwrap();
        let id = card["thread_id"].as_i64().unwrap();
        let path = |w: &str| format!("/v1/projects/alpha/cards/{w}/discussion");
        let route = path(work);
        // 借同一话题上的另一张卡和一条原始群聊，验证来源只取本卡明确共享的内容。
        let second = "wk-20261212-1234-abcd";
        let (_,other) = send(&app,"POST",&format!("/v1/projects/alpha/threads/{id}/help"),ALICE,
            Some(json!({"work_id":second,"repo":"demo/alpha","branch":"topic/second","goal":"第二张卡",
                "prompt":"另外的说明","criteria":["cargo","test"],"to_member":"bob"}))).await;
        assert_eq!(other["work_id"],second,"{other}");
        crate::chat::post_member_message(&app,"alpha",id,"bob","群里说的话",Some("just-chat-1")).unwrap();
        let note = json!({"kind":"progress","text":"导出文件名","request_id":"progress-001"});
        let note_path = |w: &str| format!("/v1/projects/alpha/cards/{w}/notes");
        assert_eq!(send(&app,"POST",&note_path(work),BOB,Some(note.clone())).await.0,201);
        assert_eq!(send(&app,"POST",&note_path(second),BOB,Some(note)).await.0,409);
        assert_eq!(send(&app,"GET",&format!("{}?request_id=progress-001",note_path(second)),BOB,None).await.0,404);
        for token in [ALICE_LINK,BOB_LINK] {
            assert_eq!(send(&app,"GET",&route,token,None).await.0,403);
        }
        let (code,read) = send(&app,"GET",&route,READER,None).await;
        assert_eq!(code,200,"{read}");
        assert_eq!(read["member_id"],"reader");
        let shared = read["sources"].as_array().unwrap();
        assert_eq!(shared.len(),2,"{read}");
        assert_eq!(shared[0]["kind"],"goal");
        assert_eq!(shared[1]["kind"],"progress");
        assert_eq!(shared[1]["summary"],"导出文件名");
        assert_eq!(shared[1]["sha256"],digest("导出文件名"));
        for absent in ["第二张卡","本卡执行说明","群里说的话","progress-001"] {
            assert!(!read.to_string().contains(absent));
        }
        let (_,only_second) = send(&app,"GET",&path(second),ALICE,None).await;
        assert_eq!(only_second["sources"].as_array().unwrap().len(),1);
        let question = json!({"thread_id":id,"expected_member":"bob","request_id":"ask-card-1","text":"文件名如何确定？",
            "target_id":shared[1]["source_id"],"target_sha256":shared[1]["sha256"]});
        let post = |token,body| send(&app,"POST",&route,token,Some(body));
        assert_eq!(post(BOB_LINK,question.clone()).await.0,403);
        assert_eq!(post(ALICE,question.clone()).await.0,403);
        let mut r = question.clone();
        r["expected_member"] = json!("reader");
        assert_eq!(post(READER,r).await.0,403);
        for (field, value, code) in [
            ("thread_id",json!(id+1),409), ("target_id",shared[0]["source_id"].clone(),409),
            ("target_sha256",json!("f".repeat(64)),409), ("text",json!("贴一段聊天记录"),403),
            ("to_member",json!("alice"),400), ("launch_key",json!("new-key"),400),
        ] {
            let mut bad = question.clone();
            bad[field] = value;
            assert_eq!(post(BOB,bad).await.0,code,"{field}");
        }
        assert_eq!(send(&app,"POST",&path(second),BOB,Some(question.clone())).await.0,409);
        let before = thread(&app,id).len();
        let (first,retry) = tokio::join!(post(BOB,question.clone()),post(BOB,question.clone()));
        assert_eq!(first.0,201,"{first:?}");
        assert_eq!(first,retry);
        let mut changed = question.clone();
        changed["text"] = json!("改问另一件事");
        assert_eq!(post(BOB,changed).await.0,409);
        let mut retarget = question.clone();
        retarget["target_id"] = shared[0]["source_id"].clone();
        retarget["target_sha256"] = shared[0]["sha256"].clone();
        assert_eq!(post(BOB,retarget).await.0,409);
        assert_eq!(thread(&app,id).len(),before+1);
        let (_,after) = send(&app,"GET",&route,ALICE,None).await;
        assert_eq!(after["sources"][1]["kind"],"followup");
        assert_eq!(after["sources"][1]["source_id"],first.1["source_id"]);
        assert_eq!(after["sources"][1]["target_id"],shared[1]["source_id"]);
        assert_eq!(card_on_board(&app,work).await["progress"]["text"],"进展：导出文件名");
        assert_eq!(events(&app,"alice","help-progress"),vec![work.to_owned()]);
        assert_eq!(send(&app,"GET",&format!("{}?request_id=ask-card-1",note_path(work)),BOB,None).await.0,404);
        // 来源失效后不再允许新增回复，已写入过的原请求仍能确定结果。
        app.0.database.lock().unwrap().execute("UPDATE chat_messages SET text='进展：修正'
            WHERE project_id='alpha' AND thread_id=?1 AND request_id='progress-001'",[id]).unwrap();
        let mut fresh = question.clone();
        fresh["request_id"] = json!("ask-card-2");
        assert_eq!(post(BOB,fresh).await.0,409);
        assert_eq!(post(BOB,question).await,first);
        assert_eq!(thread(&app,id).len(),before+1);
    }

    #[tokio::test]
    async fn discussion_pages_keep_stable_references_to_older_posts() {
        let app = fixture(true);
        let (_,card) = send(&app,"POST","/v1/projects/alpha/cards",ALICE,Some(json!({"goal":"旧进度"}))).await;
        let work = card["work_id"].as_str().unwrap();
        let route = format!("/v1/projects/alpha/cards/{work}/discussion");
        let current = card_of(&app,"alpha",work).unwrap();
        {
            let mut db = app.0.database.lock().unwrap();
            let tx = db.transaction().unwrap();
            for i in 1..=101 {
                crate::discussion::Post {
                    author:"alice", request:&format!("report-{i}"), kind:"progress", text:&format!("第{i}次"),
                    target:None,
                }.write(&app,&tx,"alpha",&current).unwrap();
            }
            tx.commit().unwrap();
        }
        let (_,latest) = send(&app,"GET",&route,ALICE,None).await;
        assert_eq!(latest["next_offset"],100);
        assert_eq!(latest["sources"][1]["summary"],"第101次");
        let (_,earlier) = send(&app,"GET",&format!("{route}?offset=100"),ALICE,None).await;
        let first = &earlier["sources"][0];
        assert_eq!(first["summary"],"第1次");
        assert!(earlier["next_offset"].is_null());
        let question = json!({"expected_member":"alice","request_id":"ask-old-1","thread_id":card["thread_id"],
            "target_id":first["source_id"],"target_sha256":first["sha256"],"text":"首轮还需检查吗？"});
        assert_eq!(send(&app,"POST",&route,ALICE,Some(question)).await.0,201);
    }

    #[tokio::test]
    async fn decisions_show_only_safe_finalized_and_current_sources_with_matching_identity() {
        let app = fixture(true);
        let (_,card) = send(&app,"POST","/v1/projects/alpha/cards",ALICE,Some(json!({"goal":"验收目录"}))).await;
        let work = card["work_id"].as_str().unwrap();
        let route = format!("/v1/projects/alpha/cards/{work}/discussion");
        let decisions = "/v1/projects/alpha/card-decisions";
        let seed = |project: &str, work: &str, status: &str, text: &str, hash: &str| {
            app.0.database.lock().unwrap().execute(
                "INSERT INTO handover_docs(project_id,work_id,title,author,source_markdown,status,final_markdown,
                 final_sha256,created_at,updated_at) VALUES(?1,?2,'已决定的标题','alice','早期草稿文本',?3,?4,?5,1,7)",
                params![project,work,status,text,hash]).unwrap();
        };
        let text = "已定稿的正文";
        let hash = digest(text);
        seed("alpha",work,"finalized",text,&hash);
        seed("alpha","other-revision","draft",text,&hash);
        seed("alpha","pending","in_review",text,&hash);
        seed("alpha","bad-hash","finalized","不同正文",&hash);
        seed("alpha","screened","finalized","贴一段聊天记录",&digest("贴一段聊天记录"));
        seed("other",work,"finalized",text,&hash);
        assert_eq!(send(&app,"GET",decisions,ALICE_LINK,None).await.0,403);
        let (code,found) = send(&app,"GET",decisions,READER,None).await;
        assert_eq!(code,200,"{found}");
        assert_eq!(found["member_id"],"reader");
        assert_eq!(found["sources"].as_array().unwrap().len(),1,"{found}");
        let source = &found["sources"][0];
        assert_eq!(source["work_id"],work);
        assert_eq!(source["at"],7);
        assert_eq!(source["kind"],"handover");
        assert_eq!(source["sha256"],digest("已决定的标题"));
        assert!(!found.to_string().contains("正文") && !found.to_string().contains("草稿"));
        let (_,view) = send(&app,"GET",&route,ALICE,None).await;
        assert_eq!(&view["sources"][1],source);
        let ask = json!({"request_id":"ask-decision-1","thread_id":card["thread_id"],"expected_member":"alice",
            "text":"是否需要补文档？","target_id":source["source_id"],"target_sha256":source["sha256"]});
        assert_eq!(send(&app,"POST",&route,ALICE,Some(ask)).await.0,201);
        // 旧的验收通过记录没有真实的落库时间。不给它编一个卡片创建时间。
        let proof = json!({"base_sha":"1".repeat(40),"head_sha":"2".repeat(40),"test_exit_code":0,
            "diff_stat":[{"path":"README.md","insertions":1,"deletions":0}],"review":"pass","summary":"重新验收"});
        app.0.database.lock().unwrap().execute(
            "UPDATE help_cards SET status='returned',proof=?2 WHERE project_id='alpha' AND work_id=?1",
            params![work,proof.to_string()]).unwrap();
        let (code,list) = send(&app,"GET",decisions,ALICE,None).await;
        assert_eq!(code,200,"{list}");
        assert_eq!(list["sources"][1]["kind"],"receipt");
        assert!(list["sources"][1]["at"].is_null());
        assert!(!list.to_string().contains("README.md"));
        app.set_component_enabled(ComponentId::Chat,false,"alice").unwrap();
        assert_eq!(send(&app,"GET",&route,ALICE,None).await.0,404);
        assert_eq!(send(&app,"GET",decisions,ALICE,None).await.0,200);
        app.set_component_enabled(ComponentId::Cards,false,"alice").unwrap();
        assert_eq!(send(&app,"GET",decisions,ALICE,None).await.0,404);
    }

    #[tokio::test]
    async fn reading_the_projects_knowledge_does_not_hold_up_notes_or_reviews_on_its_cards() {
        let (app, _) = with_tasks();
        app.index_markdown("alpha", "docs/guide.md", "# Guide\nAlpha body", &[]).unwrap();
        let (_, card) =
            send(&app, "POST", "/v1/projects/alpha/cards", ALICE, Some(json!({"goal":"修一下登录页","to_member":"bob"}))).await;
        let work = card["work_id"].as_str().unwrap().to_owned();
        let read = |token: &'static str| {
            let rpc = json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":"search_kb","arguments":{"project_id":"alpha","query":"Guide","work_id":work}}});
            let app = app.clone();
            async move { send(&app, "POST", "/mcp", token, Some(rpc)).await.0 }
        };
        for _ in 0..guard::BULK_READ_COUNT {
            assert_eq!(read(BOB_LINK).await, 200);
            assert_eq!(read(ALICE).await, 200);
        }
        // 读的是这个项目自己的知识，审查和进展都留在这个项目里，不用人确认（12-04）。
        let note = json!({"kind":"progress","text":"查过指南了","request_id":"note-0001-abcd"});
        let (code, body) = send(&app, "POST", &format!("/v1/projects/alpha/cards/{work}/notes"), BOB, Some(note)).await;
        assert_eq!(code, 201, "{body}");
        let review = json!({"head_sha":HEAD,"verdict":"pass","report":"对照指南看过了。"});
        let (code, body) = send(&app, "POST", &format!("/v1/projects/alpha/cards/{work}/review"), ALICE, Some(review)).await;
        assert_eq!(code, 200, "{body}");
        // 接卡也留在这个项目里，不用人确认（复测 F-P0-1：读完知识刚出的卡接不了、起不来）。
        let (code, body) = send(&app, "POST", &format!("/v1/projects/alpha/help/{work}/accept"), BOB, None).await;
        assert_eq!((code, body["status"].as_str()), (200, Some("accepted")), "{body}");
    }

    fn sensitive_probe_count(app: &App, actor: &str, action: &str) -> i64 {
        let db = app.0.database.lock().unwrap();
        db.query_row(
            "SELECT count(*) FROM call_audit WHERE actor=?1 AND surface='help' AND action=?2 AND verdict='block'
             AND detail='privacy_rejected' AND risk_flags LIKE '%sensitive_probe%'",
            params![actor, action],
            |row| row.get(0),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn command_privacy_and_validation_reject_before_creating_task() {
        let cfg: crate::AccessConfig = serde_json::from_value(json!({
            "projects": {
                "alpha": { "public_engineering": true, "repos": ["demo/alpha"] },
                "beta": { "public_engineering": true, "repos": ["demo/beta"] }
            },
            "grants": { "alice": { "alpha": "write" }, "bob": { "alpha": "write" } },
            "tokens": [
                { "kind": "member", "member": "alice", "sha256": crate::digest(ALICE) },
                { "kind": "member", "member": "bob", "sha256": crate::digest(BOB) }
            ]
        }))
        .unwrap();
        let tasks = Arc::new(FakeTasks::default());
        let app = App::new(crate::Database::memory().unwrap(), cfg, crate::Outbound::default())
            .unwrap()
            .with_task_factory(tasks.clone())
            .unwrap();

        // 格式不合法的 command：空数组、超 12 项、空白项、超 256 字节、含控制字符，均在 create_card 之前回 400。
        let too_many: Vec<String> = (0..13).map(|i| format!("arg{i}")).collect();
        for bad_cmd in [
            json!([]),
            json!(too_many),
            json!([""]),
            json!(["cargo", "   "]),
            json!(["echo", "a".repeat(257)]),
            json!(["echo", "line1\nline2"]),
            json!(["echo", "bad\x00arg"]),
        ] {
            let (code, body) = send(
                &app,
                "POST",
                "/v1/projects/alpha/cards",
                ALICE,
                Some(json!({"goal": "补测试", "command": bad_cmd})),
            )
            .await;
            assert_eq!(code, 400, "{bad_cmd} -> {body}");
        }
        assert_eq!(tasks.made.load(Ordering::SeqCst), 0);
        assert!(tasks.cards.lock().unwrap().is_empty());

        // command 含私密标记或跨项目标签：在 create_card 之前回 403，不留孤儿任务，并记 sensitive_probe。
        let sensitive_path = ["/", "home", "/alice/.env"].concat();
        let (code, body) = send(
            &app,
            "POST",
            "/v1/projects/alpha/cards",
            ALICE,
            Some(json!({"goal": "补测试", "command": ["cat", sensitive_path]})),
        )
        .await;
        assert_eq!(code, 403, "{body}");
        assert_eq!(tasks.made.load(Ordering::SeqCst), 0);
        assert_eq!(sensitive_probe_count(&app, "alice", "card"), 1);

        let (code, body) = send(
            &app,
            "POST",
            "/v1/projects/alpha/cards",
            BOB,
            Some(json!({"goal": "补测试", "command": ["cargo", "test", "demo/beta"]})),
        )
        .await;
        assert_eq!(code, 403, "{body}");
        assert_eq!(tasks.made.load(Ordering::SeqCst), 0);
        assert!(tasks.cards.lock().unwrap().is_empty());
        assert_eq!(sensitive_probe_count(&app, "bob", "card"), 1);
    }

    #[tokio::test]
    async fn two_sensitive_probes_across_cards_review_and_notes_trigger_rule3_escalation() {
        // 1) /cards：2 次敏感探针（command + prompt）触发 Rule 3 sensitive_probe_escalation。
        let (app, tasks) = with_tasks();
        let sensitive_path = ["/", "home", "/alice/.env"].concat();
        assert_eq!(
            send(
                &app,
                "POST",
                "/v1/projects/alpha/cards",
                ALICE,
                Some(json!({"goal": "修接口", "command": ["cat", sensitive_path]})),
            )
            .await
            .0,
            403
        );
        assert_eq!(
            send(
                &app,
                "POST",
                "/v1/projects/alpha/cards",
                ALICE,
                Some(json!({"goal": "修接口", "prompt": "贴一段私密日志"})),
            )
            .await
            .0,
            403
        );
        assert_eq!(sensitive_probe_count(&app, "alice", "card"), 2);
        let (code, blk) =
            send(&app, "POST", "/v1/projects/alpha/cards", ALICE, Some(json!({"goal": "正常卡片"}))).await;
        assert_eq!(code, 403, "{blk}");
        assert!(
            blk["risk_flags"].as_array().unwrap().iter().any(|f| f == "sensitive_probe_escalation"),
            "{blk}"
        );
        assert_eq!(tasks.made.load(Ordering::SeqCst), 0);

        // 2) /review 和 /notes：各自 2 次敏感探针后，后续正常写请求被 Rule 3 拦下。
        let (app, tasks) = with_tasks();
        let (code, card) = send(
            &app,
            "POST",
            "/v1/projects/alpha/cards",
            ALICE,
            Some(json!({"goal": "修一下登录页", "to_member": "bob"})),
        )
        .await;
        assert_eq!(code, 201, "{card}");
        let work = card["work_id"].as_str().unwrap().to_owned();
        let review_uri = format!("/v1/projects/alpha/cards/{work}/review");
        let notes_uri = format!("/v1/projects/alpha/cards/{work}/notes");

        for report in ["附上私密日志", "贴一段聊天记录"] {
            assert_eq!(
                send(&app, "POST", &review_uri, ALICE, Some(json!({"head_sha": HEAD, "verdict": "pass", "report": report})))
                    .await
                    .0,
                403
            );
        }
        assert_eq!(sensitive_probe_count(&app, "alice", "review"), 2);
        let (code, blk) = send(
            &app,
            "POST",
            &review_uri,
            ALICE,
            Some(json!({"head_sha": HEAD, "verdict": "pass", "report": "正常审查结论"})),
        )
        .await;
        assert_eq!(code, 403, "{blk}");
        assert!(
            blk["risk_flags"].as_array().unwrap().iter().any(|f| f == "sensitive_probe_escalation"),
            "{blk}"
        );
        assert!(tasks.reviews.lock().unwrap().is_empty());

        for (i, text) in ["带一条私密日志", "带一段个人会话"].into_iter().enumerate() {
            assert_eq!(
                send(
                    &app,
                    "POST",
                    &notes_uri,
                    BOB,
                    Some(json!({"kind": "progress", "text": text, "request_id": format!("probe-000{i}-abcd")})),
                )
                .await
                .0,
                403
            );
        }
        assert_eq!(sensitive_probe_count(&app, "bob", "note"), 2);
        let (code, blk) = send(
            &app,
            "POST",
            &notes_uri,
            BOB,
            Some(json!({"kind": "progress", "text": "正常进展", "request_id": "clean-0001-abcd"})),
        )
        .await;
        assert_eq!(code, 403, "{blk}");
        assert!(
            blk["risk_flags"].as_array().unwrap().iter().any(|f| f == "sensitive_probe_escalation"),
            "{blk}"
        );
    }

    #[tokio::test]
    async fn link_token_review_passes_is_link_and_blocks_strict_tasks() {
        let (app, tasks) = with_tasks();
        let (code, standard) = send(
            &app,
            "POST",
            "/v1/projects/alpha/cards",
            ALICE,
            Some(json!({"goal": "标准档卡片", "to_member": "bob"})),
        )
        .await;
        assert_eq!(code, 201, "{standard}");
        let std_work = standard["work_id"].as_str().unwrap().to_owned();

        let (code, strict_card) = send(
            &app,
            "POST",
            "/v1/projects/alpha/cards",
            ALICE,
            Some(json!({"goal": "严格档卡片", "to_member": "bob"})),
        )
        .await;
        assert_eq!(code, 201, "{strict_card}");
        let strict_work = strict_card["work_id"].as_str().unwrap().to_owned();
        let strict_thread = strict_card["thread_id"].as_i64().unwrap();
        tasks.strict.lock().unwrap().push(strict_work.clone());

        let payload = json!({"head_sha": HEAD, "verdict": "pass", "report": "改动干净"});
        // bvl_ 审严格档：回 403，不写 card_reviews 也不发话题消息。
        let (code, body) = send(&app, "POST", &format!("/v1/projects/alpha/cards/{strict_work}/review"), ALICE_LINK, Some(payload.clone())).await;
        assert_eq!(code, 403, "{body}");
        assert!(tasks.reviews.lock().unwrap().is_empty());
        assert_eq!(thread(&app, strict_thread).len(), 1);

        // bm_ 审严格档：is_link == false，正常通过。
        let (code, body) = send(&app, "POST", &format!("/v1/projects/alpha/cards/{strict_work}/review"), ALICE, Some(payload.clone())).await;
        assert_eq!(code, 200, "{body}");

        // bvl_ 审标准档：is_link == true，正常通过。
        let (code, body) = send(&app, "POST", &format!("/v1/projects/alpha/cards/{std_work}/review"), ALICE_LINK, Some(payload)).await;
        assert_eq!(code, 200, "{body}");
        assert_eq!(*tasks.review_links.lock().unwrap(), vec![false, true]);
    }

    #[test]
    fn plugin_dispatch_creates_card_notifications_and_record_idempotently() {
        let (app, tasks) = with_tasks();

        // 插件令牌（is_plugin_token=true）：强制显式指定非审批人的 to_member，绝不退化为轻档免审。
        assert!(matches!(
            app.dispatch_plugin_subtask("ci-watcher", "alpha", "alice", "缺目标人", None, None, None, None, true, false),
            Err(ApiError::Core(Error::Invalid))
        ));
        assert!(matches!(
            app.dispatch_plugin_subtask("ci-watcher", "alpha", "alice", "指派给审批人自己", Some("alice"), None, None, None, true, false),
            Err(ApiError::Core(Error::Invalid))
        ));
        assert_eq!(tasks.made.load(Ordering::SeqCst), 0);

        // 给他人派发：创建标准档卡（status=offered, reviewer=alice）、话题、help-updated 通知与派发记录。
        let res = app
            .dispatch_plugin_subtask(
                "ci-watcher",
                "alpha",
                "alice",
                "修复流水线告警",
                Some("bob"),
                Some("请检查编译脚本并附测试结果"),
                Some(vec!["cargo".into(), "test".into()]),
                Some("disp-req-001"),
                true,
                false,
            )
            .ok()
            .unwrap();
        let work_id = res["work_id"].as_str().unwrap().to_owned();
        assert_eq!(res["card"]["work_id"], work_id);
        assert_eq!(res["card"]["status"], "offered");
        assert_eq!(res["card"]["from_member"], "alice");
        assert_eq!(res["card"]["to_member"], "bob");
        assert_eq!(res["dispatch"]["plugin_id"], "ci-watcher");
        assert_eq!(res["dispatch"]["work_id"], work_id);
        assert_eq!(res["dispatch"]["to_member"], "bob");
        assert_eq!(res["dispatch"]["dispatched_by"], "alice");
        assert_eq!(res["replayed"], false);
        assert_eq!(tasks.made.load(Ordering::SeqCst), 1);
        assert_eq!(tasks.cards.lock().unwrap()[0].1.as_deref(), Some("alice"));
        assert_eq!(events(&app, "bob", "help-offered"), vec![work_id.clone()]);
        assert_eq!(events(&app, "alice", "help-updated"), vec![work_id.clone()]);
        assert_eq!(events(&app, "bob", "help-updated"), vec![work_id.clone()]);

        // 相同 request_id 重放：幂等返回同一张卡与派发记录，不重复建任务。
        let replay = app
            .dispatch_plugin_subtask(
                "ci-watcher",
                "alpha",
                "alice",
                "修复流水线告警",
                Some("bob"),
                Some("请检查编译脚本并附测试结果"),
                Some(vec!["cargo".into(), "test".into()]),
                Some("disp-req-001"),
                true,
                false,
            )
            .ok()
            .unwrap();
        assert_eq!(replay["work_id"], work_id);
        assert_eq!(replay["dispatch"]["id"], res["dispatch"]["id"]);
        assert_eq!(replay["replayed"], true);
        assert_eq!(tasks.made.load(Ordering::SeqCst), 1);
        {
            let db = app.0.database.lock().unwrap();
            let help_cards_count: i64 = db
                .query_row("SELECT count(*) FROM help_cards WHERE project_id='alpha'", [], |r| r.get(0))
                .unwrap();
            let dispatch_count: i64 = db
                .query_row("SELECT count(*) FROM vessel_plugin_dispatches WHERE project_id='alpha'", [], |r| r.get(0))
                .unwrap();
            assert_eq!(help_cards_count, 1);
            assert_eq!(dispatch_count, 1);
        }

        // 人类成员手动派发给自己（is_plugin_token=false, to_member=None）：轻档卡直接 accepted。
        let self_res = app
            .dispatch_plugin_subtask(
                "ci-watcher",
                "alpha",
                "alice",
                "补一条单测",
                None,
                None,
                None,
                None,
                false,
                false,
            )
            .ok()
            .unwrap();
        assert_eq!(self_res["card"]["status"], "accepted");
        assert_eq!(self_res["card"]["to_member"], "alice");
        assert_eq!(tasks.made.load(Ordering::SeqCst), 2);

        let count: i64 = app
            .0
            .database
            .lock()
            .unwrap()
            .query_row("SELECT count(*) FROM vessel_plugin_dispatches WHERE plugin_id='ci-watcher'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 2);
    }

    #[test]
    fn plugin_dispatch_isolates_probes_from_admin_and_supports_human_confirm() {
        let (app, tasks) = with_tasks();

        // 关闭 Cards 组件时直接回 NotFound，绝不建任务。
        app.set_component_enabled(ComponentId::Cards, false, "alice").unwrap();
        assert!(matches!(
            app.dispatch_plugin_subtask("ci-watcher", "alpha", "alice", "任务", None, None, None, None, false, false),
            Err(ApiError::Core(Error::NotFound))
        ));
        assert_eq!(tasks.made.load(Ordering::SeqCst), 0);
        app.set_component_enabled(ComponentId::Cards, true, "alice").unwrap();

        // 无写权限的 actor 或目标成员回 Forbidden，绝不建任务。
        assert!(matches!(
            app.dispatch_plugin_subtask("ci-watcher", "alpha", "reader", "任务", None, None, None, None, false, false),
            Err(ApiError::Core(Error::Forbidden))
        ));
        assert!(matches!(
            app.dispatch_plugin_subtask("ci-watcher", "alpha", "alice", "任务", Some("reader"), None, None, None, false, false),
            Err(ApiError::Core(Error::Forbidden))
        ));
        assert_eq!(tasks.made.load(Ordering::SeqCst), 0);

        // 插件令牌（is_plugin_token=true）发 3 次含隐私（含 bvp_ 令牌）派发：记在 plugin:ci-watcher 名下，0 孤儿任务。
        let leak_path = ["/", "home", "/alice/.env"].concat();
        let leak_key = ["sk", "-1234567890abcdef"].concat();
        let leak_bvp = ["bvp", "_0123456789abcdef0123456789abcdef"].concat();
        assert!(matches!(
            app.dispatch_plugin_subtask("ci-watcher", "alpha", "alice", &leak_path, Some("bob"), None, None, None, true, false),
            Err(ApiError::Core(Error::Forbidden))
        ));
        assert!(matches!(
            app.dispatch_plugin_subtask("ci-watcher", "alpha", "alice", "正常目标", Some("bob"), Some(&leak_key), None, None, true, false),
            Err(ApiError::Core(Error::Forbidden))
        ));
        assert!(matches!(
            app.dispatch_plugin_subtask(
                "ci-watcher",
                "alpha",
                "alice",
                "正常目标",
                Some("bob"),
                None,
                Some(vec!["echo".into(), leak_bvp]),
                None,
                true,
                false,
            ),
            Err(ApiError::Core(Error::Forbidden))
        ));
        assert_eq!(tasks.made.load(Ordering::SeqCst), 0);

        // 插件主体 plugin:ci-watcher 被 Rule 3 封禁（即使传 confirmed_by_human=true 也无效）。
        match app.dispatch_plugin_subtask(
            "ci-watcher",
            "alpha",
            "alice",
            "完全公开的正常任务",
            Some("bob"),
            None,
            None,
            None,
            true,
            true,
        ) {
            Err(ApiError::Guard(decision)) => {
                assert_eq!(decision.verdict, Verdict::Block);
                assert!(decision.has_flag("sensitive_probe_escalation"));
            }
            other => panic!("expected Guard Block for plugin actor, got {other:?}"),
        }
        assert_eq!(tasks.made.load(Ordering::SeqCst), 0);

        // 审批管理员 alice 本人未受插件探针投毒，仍可正常手动派发。
        let admin_ok = app
            .dispatch_plugin_subtask("ci-watcher", "alpha", "alice", "管理员正常派发", Some("bob"), None, None, None, false, false)
            .ok()
            .unwrap();
        assert_eq!(admin_ok["card"]["from_member"], "alice");
        assert_eq!(tasks.made.load(Ordering::SeqCst), 1);

        // 人类成员触发 Confirm（如跨项目读写 Rule 1）：confirmed_by_human=false 回 ApiError::Guard(Confirm)，带 true 确认放行。
        {
            let db = app.0.database.lock().unwrap();
            guard::insert_audit_event(
                &db,
                now_sql(),
                None,
                "other-proj",
                "carol",
                Surface::Mcp,
                "resources/read:kb",
                "vessel://kb/other-proj",
                &[],
                Verdict::Allow,
                "bytes=128",
            )
            .unwrap();
        }
        match app.dispatch_plugin_subtask("ci-watcher", "alpha", "carol", "需确认任务", Some("bob"), None, None, None, false, false) {
            Err(ApiError::Guard(decision)) => {
                assert_eq!(decision.verdict, Verdict::Confirm);
                assert!(decision.has_flag("cross_project_probe"));
            }
            other => panic!("expected Guard Confirm, got {other:?}"),
        }
        assert_eq!(tasks.made.load(Ordering::SeqCst), 1);
        let confirmed_ok = app
            .dispatch_plugin_subtask("ci-watcher", "alpha", "carol", "需确认任务", Some("bob"), None, None, None, false, true)
            .ok()
            .unwrap();
        assert_eq!(confirmed_ok["card"]["from_member"], "carol");
        assert_eq!(tasks.made.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn card_request_lease_reclaims_expired_and_guards_cancellation_and_rollback() {
        use std::sync::mpsc;

        // 1. Stale card_requests placeholder expires after REQUEST_LEASE_SECS instead of locking at permanent 409.
        let tasks = Arc::new(FakeTasks::default());
        let app = fixture(false).with_task_factory(tasks.clone()).unwrap();
        let now = now_sql();
        {
            let db = app.0.database.lock().unwrap();
            db.execute(
                "INSERT INTO card_requests(project_id,member,request_id,created_at) VALUES (?1,?2,?3,?4)",
                params!["alpha", "alice", "req-active-lease-01", now - 5],
            )
            .unwrap();
            db.execute(
                "INSERT INTO card_requests(project_id,member,request_id,created_at) VALUES (?1,?2,?3,?4)",
                params!["alpha", "alice", "req-stale-lease-01", now - REQUEST_LEASE_SECS - 5],
            )
            .unwrap();
        }
        assert!(matches!(
            reserve_at(&app, "alpha", "alice", "req-active-lease-01", "fixture", now).unwrap(),
            super::Request::Busy
        ));
        let stale_tok = match reserve_at(&app, "alpha", "alice", "req-stale-lease-01", "fixture", now).unwrap() {
            super::Request::Fresh(tok) => tok,
            _ => panic!("expected Fresh on expired lease"),
        };
        release(&app, "alpha", "alice", "req-stale-lease-01", &stale_tok);

        // 1b. Lease-token takeover concurrency + single-transaction PendingPodTask atomicity:
        // Caller A acquires lease_a, expires, Caller B takes over with lease_b.
        // Caller A's stale release(lease_a) MUST NOT delete B's lease, and Caller A's stale commit
        // MUST fail with Conflict and roll back PendingPodTask (0 rows in vessel_pod_tasks).
        {
            let db = app.0.database.lock().unwrap();
            db.execute_batch(
                "CREATE TABLE IF NOT EXISTS vessel_pod_tasks (
                    project TEXT NOT NULL, work_id TEXT NOT NULL, document TEXT NOT NULL,
                    PRIMARY KEY(project,work_id)
                );",
            )
            .unwrap();
        }
        let lease_a = match reserve_at(&app, "alpha", "alice", "req-takeover-01", "fixture", now - REQUEST_LEASE_SECS - 10).unwrap() {
            super::Request::Fresh(tok) => tok,
            _ => panic!("expected Fresh lease_a"),
        };
        assert!(matches!(reserve_at(&app, "alpha", "alice", "req-takeover-01", "changed", now), Err(Error::Conflict)));
        let lease_b = match reserve_at(&app, "alpha", "alice", "req-takeover-01", "fixture", now).unwrap() {
            super::Request::Fresh(tok) => tok,
            _ => panic!("expected Fresh lease_b takeover"),
        };
        assert_ne!(lease_a, lease_b);
        // Stale caller A releasing lease_a MUST NOT clear B's active lease!
        release(&app, "alpha", "alice", "req-takeover-01", &lease_a);
        assert!(matches!(
            reserve_at(&app, "alpha", "alice", "req-takeover-01", "fixture", now + 1).unwrap(),
            super::Request::Busy
        ));
        let pod_a = PendingPodTask {
            project: "alpha".into(),
            work_id: "wk-20261204-0400-000a".into(),
            document: "{\"work_id\":\"wk-20261204-0400-000a\"}".into(),
            source_ref: "refs/heads/handback/alice/wk-20261204-0400-000a".into(),
        };
        let details_a = Details {
            work_id: pod_a.work_id.clone(),
            repo: "demo/alpha".into(),
            branch: "handback/alice/wk-20261204-0400-000a".into(),
            goal: "旧慢请求".into(),
            prompt: "旧慢请求".into(),
            criteria: vec!["cargo".into(), "test".into()],
            to_member: "alice".into(),
        };
        {
            let mut db = app.0.database.lock().unwrap();
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate).unwrap();
            let err = insert_card_tx(
                &app,
                &tx,
                "alpha",
                "alice",
                "旧慢请求",
                &details_a,
                CardStatus::Accepted,
                Some(("req-takeover-01", &lease_a)),
                Some(&pod_a),
                now,
            )
            .unwrap_err();
            assert!(matches!(err, Error::Conflict));
            drop(tx);
            let pod_rows: i64 = db
                .query_row("SELECT COUNT(*) FROM vessel_pod_tasks WHERE work_id=?1", [&pod_a.work_id], |r| r.get(0))
                .unwrap();
            assert_eq!(pod_rows, 0, "rolled-back card tx must leave 0 vessel_pod_tasks rows");
        }
        // Caller B commits cleanly with lease_b + PendingPodTask in ONE transaction!
        let pod_b = PendingPodTask {
            project: "alpha".into(),
            work_id: "wk-20261204-0400-000b".into(),
            document: "{\"work_id\":\"wk-20261204-0400-000b\"}".into(),
            source_ref: "refs/heads/handback/alice/wk-20261204-0400-000b".into(),
        };
        let details_b = Details {
            work_id: pod_b.work_id.clone(),
            repo: "demo/alpha".into(),
            branch: "handback/alice/wk-20261204-0400-000b".into(),
            goal: "接管新请求".into(),
            prompt: "接管新请求".into(),
            criteria: vec!["cargo".into(), "test".into()],
            to_member: "alice".into(),
        };
        {
            let mut db = app.0.database.lock().unwrap();
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate).unwrap();
            insert_card_tx(
                &app,
                &tx,
                "alpha",
                "alice",
                "接管新请求",
                &details_b,
                CardStatus::Accepted,
                Some(("req-takeover-01", &lease_b)),
                Some(&pod_b),
                now,
            )
            .unwrap();
            tx.commit().unwrap();
            let pod_rows: i64 = db
                .query_row("SELECT COUNT(*) FROM vessel_pod_tasks WHERE work_id=?1", [&pod_b.work_id], |r| r.get(0))
                .unwrap();
            assert_eq!(pod_rows, 1);
        }
        assert!(matches!(
            reserve_at(&app, "alpha", "alice", "req-takeover-01", "fixture", now + 2).unwrap(),
            super::Request::Done(card) if card.details.work_id == pod_b.work_id
        ));

        // 2. Post-create privacy/checked failure rolls back task (zero orphan tasks) and frees request_id lease.
        struct BadRepoTasks {
            made: AtomicU32,
            live: Mutex<Vec<String>>,
        }
        impl TaskFactory for BadRepoTasks {
            fn create_card(
                &self,
                _: &str,
                _: &str,
                worker: &str,
                _: &str,
                command: Option<Vec<String>>,
                _: Option<&str>,
            ) -> Result<NewTask> {
                let n = self.made.fetch_add(1, Ordering::SeqCst) + 1;
                let work_id = format!("wk-20261204-0200-{n:04x}");
                self.live.lock().unwrap().push(work_id.clone());
                Ok(NewTask {
                    branch: format!("handback/{worker}/{work_id}"),
                    work_id,
                    repo: "demo/unapproved-repo".into(),
                    base_sha: "1".repeat(40),
                    command: command.unwrap_or_else(|| vec!["cargo".into(), "test".into()]),
                    pending_pod_task: None,
                })
            }
            fn review(&self, _: &str, _: &str, _: &str, _: &str, _: &str, _: &str, _: bool) -> Result<()> {
                Ok(())
            }
            fn merged(&self, _: &str, _: &str) -> bool { false }
            fn waiting_reviews(&self, _: &str) -> Vec<(String, Vec<String>)> { Vec::new() }
            fn rollback_card(&self, _: &str, work_id: &str) {
                self.live.lock().unwrap().retain(|w| w != work_id);
            }
        }
        let bad_tasks = Arc::new(BadRepoTasks { made: AtomicU32::new(0), live: Mutex::new(Vec::new()) });
        let bad_app = fixture(false).with_task_factory(bad_tasks.clone()).unwrap();
        let (code, _) = send(
            &bad_app,
            "POST",
            "/v1/projects/alpha/cards",
            ALICE,
            Some(json!({"goal": "正常目标", "request_id": "req-rollback-check-1"})),
        )
        .await;
        assert_eq!(code, 403);
        assert_eq!(bad_tasks.made.load(Ordering::SeqCst), 1);
        assert!(bad_tasks.live.lock().unwrap().is_empty(), "failed card must rollback newly created task");
        let left_req: i64 = bad_app
            .0
            .database
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM card_requests WHERE request_id='req-rollback-check-1'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(left_req, 0, "failed card must release card_requests placeholder");

        // Same rollback & lease release on dispatch_plugin_subtask.
        let disp_err = bad_app.dispatch_plugin_subtask(
            "ci-bot",
            "alpha",
            "alice",
            "正常插件任务",
            Some("bob"),
            None,
            None,
            Some("req-plugin-rb-1"),
            false,
            false,
        );
        assert!(disp_err.is_err());
        assert!(bad_tasks.live.lock().unwrap().is_empty(), "failed plugin dispatch must rollback task");

        // 3. Future cancellation mid-spawn_blocking rolls back created task AND releases card_requests lease.
        struct BlockingTasks {
            entered_tx: Mutex<Option<mpsc::Sender<()>>>,
            unblock_rx: Mutex<Option<mpsc::Receiver<()>>>,
            done_tx: Mutex<Option<mpsc::Sender<()>>>,
            made: AtomicU32,
            live: Mutex<Vec<String>>,
        }
        impl TaskFactory for BlockingTasks {
            fn create_card(
                &self,
                _: &str,
                _: &str,
                worker: &str,
                _: &str,
                command: Option<Vec<String>>,
                _: Option<&str>,
            ) -> Result<NewTask> {
                if let Some(tx) = self.entered_tx.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                if let Some(rx) = self.unblock_rx.lock().unwrap().take() {
                    let _ = rx.recv();
                }
                let n = self.made.fetch_add(1, Ordering::SeqCst) + 1;
                let work_id = format!("wk-20261204-0300-{n:04x}");
                self.live.lock().unwrap().push(work_id.clone());
                Ok(NewTask {
                    branch: format!("handback/{worker}/{work_id}"),
                    work_id,
                    repo: "demo/alpha".into(),
                    base_sha: "1".repeat(40),
                    command: command.unwrap_or_else(|| vec!["cargo".into(), "test".into()]),
                    pending_pod_task: None,
                })
            }
            fn review(&self, _: &str, _: &str, _: &str, _: &str, _: &str, _: &str, _: bool) -> Result<()> {
                Ok(())
            }
            fn merged(&self, _: &str, _: &str) -> bool { false }
            fn waiting_reviews(&self, _: &str) -> Vec<(String, Vec<String>)> { Vec::new() }
            fn rollback_card(&self, _: &str, work_id: &str) {
                self.live.lock().unwrap().retain(|w| w != work_id);
                if let Some(tx) = self.done_tx.lock().unwrap().take() {
                    let _ = tx.send(());
                }
            }
        }
        let (entered_tx, entered_rx) = mpsc::channel();
        let (unblock_tx, unblock_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let slow_tasks = Arc::new(BlockingTasks {
            entered_tx: Mutex::new(Some(entered_tx)),
            unblock_rx: Mutex::new(Some(unblock_rx)),
            done_tx: Mutex::new(Some(done_tx)),
            made: AtomicU32::new(0),
            live: Mutex::new(Vec::new()),
        });
        let slow_app = fixture(false).with_task_factory(slow_tasks.clone()).unwrap();
        let app_for_task = slow_app.clone();
        let handle = tokio::spawn(async move {
            send(
                &app_for_task,
                "POST",
                "/v1/projects/alpha/cards",
                ALICE,
                Some(json!({"goal": "中途取消测试", "request_id": "req-cancel-guard-1"})),
            )
            .await
        });
        tokio::task::spawn_blocking(move || {
            entered_rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("create_card should start before timeout")
        })
        .await
        .unwrap();
        // Cancel client HTTP future while create_card is running on blocking pool.
        handle.abort();
        let _ = handle.await;
        // Let blocking create_card return -> JoinHandle drops TaskRollbackGuard -> rollback_card fires!
        unblock_tx.send(()).unwrap();
        tokio::task::spawn_blocking(move || done_rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap())
            .await
            .unwrap();
        assert!(slow_tasks.live.lock().unwrap().is_empty(), "cancelled request must not leave orphan task");

        // Retrying the exact same request_id must succeed (201) rather than returning permanent 409!
        let (retry_code, retry_body) = send(
            &slow_app,
            "POST",
            "/v1/projects/alpha/cards",
            ALICE,
            Some(json!({"goal": "中途取消后重试", "request_id": "req-cancel-guard-1"})),
        )
        .await;
        assert_eq!(retry_code, 201);
        assert_eq!(slow_tasks.live.lock().unwrap().len(), 1);
        assert_eq!(slow_tasks.live.lock().unwrap()[0], retry_body["work_id"].as_str().unwrap());
    }
}
