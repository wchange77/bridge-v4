use std::{
    collections::BTreeSet,
    path::{Path as FsPath, PathBuf},
    sync::LazyLock,
};
#[cfg(unix)]
use std::{fs, io::Read};

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use regex::Regex;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    App, Error, Identity, Permission, Result,
    acl::{relative_path, slug},
    chat::{SYSTEM, append, checked_text, tell_project, thread_exists},
    decode,
    guard::{self, ActionContext, ApiError, GuardDecision, Surface, Verdict},
    link::{LinkKind, enqueue},
    now_sql, write_intent,
};

static WORK_ID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^wk-[0-9]{4}(?:0[1-9]|1[0-2])(?:0[1-9]|[12][0-9]|3[01])-(?:[01][0-9]|2[0-3])[0-5][0-9]-[0-9a-f]{4}$").unwrap()
});

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Details {
    pub(crate) work_id: String,
    pub(crate) repo: String,
    pub(crate) branch: String,
    pub(crate) goal: String,
    pub(crate) prompt: String,
    pub(crate) criteria: Vec<String>,
    pub(crate) to_member: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum CardStatus {
    Offered,
    Accepted,
    Returned,
}

impl CardStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Offered => "offered",
            Self::Accepted => "accepted",
            Self::Returned => "returned",
        }
    }
}

#[derive(Serialize)]
pub(crate) struct Card {
    pub(crate) card_type: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) task: Option<bool>,
    pub(crate) thread_id: i64,
    pub(crate) from_member: String,
    #[serde(flatten)]
    pub(crate) details: Details,
    pub(crate) status: CardStatus,
    pub(crate) proof: Option<Proof>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProofDiff {
    pub path: String,
    pub insertions: u32,
    pub deletions: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Proof {
    pub base_sha: String,
    pub head_sha: String,
    pub test_exit_code: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command_sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_sha256: Option<String>,
    pub diff_stat: Vec<ProofDiff>,
    pub review: String,
    pub summary: String,
}

impl Proof {
    fn check(&self, app: &App, project: &str) -> Result<()> {
        let git_hash = |value: &str| {
            matches!(value.len(), 40 | 64)
                && value
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        };
        match (&self.command_sha256, &self.output_sha256) {
            (None, None) => {}
            (Some(command), Some(output)) if [command, output].iter().all(|s| s.len() == 64 && git_hash(s)) => {}
            _ => return Err(Error::Invalid),
        }
        if !git_hash(&self.base_sha)
            || !git_hash(&self.head_sha)
            || self.base_sha == self.head_sha
            || self.base_sha.len() != self.head_sha.len()
            || self.test_exit_code != 0
            || self.review != "pass"
            || !(1..=100).contains(&self.diff_stat.len())
        {
            return Err(Error::Invalid);
        }
        checked_text(app, project, &self.summary, 4_096)?;
        let mut paths = BTreeSet::new();
        for diff in &self.diff_stat {
            if !relative_path(&diff.path) || !paths.insert(&diff.path) {
                return Err(Error::Invalid);
            }
            app.safe(Some(project), &diff.path)?;
        }
        Ok(())
    }
}

pub struct ProofScope<'a> {
    pub project_id: &'a str,
    pub work_id: &'a str,
    pub repo: &'a str,
    pub branch: &'a str,
    pub to_member: &'a str,
    pub criteria: &'a [String],
}

/// A final check with guards held through the transaction that posts the receipt.
pub type ReceiptCheck<'a> = Box<dyn Fn(&Connection) -> Result<()> + 'a>;

/// Implementations verify independent evidence for this exact assignment and commit.
pub trait ProofVerifier: Send + Sync {
    fn verify(&self, scope: &ProofScope<'_>, proof: &Proof) -> Result<()>;

    fn verify_for_receipt(&self, scope: &ProofScope<'_>, proof: &Proof) -> Result<ReceiptCheck<'_>> {
        self.verify(scope, proof)?;
        Ok(Box::new(|_| Ok(())))
    }
}

/// Accept only attestations already verified by a trusted desktop/kernel evidence adapter.
#[cfg_attr(not(unix), allow(dead_code))]
pub struct EvidenceDirectory(PathBuf);

#[cfg(unix)]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Attestation {
    project_id: String,
    work_id: String,
    repo: String,
    branch: String,
    to_member: String,
    criteria: Vec<String>,
    proof: Proof,
}

#[cfg(unix)]
impl EvidenceDirectory {
    pub fn open(path: &FsPath) -> Result<Self> {
        use std::os::unix::fs::PermissionsExt;
        let stat = path.symlink_metadata().map_err(|_| Error::Unavailable)?;
        if !stat.is_dir() || stat.permissions().mode() & 0o777 != 0o700 {
            return Err(Error::Forbidden);
        }
        Ok(Self(path.canonicalize().map_err(|_| Error::Unavailable)?))
    }
}

#[cfg(unix)]
impl ProofVerifier for EvidenceDirectory {
    fn verify(&self, scope: &ProofScope<'_>, proof: &Proof) -> Result<()> {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        if !WORK_ID.is_match(scope.work_id) || !slug(scope.project_id) {
            return Err(Error::Invalid);
        }
        let opened = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(
                self.0
                    .join(format!("{}.{}.json", scope.project_id, scope.work_id)),
            )
            .map_err(|_| Error::Forbidden)?;
        let stat = opened.metadata().map_err(|_| Error::Unavailable)?;
        if !stat.is_file()
            || stat.mode() & 0o777 != 0o600
            || stat.len() > 128 * 1024
            || stat.uid() != self.0.metadata().map_err(|_| Error::Unavailable)?.uid()
        {
            return Err(Error::Forbidden);
        }
        let expected: Attestation =
            serde_json::from_reader(opened.take(128 * 1024 + 1)).map_err(|_| Error::Forbidden)?;
        if expected.project_id != scope.project_id
            || expected.work_id != scope.work_id
            || expected.repo != scope.repo
            || expected.branch != scope.branch
            || expected.to_member != scope.to_member
            || expected.criteria != scope.criteria
            || expected.proof != *proof
        {
            return Err(Error::Forbidden);
        }
        Ok(())
    }
}

