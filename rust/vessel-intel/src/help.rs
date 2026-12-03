use std::{
    collections::BTreeSet,
    path::{Path as FsPath, PathBuf},
    sync::LazyLock,
};
#[cfg(unix)]
use std::{fs, io::Read};

use axum::{
    Json, Router,
    extract::{Path, State},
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
struct Details {
    work_id: String,
    repo: String,
    branch: String,
    goal: String,
    prompt: String,
    criteria: Vec<String>,
    to_member: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum CardStatus {
    Offered,
    Accepted,
    Returned,
}

#[derive(Serialize)]
struct Card {
    card_type: &'static str,
    thread_id: i64,
    from_member: String,
    #[serde(flatten)]
    details: Details,
    status: CardStatus,
    proof: Option<Proof>,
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

fn card_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Card> {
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
        thread_id: row.get(0)?,
        from_member: row.get(1)?,
        details: parse(2, &row.get::<_, String>(2)?)?,
        status,
        proof,
    })
}

fn lookup(conn: &Connection, project: &str, work_id: &str) -> Result<Option<Card>> {
    if !WORK_ID.is_match(work_id) {
        return Err(Error::Invalid);
    }
    conn.query_row("SELECT thread_id,from_member,details,status,proof FROM help_cards WHERE project_id=? AND work_id=?",
        params![project,work_id], card_row).optional().map_err(Into::into)
}

fn checked(app: &App, project: &str, card: &Details) -> Result<()> {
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

fn check_help_guard(
    app: &App,
    caller: &Identity,
    headers: &HeaderMap,
    project: &str,
    member: &str,
    work_id: &str,
    action: &str,
) -> std::result::Result<(GuardDecision, bool), ApiError> {
    let confirmed = guard::confirmed_header(caller, headers);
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

fn audit_help_allowed(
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

fn authorize_help(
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
        if let Some(prior) = lookup(&tx, &project, &details.work_id)? {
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
                proof: None,
            }
        }
    };
    audit_help_allowed(&app, &project, issuer, &card.details.work_id, "offer", decision, confirmed);
    Ok((StatusCode::CREATED, Json(card)))
}

async fn inbox(
    State(app): State<App>,
    Path(project): Path<String>,
    headers: HeaderMap,
) -> std::result::Result<Json<Vec<Card>>, ApiError> {
    let who = authorize_help(&app, &headers, &project, Permission::Read, "inbox", None)?;
    let member = who.member().ok_or(Error::Forbidden)?;
    let db = app.0.database.lock()?;
    let mut statement = db.prepare("SELECT thread_id,from_member,details,status,proof FROM help_cards WHERE project_id=?1
        AND (from_member=?2 OR to_member=?2) ORDER BY (status='returned'), created_at DESC,work_id DESC LIMIT 100")?;
    let rows = statement
        .query_map(params![project, member], card_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(Json(
        rows.into_iter()
            .filter(|card| {
                checked(&app, &project, &card.details).is_ok()
                    && card
                        .proof
                        .as_ref()
                        .is_none_or(|p| p.check(&app, &project).is_ok())
            })
            .collect(),
    ))
}

fn assigned(conn: &Connection, app: &App, project: &str, id: &str, member: &str) -> Result<Card> {
    let card = lookup(conn, project, id)?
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
        let Launch { launch_key } = decode(payload)?;
        if !(1..=128).contains(&launch_key.len())
            || !launch_key.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        {
            return Err(Error::Invalid.into());
        }
        tx.execute(
            "INSERT INTO help_launches(project_id,work_id,launch_key) VALUES (?,?,?) ON CONFLICT DO NOTHING",
            params![project, id, launch_key],
        )?;
        let stored: Option<String> = tx.query_row(
            "SELECT launch_key FROM help_launches WHERE project_id=? AND work_id=?",
            params![project, id], |row| row.get(0),
        )?;
        // Legacy grants may already have started locally and have no key to replay.
        if stored.as_deref() != Some(&launch_key) {
            return Err(Error::Conflict.into());
        }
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
        assigned(&db, &app, &project, &id, member)?
    };
    if retry_return(&card, &proof)? {
        audit_help_allowed(&app, &project, member, &id, "return", decision, confirmed);
        return Ok(Json(card));
    }
    let app_clone = app.clone();
    let project_clone = project.clone();
    let returned = tokio::task::spawn_blocking(move || {
        commit_return(&app_clone, &headers, &project_clone, card, proof)
    })
    .await
    .map_err(|_| Error::Unavailable)??;
    audit_help_allowed(&app, &project, member, &id, "return", decision, confirmed);
    Ok(Json(returned))
}

fn commit_return(app: &App, headers: &HeaderMap, project: &str, offered: Card, proof: Proof) -> Result<Card> {
    let draft = &offered.details;
    let id = draft.work_id.as_str();
    let verifier = app.0.proof.as_ref().ok_or(Error::Unavailable)?;
    let recheck = verifier.verify_for_receipt(&ProofScope {
        project_id: project, work_id: id, repo: &draft.repo, branch: &draft.branch,
        to_member: &draft.to_member, criteria: &draft.criteria,
    }, &proof)?;
    let mut db = app.0.database.lock()?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let who = app.project(headers, project, Permission::Write)?;
    let mut card = assigned(&tx, app, project, id, who.member().ok_or(Error::Forbidden)?)?;
    if retry_return(&card, &proof)? {
        return Ok(card);
    }
    if &card.details != draft || card.thread_id != offered.thread_id || card.from_member != offered.from_member {
        return Err(Error::Conflict);
    }
    recheck(&tx)?;
    let text = public_receipt(id);
    let stored = serde_json::to_string(&proof).map_err(|_| Error::Storage)?;
    tx.execute(
        "UPDATE help_cards SET status='returned',proof=? WHERE project_id=? AND work_id=?",
        params![stored, project, id],
    )?;
    append(
        &tx,
        project,
        card.thread_id,
        "receipt",
        SYSTEM,
        &text,
        None,
    )?;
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

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/v1/projects/{project}/threads/{thread}/help", post(offer))
        .route("/v1/projects/{project}/help", get(inbox))
        .route("/v1/projects/{project}/help/{work_id}/accept", post(accept))
        .route("/v1/projects/{project}/help/{work_id}/launch", post(launch))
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
}