#[cfg(not(unix))]
impl EvidenceDirectory {
    pub fn open(_: &FsPath) -> Result<Self> {
        Err(Error::Unavailable)
    }
}

#[cfg(not(unix))]
impl ProofVerifier for EvidenceDirectory {
    fn verify(&self, _: &ProofScope<'_>, _: &Proof) -> Result<()> {
        Err(Error::Unavailable)
    }
}

pub(crate) fn card_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Card> {
    fn parse<T: serde::de::DeserializeOwned>(col: usize, value: &str) -> rusqlite::Result<T> {
        serde_json::from_str(value).map_err(|e| {
            rusqlite::Error::FromSqlConversionFailure(col, rusqlite::types::Type::Text, Box::new(e))
        })
    }
    let status = match row.get::<_, String>(3)?.as_str() {
        "offered" => CardStatus::Offered,
        "accepted" => CardStatus::Accepted,
        "returned" => CardStatus::Returned,
        _ => return Err(rusqlite::Error::InvalidQuery),
    };
    let proof = row
        .get::<_, Option<String>>(4)?
        .map(|json| parse(4, &json))
        .transpose()?;
    Ok(Card {
        card_type: "vessel-help",
        task: None,
        thread_id: row.get(0)?,
        from_member: row.get(1)?,
        details: parse(2, &row.get::<_, String>(2)?)?,
        status,
        proof,
    })
}

pub(crate) fn lookup(app: &App, conn: &Connection, project: &str, work_id: &str) -> Result<Option<Card>> {
    if !WORK_ID.is_match(work_id) {
        return Err(Error::Invalid);
    }
    conn.query_row("SELECT thread_id,from_member,details,status,proof FROM help_cards WHERE project_id=? AND work_id=?",
        params![project,work_id], |row| Ok(card_row(row)?.with_task(app, conn, project))).optional().map_err(Into::into)
}

pub(crate) fn checked(app: &App, project: &str, card: &Details) -> Result<()> {
    if !WORK_ID.is_match(&card.work_id)
        || !slug(&card.to_member)
        || !(1..=12).contains(&card.criteria.len())
        || card.branch.len() > 160
        || matches!(card.branch.as_str(), "HEAD" | "main" | "master")
        || card.branch.starts_with("refs/")
        || !card
            .branch
            .split('/')
            .all(|part| slug(part) && !part.ends_with(".lock") && !part.ends_with('.'))
    {
        return Err(Error::Invalid);
    }
    let config = app.0.access.project(project).ok_or(Error::Forbidden)?;
    if !config.repos.contains(&card.repo) {
        return Err(Error::Forbidden);
    }
    checked_text(app, project, &card.goal, 640)?;
    checked_text(app, project, &card.prompt, 8_192)?;
    for item in &card.criteria {
        checked_text(app, project, item, 640)?;
    }
    app.safe(
        Some(project),
        &format!("{}\n{}\n{}", card.repo, card.branch, card.to_member),
    )
}

fn tell_participants(
    tx: &Transaction<'_>,
    project: &str,
    card: &Card,
    kind: LinkKind,
) -> Result<()> {
    for member in [&card.from_member, &card.details.to_member] {
        enqueue(tx, project, member, kind, &card.details.work_id)?;
    }
    Ok(())
}

pub(crate) fn check_help_guard(
    app: &App,
    caller: &Identity,
    headers: &HeaderMap,
    project: &str,
    member: &str,
    work_id: &str,
    action: &str,
) -> std::result::Result<(GuardDecision, bool), ApiError> {
    let confirmed = guard::confirmed_by_human(app, caller, headers)?;
    let decision = app.evaluate_guard(&ActionContext {
        ts: now_sql(),
        actor: member,
        project_id: project,
        work_id: Some(work_id),
        surface: Surface::Help,
        action,
        target: work_id,
        is_write_or_egress: true,
        is_read: false,
        is_authorized_project: true,
        confirmed,
    })?;
    if decision.verdict == Verdict::Block || (decision.verdict == Verdict::Confirm && !confirmed) {
        let _ = app.record_guard_decision(
            project,
            member,
            Some(work_id),
            Surface::Help,
            action,
            work_id,
            &decision,
            None,
        );
        return Err(ApiError::Guard(decision));
    }
    Ok((decision, confirmed))
}

pub(crate) fn audit_help_allowed(
    app: &App,
    project: &str,
    member: &str,
    work_id: &str,
    action: &str,
    decision: GuardDecision,
    confirmed: bool,
) {
    let mut flags = decision.risk_flags;
    if decision.verdict == Verdict::Confirm && confirmed {
        flags.push("confirmed_by_human".into());
    }
    let _ = app.record_audit_raw(
        project,
        member,
        Some(work_id),
        Surface::Help,
        action,
        work_id,
        &flags,
        Verdict::Allow,
        &decision.detail,
    );
}

pub(crate) fn authorize_help(
    app: &App,
    headers: &HeaderMap,
    project: &str,
    permission: Permission,
    action: &str,
    work_id: Option<&str>,
) -> std::result::Result<Identity, ApiError> {
    let caller = app.identity(headers)?;
    if !app.0.access.authorized(&caller, project, permission) {
        if let Some(member) = caller.member() {
            guard::record_denied_probe(
                app,
                project,
                member,
                work_id,
                Surface::Help,
                action,
                work_id.unwrap_or(project),
                &["cross_project_denied", "cross_project_probe"],
                "cross_project_403",
            );
        }
        return Err(Error::Forbidden.into());
    }
    Ok(caller)
}

async fn offer(
    State(app): State<App>,
    Path((project, thread)): Path<(String, i64)>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> std::result::Result<(StatusCode, Json<Card>), ApiError> {
    write_intent(&headers)?;
    let who = authorize_help(&app, &headers, &project, Permission::Write, "offer", None)?;
    let issuer = who.member().ok_or(Error::Forbidden)?;
    let details: Details = decode(payload)?;
    if let Err(err) = checked(&app, &project, &details) {
        if err == Error::Forbidden {
            guard::record_denied_probe(
                &app,
                &project,
                issuer,
                Some(&details.work_id),
                Surface::Help,
                "offer",
                &details.work_id,
                &["sensitive_probe"],
                "privacy_rejected",
            );
        }
        return Err(err.into());
    }
    if details.to_member == issuer
        || !app
            .0
            .access
            .permits(&details.to_member, &project, Permission::Write)
    {
        return Err(Error::Forbidden.into());
    }
    let (decision, confirmed) =
        check_help_guard(&app, &who, &headers, &project, issuer, &details.work_id, "offer")?;
    let card = {
        let mut db = app.0.database.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        thread_exists(&tx, &project, thread)?;
        if let Some(prior) = lookup(&app, &tx, &project, &details.work_id)? {
            if prior.from_member == issuer
                && prior.thread_id == thread
                && prior.details == details
                && prior
                    .proof
                    .as_ref()
                    .is_none_or(|proof| proof.check(&app, &project).is_ok())
            {
                prior
            } else {
                return Err(Error::Conflict.into());
            }
        } else {
            let content = serde_json::to_string(&details).map_err(|_| Error::Storage)?;
            tx.execute("INSERT INTO help_cards(project_id,work_id,thread_id,from_member,to_member,details,status,created_at)
                VALUES (?,?,?,?,?,?,'offered',?)", params![project,details.work_id,thread,issuer,details.to_member,content,now_sql()])?;
            enqueue(
                &tx,
                &project,
                &details.to_member,
                LinkKind::HelpOffered,
                &details.work_id,
            )?;
            tx.commit()?;
            app.0.link_changed.send_replace(());
            Card {
                card_type: "vessel-help",
                thread_id: thread,
                from_member: issuer.into(),
                details,
                status: CardStatus::Offered,
                task: None,
                proof: None,
            }.with_task(&app, &db, &project)
        }
    };
    audit_help_allowed(&app, &project, issuer, &card.details.work_id, "offer", decision, confirmed);
    Ok((StatusCode::CREATED, Json(card)))
}

impl Details {
    pub(crate) fn scope<'a>(&'a self, project: &'a str) -> ProofScope<'a> {
        ProofScope {
            project_id: project, work_id: &self.work_id, repo: &self.repo, branch: &self.branch,
            to_member: &self.to_member, criteria: &self.criteria,
        }
    }
}

impl Card {
    pub(crate) fn with_task(mut self, app: &App, db: &Connection, project: &str) -> Self {
        self.task = app.0.tasks.as_ref().and_then(|tasks| tasks.card_task(db, &self.details.scope(project)));
        self
    }

    pub(crate) fn visible(&self, app: &App, project: &str) -> bool {
        checked(app, project, &self.details).is_ok()
            && self.proof.as_ref().is_none_or(|proof| check_proof(app, project, proof).is_ok())
    }
}

#[derive(Deserialize)]
pub(crate) struct PageQuery {
    pub(crate) offset: Option<u32>,
}

impl PageQuery {
    /// 未指定 offset 的旧端仍收数组。过滤掉的行也占原窗口，不能按已展示条数续页。
    pub(crate) fn finish<T: Serialize>(&self, items: Vec<T>, limit: usize, scanned: usize) -> Json<Value> {
        let Some(offset) = self.offset else { return Json(serde_json::json!(items)) };
        let next = (scanned > limit).then(|| u64::from(offset) + limit as u64);
        Json(serde_json::json!({"items":items, "offset":offset, "limit":limit,
            "complete":items.len() == scanned, "next_offset":next}))
    }
}

async fn inbox(
    State(app): State<App>,
    Path(project): Path<String>,
    Query(page): Query<PageQuery>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, ApiError> {
    let who = authorize_help(&app, &headers, &project, Permission::Read, "inbox", None)?;
    let member = who.member().ok_or(Error::Forbidden)?;
    const LIMIT: usize = 100;
    let rows = {
        let db = app.0.database.lock()?;
        let mut statement = db.prepare("SELECT thread_id,from_member,details,status,proof FROM help_cards WHERE project_id=?1
            AND (from_member=?2 OR to_member=?2) ORDER BY (status='returned'), created_at DESC,work_id DESC LIMIT ?3 OFFSET ?4")?;
        statement.query_map(params![project, member, LIMIT as i64 + 1, page.offset.unwrap_or(0)],
            |row| Ok(card_row(row)?.with_task(&app, &db, &project)))?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    let scanned = rows.len();
    let items = rows.into_iter().take(LIMIT).filter(|card| card.visible(&app, &project)).collect();
    if app.project(&headers, &project, Permission::Read)?.member() != Some(member) {
        return Err(Error::Forbidden.into());
    }
    Ok(page.finish(items, LIMIT, scanned))
}

pub(crate) fn assigned(conn: &Connection, app: &App, project: &str, id: &str, member: &str) -> Result<Card> {
    let card = lookup(app, conn, project, id)?
        .filter(|card| card.details.to_member == member)
        .ok_or(Error::Forbidden)?;
    checked(app, project, &card.details)?;
    if let Some(proof) = &card.proof {
        proof.check(app, project)?;
    }
    Ok(card)
}

async fn accept(
    State(app): State<App>,
    Path((project, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> std::result::Result<Json<Card>, ApiError> {
    write_intent(&headers)?;
    let who = authorize_help(
        &app,
        &headers,
        &project,
        Permission::Write,
        "accept",
        Some(&id),
    )?;
    let member = who.member().ok_or(Error::Forbidden)?;
    let (decision, confirmed) =
        check_help_guard(&app, &who, &headers, &project, member, &id, "accept")?;
    let card = {
        let mut db = app.0.database.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut card = assigned(&tx, &app, &project, &id, member)?;
        match card.status {
            CardStatus::Accepted => card,
            CardStatus::Returned => return Err(Error::Conflict.into()),
            CardStatus::Offered => {
                tx.execute(
                    "UPDATE help_cards SET status='accepted' WHERE project_id=? AND work_id=?",
                    params![project, id],
                )?;
                tell_participants(&tx, &project, &card, LinkKind::HelpAccepted)?;
                tx.commit()?;
                card.status = CardStatus::Accepted;
                app.0.link_changed.send_replace(());
                card
            }
        }
    };
    audit_help_allowed(&app, &project, member, &id, "accept", decision, confirmed);
    Ok(Json(card))
}

fn retry_return(card: &Card, proof: &Proof) -> Result<bool> {
    match card.status {
        CardStatus::Accepted => Ok(false),
        CardStatus::Returned if card.proof.as_ref() == Some(proof) => Ok(true),
        _ => Err(Error::Conflict),
    }
}

pub(crate) fn migrate_launch_key(db: &mut Connection) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let exists: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM pragma_table_info('help_launches') WHERE name='launch_key')",
        [], |row| row.get(0),
    )?;
    if !exists {
        tx.execute("ALTER TABLE help_launches ADD COLUMN launch_key TEXT", [])?;
    }
    tx.commit()?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Launch {
    launch_key: String,
    agent: Option<String>,
}

async fn launch(
    State(app): State<App>,
    Path((project, id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> std::result::Result<Json<Card>, ApiError> {
    write_intent(&headers)?;
    let who = authorize_help(
        &app,
        &headers,
        &project,
        Permission::Write,
        "launch",
        Some(&id),
    )?;
    let Identity::Link(member) = &who else {
        return Err(Error::Forbidden.into());
    };
    let (decision, confirmed) =
        check_help_guard(&app, &who, &headers, &project, member, &id, "launch")?;
    let card = {
        let mut db = app.0.database.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let card = assigned(&tx, &app, &project, &id, &member)?;
        if card.status != CardStatus::Accepted {
            return Err(Error::Conflict.into());
        }
        let Launch { launch_key, agent } = decode(payload)?;
        if !(1..=128).contains(&launch_key.len())
            || !launch_key.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        {
            return Err(Error::Invalid.into());
        }
        let who = app.project(&headers, &project, Permission::Write)?;
        if !matches!(who, Identity::Link(ref id) if id == member)
            || (decision.verdict == Verdict::Confirm && !guard::confirmed_by_human(&app, &who, &headers)?)
        { return Err(Error::Forbidden.into()); }
        crate::children::launch(&tx,&project,&id,agent.as_deref())?;
        crate::execution::bind_launch(&tx, &app, &headers, &project, &id, member, &launch_key)?;
        tx.commit()?;
        card
    };
    audit_help_allowed(&app, &project, &member, &id, "launch", decision, confirmed);
    Ok(Json(card))
}

pub(crate) fn public_receipt(work: &str) -> String {
    if WORK_ID.is_match(work) { format!("{work} · 验收通过") } else { "验收通过".to_owned() }
}

async fn hand_back(
    State(app): State<App>,
    Path((project, id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> std::result::Result<Json<Card>, ApiError> {
    write_intent(&headers)?;
    let who = authorize_help(
        &app,
        &headers,
        &project,
        Permission::Write,
        "return",
        Some(&id),
    )?;
    let member = who.member().ok_or(Error::Forbidden)?;
    let proof: Proof = decode(payload)?;
    if let Err(err) = proof.check(&app, &project) {
        if err == Error::Forbidden {
            guard::record_denied_probe(
                &app,
                &project,
                member,
                Some(&id),
                Surface::Help,
                "return",
                &id,
                &["sensitive_probe"],
                "privacy_rejected",
            );
        }
        return Err(err.into());
    }
    let (decision, confirmed) =
        check_help_guard(&app, &who, &headers, &project, member, &id, "return")?;
    let card = {
        let db = app.0.database.lock()?;
        let card = assigned(&db, &app, &project, &id, member)?;
        crate::execution::check_writer(&db, &app, &headers, &project, &id, member)?;
        card
    };
    if retry_return(&card, &proof)? {
        audit_help_allowed(&app, &project, member, &id, "return", decision, confirmed);
        return Ok(Json(card));
    }
    let app_clone = app.clone();
    let project_clone = project.clone();
    let require_confirm = decision.verdict == Verdict::Confirm;
    let returned = tokio::task::spawn_blocking(move || {
        commit_return(&app_clone, &headers, &project_clone, card, proof, require_confirm)
    })
    .await
    .map_err(|_| Error::Unavailable)??;
    audit_help_allowed(&app, &project, member, &id, "return", decision, confirmed);
    Ok(Json(returned))
}

fn commit_return(
    app: &App,
    headers: &HeaderMap,
    project: &str,
    offered: Card,
    proof: Proof,
    require_confirm: bool,
) -> Result<Card> {
    let draft = &offered.details;
    let id = draft.work_id.as_str();
    let verifier = app.0.proof.as_ref().ok_or(Error::Unavailable)?;
    let recheck = verifier.verify_for_receipt(&draft.scope(project), &proof)?;
    let mut db = app.0.database.lock()?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let who = app.project(headers, project, Permission::Write)?;
    if require_confirm && !guard::confirmed_by_human(app, &who, headers)? {
        return Err(Error::Forbidden);
    }
    let mut card = assigned(&tx, app, project, id, who.member().ok_or(Error::Forbidden)?)?;
    crate::execution::check_writer(&tx, app, headers, project, id, &card.details.to_member)?;
    if retry_return(&card, &proof)? {
        return Ok(card);
    }
    if &card.details != draft || card.thread_id != offered.thread_id || card.from_member != offered.from_member {
        return Err(Error::Conflict);
    }
    recheck(&tx)?;
    crate::children::complete(&tx, project, id)?;
    let text = public_receipt(id);
    let stored = serde_json::to_string(&proof).map_err(|_| Error::Storage)?;
    tx.execute(
        "UPDATE help_cards SET status='returned',proof=? WHERE project_id=? AND work_id=?",
        params![stored, project, id],
    )?;
    tx.execute(
        "INSERT INTO card_receipt_times(project_id,work_id,proof_sha256,at) VALUES(?1,?2,?3,?4)
         ON CONFLICT(project_id,work_id) DO UPDATE SET proof_sha256=excluded.proof_sha256,at=excluded.at",
        params![project, id, crate::digest(&stored), now_sql()],
    )?;
    let has_receipt: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM chat_messages WHERE project_id=?1 AND thread_id=?2 AND kind='receipt')",
        params![project, card.thread_id],
        |row| row.get(0),
    )?;
    if !has_receipt {
        append(
            &tx,
            project,
            card.thread_id,
            "receipt",
            SYSTEM,
            &text,
            None,
        )?;
    }
    tell_participants(&tx, project, &card, LinkKind::HelpReturned)?;
    tell_project(
        app,
        &tx,
        project,
        LinkKind::ChatUpdated,
        &card.thread_id.to_string(),
    )?;
    tx.commit()?;
    drop(recheck);
    card.status = CardStatus::Returned;
    card.proof = Some(proof);
    app.0.link_changed.send_replace(());
    Ok(card)
}

pub(crate) fn valid_work_id(value: &str) -> bool {
    WORK_ID.is_match(value)
}

pub(crate) fn check_proof(app: &App, project: &str, proof: &Proof) -> Result<()> {
    proof.check(app, project)
}

pub(crate) fn list_cards_for_mcp(
    app: &App,
    project: &str,
    member: &str,
    status: Option<CardStatus>,
    limit: usize,
) -> Result<Vec<Card>> {
    let clamped = limit.clamp(1, 50);
    let fetch = (clamped * 2).min(100) as i64;
    let db = app.0.database.lock()?;
    let rows = match status {
        Some(st) => {
            let mut stmt = db.prepare(
                "SELECT thread_id,from_member,details,status,proof FROM help_cards
                 WHERE project_id=?1 AND (from_member=?2 OR to_member=?2) AND status=?3
                 ORDER BY created_at DESC, work_id DESC LIMIT ?4",
            )?;
            let out = stmt
                .query_map(params![project, member, st.as_str(), fetch], card_row)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            out
        }
        None => {
            let mut stmt = db.prepare(
                "SELECT thread_id,from_member,details,status,proof FROM help_cards
                 WHERE project_id=?1 AND (from_member=?2 OR to_member=?2)
                 ORDER BY (status='returned'), created_at DESC, work_id DESC LIMIT ?3",
            )?;
            let out = stmt
                .query_map(params![project, member, fetch], card_row)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            out
        }
    };
    Ok(rows
        .into_iter()
        .filter(|card| {
            app.safe(Some(project), &card.from_member).is_ok()
                && checked(app, project, &card.details).is_ok()
                && card
                    .proof
                    .as_ref()
                    .is_none_or(|p| p.check(app, project).is_ok())
        })
        .take(clamped)
        .collect())
}

pub(crate) fn get_card_for_mcp(
    app: &App,
    project: &str,
    work_id: &str,
    member: &str,
) -> Result<Card> {
    let card = {
        let db = app.0.database.lock()?;
        lookup(app, &db, project, work_id)?
            .filter(|card| card.from_member == member || card.details.to_member == member)
            .ok_or(Error::NotFound)?
    };
    app.safe(Some(project), &card.from_member)?;
    checked(app, project, &card.details)?;
    if let Some(proof) = &card.proof {
        proof.check(app, project)?;
    }
    Ok(card)
}

pub(crate) enum EvidenceSubmitError {
    NotAssigned,
    Privacy,
    StateConflict,
    ProofRejected,
    Unavailable,
    Core(Error),
}

pub(crate) async fn submit_evidence_for_mcp(
    app: &App,
    headers: HeaderMap,
    project: &str,
    work_id: &str,
    member: &str,
    proof: Proof,
    require_confirm: bool,
) -> std::result::Result<Card, EvidenceSubmitError> {
    let card = {
        let db = app.0.database.lock().map_err(EvidenceSubmitError::Core)?;
        let Some(card) = lookup(app, &db, project, work_id)
            .map_err(EvidenceSubmitError::Core)?
            .filter(|card| card.details.to_member == member)
        else {
            return Err(EvidenceSubmitError::NotAssigned);
        };
        crate::execution::check_writer(&db, app, &headers, project, work_id, member)
            .map_err(EvidenceSubmitError::Core)?;
        card
    };
    if let Err(err) = checked(app, project, &card.details)
        .and_then(|()| app.safe(Some(project), &card.from_member))
        .and_then(|()| {
            if let Some(existing_proof) = &card.proof {
                existing_proof.check(app, project)?;
            }
            Ok(())
        })
    {
        return Err(if err == Error::Forbidden {
            EvidenceSubmitError::Privacy
        } else {
            EvidenceSubmitError::Core(err)
        });
    }
    match retry_return(&card, &proof) {
        Ok(true) => return Ok(card),
        Ok(false) => {}
        Err(Error::Conflict) => return Err(EvidenceSubmitError::StateConflict),
        Err(err) => return Err(EvidenceSubmitError::Core(err)),
    }
    let app_clone = app.clone();
    let project_clone = project.to_owned();
    let res = tokio::task::spawn_blocking(move || {
        commit_return(
            &app_clone,
            &headers,
            &project_clone,
            card,
            proof,
            require_confirm,
        )
    })
    .await
    .map_err(|_| EvidenceSubmitError::Unavailable)?;
    match res {
        Ok(returned) => Ok(returned),
        Err(Error::Forbidden) => Err(EvidenceSubmitError::ProofRejected),
        Err(Error::Unavailable) => Err(EvidenceSubmitError::Unavailable),
        Err(Error::Conflict) => Err(EvidenceSubmitError::StateConflict),
        Err(err) => Err(EvidenceSubmitError::Core(err)),
    }
}

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/v1/projects/{project}/threads/{thread}/help", post(offer))
        .route("/v1/projects/{project}/help", get(inbox))
        .route("/v1/projects/{project}/help/{work_id}/accept", post(accept))
        .route("/v1/projects/{project}/help/{work_id}/launch", post(launch))
        .route("/v1/projects/{project}/help/{work_id}/execution",
            get(crate::execution::read).post(crate::execution::change))
        .route(
            "/v1/projects/{project}/help/{work_id}/return",
            post(hand_back),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_keeps_legacy_grants_consumed_and_preserves_keys() {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE help_launches (project_id TEXT, work_id TEXT,
            PRIMARY KEY(project_id,work_id));
            INSERT INTO help_launches VALUES ('project','legacy');").unwrap();
        migrate_launch_key(&mut db).unwrap();
        db.execute("INSERT INTO help_launches VALUES ('project','keyed','retry-id')", []).unwrap();
        migrate_launch_key(&mut db).unwrap();
        let key = |work| db.query_row(
            "SELECT launch_key FROM help_launches WHERE project_id='project' AND work_id=?", [work],
            |row| row.get::<_, Option<String>>(0),
        ).unwrap();
        assert_eq!(key("legacy"), None);
        assert_eq!(key("keyed").as_deref(), Some("retry-id"));
    }

    #[tokio::test]
    async fn link_help_actions_unlock_409_only_with_same_member_confirm_token() {
        use axum::{body::Body, http::Request};
        use http_body_util::BodyExt;
        use serde_json::json;
        use std::sync::Arc;
        use tower::ServiceExt;

        struct PassProof;
        impl ProofVerifier for PassProof {
            fn verify(&self, _: &ProofScope<'_>, _: &Proof) -> Result<()> {
                Ok(())
            }
        }

        let alice_bm = concat!("bm_", "help_fixture_alice_member_0123456789abc");
        let bob_bm = concat!("bm_", "help_fixture_bob_member_0123456789abcde");
        let bob_bvl = concat!("bvl_", "help_fixture_bob_link_0123456789abcdef");
        let cfg: crate::AccessConfig = serde_json::from_value(json!({
            "projects": {
                "alpha": { "public_engineering": true, "repos": ["demo/alpha"] },
                "beta": { "public_engineering": true, "repos": ["demo/beta"] }
            },
            "grants": { "alice": { "alpha": "write" }, "bob": { "alpha": "write", "beta": "write" } },
            "tokens": [
                { "kind": "member", "member": "alice", "sha256": crate::digest(alice_bm) },
                { "kind": "member", "member": "bob", "sha256": crate::digest(bob_bm) },
                { "kind": "link", "member": "bob", "sha256": crate::digest(bob_bvl) }
            ]
        }))
        .unwrap();
        let app = App::new(crate::Database::memory().unwrap(), cfg, crate::Outbound::default())
            .unwrap()
            .with_proof_verifier(Arc::new(PassProof))
            .unwrap();
        app.index_markdown("alpha", "docs/guide.md", "# Guide\nAlpha body", &[])
            .unwrap();
        app.index_markdown("beta", "docs/guide.md", "# Guide\nBeta body", &[])
            .unwrap();
        let ui = crate::router(app.clone());

        let send = |method: &str, uri: &str, token: &str, payload: Option<Value>, extra: &[(&str, &str)]| {
            let ui = ui.clone();
            let method = method.to_owned();
            let uri = uri.to_owned();
            let token = token.to_owned();
            let extra: Vec<(String, String)> = extra.iter().map(|(k, v)| ((*k).into(), (*v).into())).collect();
            async move {
                let mut req = Request::builder()
                    .method(method.as_str())
                    .uri(&uri)
                    .header("authorization", format!("Bearer {token}"))
                    .header("x-bridge", "1")
                    .header("content-type", "application/json");
                for (k, v) in &extra {
                    req = req.header(k.as_str(), v.as_str());
                }
                let body = payload.map_or_else(Body::empty, |v| Body::from(v.to_string()));
                let resp = ui.oneshot(req.body(body).unwrap()).await.unwrap();
                let code = resp.status().as_u16();
                let bytes = resp.into_body().collect().await.unwrap().to_bytes();
                (code, serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null))
            }
        };

        // Alice creates a thread and offers a help card to Bob.
        assert_eq!(
            send("POST", "/v1/projects/alpha/threads", alice_bm, Some(json!({"title":"T","request_id":"t1"})), &[])
                .await
                .0,
            201
        );
        let work_id = "wk-20261203-1000-beef";
        assert_eq!(
            send(
                "POST",
                "/v1/projects/alpha/threads/1/help",
                alice_bm,
                Some(json!({
                    "work_id": work_id,
                    "repo": "demo/alpha",
                    "branch": "fix/demo",
                    "goal": "Fix issue",
                    "prompt": "Check guide",
                    "criteria": ["cargo test"],
                    "to_member": "bob"
                })),
                &[],
            )
            .await
            .0,
            201
        );

        // Bob performs 5 KB reads of another project via bvl_, then accepts here -> bulk_read_then_egress
        // (Verdict::Confirm). Reads of alpha itself would not count: accepting an alpha card stays in alpha.
        for _ in 0..guard::BULK_READ_COUNT {
            assert_eq!(
                send(
                    "POST",
                    "/mcp",
                    bob_bvl,
                    Some(json!({
                        "jsonrpc": "2.0",
                        "id": 1,
                        "method": "tools/call",
                        "params": {"name": "search_kb", "arguments": {"project_id": "beta", "query": "Guide"}}
                    })),
                    &[],
                )
                .await
                .0,
                200
            );
        }

        let accept_uri = format!("/v1/projects/alpha/help/{work_id}/accept");
        // 1) bvl_ alone -> 409 needs_confirm
        let (code, body) = send("POST", &accept_uri, bob_bvl, Some(json!({})), &[]).await;
        assert_eq!(code, 409);
        assert_eq!(body["needs_confirm"], true);
        // 2) bvl_ + X-Bridge-Confirm: 1 alone MUST NOT self-confirm -> still 409
        let (code, body) = send("POST", &accept_uri, bob_bvl, Some(json!({})), &[("x-bridge-confirm", "1")]).await;
        assert_eq!(code, 409);
        assert_eq!(body["needs_confirm"], true);
        // 3) bvl_ + wrong member bm_ OR bvl_ spoof -> 403
        assert_eq!(
            send("POST", &accept_uri, bob_bvl, Some(json!({})), &[("x-bridge-confirm", "1"), ("x-bridge-confirm-token", alice_bm)])
                .await
                .0,
            403
        );
        assert_eq!(
            send("POST", &accept_uri, bob_bvl, Some(json!({})), &[("x-bridge-confirm", "1"), ("x-bridge-confirm-token", bob_bvl)])
                .await
                .0,
            403
        );
        // 4) bvl_ + X-Bridge-Confirm: 1 + Bob's valid bm_ -> 200 accepted
        let (code, card) = send(
            "POST",
            &accept_uri,
            bob_bvl,
            Some(json!({})),
            &[("x-bridge-confirm", "1"), ("x-bridge-confirm-token", bob_bm)],
        )
        .await;
        assert_eq!(code, 200);
        assert_eq!(card["status"], "accepted");

        // Launch also requires bvl_, triggers 409 without confirm token, succeeds with Bob's bm_.
        let launch_uri = format!("/v1/projects/alpha/help/{work_id}/launch");
        assert_eq!(
            send("POST", &launch_uri, bob_bvl, Some(json!({"launch_key": "k1"})), &[("x-bridge-confirm", "1")])
                .await
                .0,
            409
        );
        assert_eq!(
            send(
                "POST",
                &launch_uri,
                bob_bvl,
                Some(json!({"launch_key": "k1"})),
                &[("x-bridge-confirm", "1"), ("x-bridge-confirm-token", bob_bm)],
            )
            .await
            .0,
            200
        );

        // Bob read another project's knowledge, so returning here needs his confirmation as well. (Reads of
        // alpha itself would not: see the guard's same-project tests, owner decision 2026-12-04.)
        let return_uri = format!("/v1/projects/alpha/help/{work_id}/return");
        let proof = json!({
            "base_sha": "a".repeat(40),
            "head_sha": "b".repeat(40),
            "test_exit_code": 0,
            "diff_stat": [{"path": "src/lib.rs", "insertions": 2, "deletions": 1}],
            "review": "pass",
            "summary": "All tests pass"
        });
        assert_eq!(send("POST", &return_uri, bob_bvl, Some(proof.clone()), &[]).await.0, 409);
        let (code, returned) = send(
            "POST",
            &return_uri,
            bob_bvl,
            Some(proof.clone()),
            &[("x-bridge-confirm", "1"), ("x-bridge-confirm-token", bob_bm)],
        )
        .await;
        assert_eq!(code, 200);
        assert_eq!(returned["status"], "returned");

        // Verify confirmed_by_human is recorded in call_audit.
        let (code, audit) = send("GET", &format!("/v1/projects/alpha/audit/calls?work_id={work_id}"), bob_bm, None, &[]).await;
        assert_eq!(code, 200);
        assert!(audit.to_string().contains("confirmed_by_human"));

        // Verdict::Block (after sensitive_probe) CANNOT be bypassed even with valid confirm token.
        assert_eq!(
            send(
                "POST",
                "/mcp",
                bob_bvl,
                Some(json!({
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": "tools/call",
                    "params": {"name": "search_kb", "arguments": {"project_id": "alpha", "query": "/home/secret/.env"}}
                })),
                &[],
            )
            .await
            .0,
            403
        );
        let (code, blk) = send(
            "POST",
            &return_uri,
            bob_bvl,
            Some(proof),
            &[("x-bridge-confirm", "1"), ("x-bridge-confirm-token", bob_bm)],
        )
        .await;
        assert_eq!(code, 403);
        assert!(blk["risk_flags"].as_array().unwrap().iter().any(|f| f == "sensitive_probe_escalation"));
    }

    #[tokio::test]
    async fn re_return_after_rebase_does_not_duplicate_receipt_message() {
        use std::sync::Arc;
        use axum::{body::Body, http::Request};
        use http_body_util::BodyExt;
        use serde_json::json;
        use tower::ServiceExt;

        struct PassProof;
        impl ProofVerifier for PassProof {
            fn verify(&self, _: &ProofScope<'_>, _: &Proof) -> Result<()> {
                Ok(())
            }
        }

        let alice_bm = concat!("bm_", "help_rebase_alice_member_0123456789abc");
        let bob_bvl = concat!("bvl_", "help_rebase_bob_link_0123456789abcdef");
        let cfg: crate::AccessConfig = serde_json::from_value(json!({
            "projects": { "alpha": { "public_engineering": true, "repos": ["demo/alpha"] } },
            "grants": { "alice": { "alpha": "write" }, "bob": { "alpha": "write" } },
            "tokens": [
                { "kind": "member", "member": "alice", "sha256": crate::digest(alice_bm) },
                { "kind": "link", "member": "bob", "sha256": crate::digest(bob_bvl) }
            ]
        }))
        .unwrap();
        let app = App::new(crate::Database::memory().unwrap(), cfg, crate::Outbound::default())
            .unwrap()
            .with_proof_verifier(Arc::new(PassProof))
            .unwrap();
        let ui = crate::router(app.clone());
        let send = |method: &str, uri: &str, token: &str, payload: Option<Value>| {
            let ui = ui.clone();
            let method = method.to_owned();
            let uri = uri.to_owned();
            let token = token.to_owned();
            async move {
                let req = Request::builder()
                    .method(method.as_str())
                    .uri(&uri)
                    .header("authorization", format!("Bearer {token}"))
                    .header("x-bridge", "1")
                    .header("content-type", "application/json");
                let body = payload.map_or_else(Body::empty, |v| Body::from(v.to_string()));
                let resp = ui.oneshot(req.body(body).unwrap()).await.unwrap();
                let code = resp.status().as_u16();
                let bytes = resp.into_body().collect().await.unwrap().to_bytes();
                (code, serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null))
            }
        };

        assert_eq!(send("POST", "/v1/projects/alpha/threads", alice_bm, Some(json!({"title":"T","request_id":"t1"}))).await.0, 201);
        let work_id = "wk-20261204-1200-beef";
        assert_eq!(
            send(
                "POST",
                "/v1/projects/alpha/threads/1/help",
                alice_bm,
                Some(json!({
                    "work_id": work_id,
                    "repo": "demo/alpha",
                    "branch": "handback/bob/wk-20261204-1200-beef",
                    "goal": "Fix issue",
                    "prompt": "Check guide",
                    "criteria": ["cargo test"],
                    "to_member": "bob"
                })),
            )
            .await
            .0,
            201
        );
        assert_eq!(send("POST", &format!("/v1/projects/alpha/help/{work_id}/accept"), bob_bvl, None).await.0, 200);

        let return_uri = format!("/v1/projects/alpha/help/{work_id}/return");
        let proof_h1 = json!({
            "base_sha": "1".repeat(40),
            "head_sha": "2".repeat(40),
            "test_exit_code": 0,
            "diff_stat": [{"path": "src/lib.rs", "insertions": 2, "deletions": 1}],
            "review": "pass",
            "summary": "First attempt"
        });
        let (code, first) = send("POST", &return_uri, bob_bvl, Some(proof_h1)).await;
        assert_eq!((code, first["status"].as_str()), (200, Some("returned")), "{first}");

        let receipt_count = || -> i64 {
            app.0.database.lock().unwrap().query_row(
                "SELECT count(*) FROM chat_messages WHERE project_id='alpha' AND thread_id=1 AND kind='receipt'",
                [],
                |row| row.get(0),
            ).unwrap()
        };
        assert_eq!(receipt_count(), 1);

        // 模拟 Pod::rebase 将已交回的卡重置回 accepted / proof=NULL。
        app.0.database.lock().unwrap().execute(
            "UPDATE help_cards SET status='accepted', proof=NULL WHERE project_id='alpha' AND work_id=?1 AND status='returned'",
            params![work_id],
        ).unwrap();

        let proof_h2 = json!({
            "base_sha": "3".repeat(40),
            "head_sha": "4".repeat(40),
            "test_exit_code": 0,
            "diff_stat": [{"path": "src/lib.rs", "insertions": 2, "deletions": 1}],
            "review": "pass",
            "summary": "Rebased attempt"
        });
        let (code, second) = send("POST", &return_uri, bob_bvl, Some(proof_h2)).await;
        assert_eq!(code, 200, "{second}");
        assert_eq!(second["status"], "returned");
        assert_eq!(second["proof"]["head_sha"], "4".repeat(40));
        // 重交后话题里依然只有 1 条回执，不重复刷屏。
        assert_eq!(receipt_count(), 1);
    }
}
