//! A launch is proof of ownership, never proof that a local process is still alive.
use axum::{
    Json,
    extract::{Path, State},
    http::HeaderMap,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    App, Error, Identity, Permission, Policy, ReceiptCheck, Result, decode, digest,
    guard::{self, ApiError, Verdict},
    help::{CardStatus, assigned, audit_help_allowed, authorize_help, check_help_guard},
    now_sql, write_intent,
};

pub struct ExecutionSource<'a> {
    pub base_sha: String,
    pub head_sha: String,
    pub paths: Vec<String>,
    pub recheck: ReceiptCheck<'a>,
}

fn device(app: &App, headers: &HeaderMap, member: &str) -> Result<String> {
    let Policy::Embedded(host) = &app.0.access else {
        return Err(Error::Forbidden);
    };
    host.link_device(headers, member)
}

struct Execution {
    member: String,
    owner: String,
    round: i64,
    target: Option<String>,
    key_hash: Option<String>,
    snapshot: Option<String>,
    transfer_id: Option<String>,
    released: bool,
    failed: bool,
    updated: i64,
}

fn load(db: &Connection, project: &str, work: &str) -> Result<Option<Execution>> {
    Ok(db.query_row(
        "SELECT member,owner_device,round,target_device,target_key_sha256,target_sha,released,updated_at,transfer_id,
         COALESCE((SELECT failed FROM card_children c WHERE c.project_id=e.project_id AND c.work_id=e.work_id),0)
         FROM help_executions e WHERE project_id=?1 AND work_id=?2", params![project,work],
        |row| Ok(Execution {
            member: row.get(0)?, owner: row.get(1)?, round: row.get(2)?, target: row.get(3)?,
            key_hash: row.get(4)?, snapshot: row.get(5)?, released: row.get(6)?, updated: row.get(7)?, transfer_id: row.get(8)?, failed: row.get(9)?,
        }),
    ).optional()?)
}

impl Execution {
    fn check_round(&self, headers: &HeaderMap) -> Result<()> {
        let supplied = guard::single_header(headers, "x-bridge-execution-round")?;
        if self.released
            || self.failed
            || match supplied {
                Some(value) => value != self.round.to_string(),
                None => self.round != 1,
            }
        {
            return Err(Error::Conflict);
        }
        Ok(())
    }

    fn check_writer(&self, app: &App, headers: &HeaderMap, member: &str) -> Result<()> {
        if member != self.member || device(app, headers, member)? != self.owner {
            return Err(Error::Forbidden);
        }
        self.check_round(headers)
    }
}

/// Caller holds the same SQLite write transaction as the card mutation.
pub(crate) fn check_writer(
    db: &Connection,
    app: &App,
    headers: &HeaderMap,
    project: &str,
    work: &str,
    member: &str,
) -> Result<()> {
    if let Some(row) = load(db, project, work)? {
        row.check_writer(app, headers, member)
    } else {
        crate::children::unlaunched(db, project, work)
    }
}

pub(crate) fn check_parent(
    db: &Connection,
    app: &App,
    headers: &HeaderMap,
    project: &str,
    work: &str,
    member: &str,
    round: i64,
) -> Result<()> {
    let state = load(db, project, work)?.ok_or(Error::Conflict)?;
    if state.member != member || state.owner != device(app, headers, member)? {
        return Err(Error::Forbidden);
    }
    if state.round != round || state.target.is_some() || state.failed || state.released {
        return Err(Error::Conflict);
    }
    Ok(())
}

/// Pod requests already authenticate the member. After a transfer they must also
/// match the exact new launch. Independent reviewers and testers keep their own ACL.
pub fn check_pod_execution(
    db: &Connection,
    headers: &HeaderMap,
    project: &str,
    work: &str,
    member: &str,
) -> Result<()> {
    let enabled: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='help_executions')",
        [],
        |r| r.get(0),
    )?;
    if !enabled {
        return Ok(());
    }
    let Some(row) = load(db, project, work)? else {
        return crate::children::unlaunched(db, project, work);
    };
    if row.member != member {
        return Err(Error::Forbidden);
    }
    row.check_round(headers)?;
    let key = guard::single_header(headers, "x-bridge-launch-key")?;
    if row.round == 1 && key.is_none() {
        return Ok(());
    }
    if !matches_key(db, project, work, key.ok_or(Error::Forbidden)?)? {
        return Err(Error::Forbidden);
    }
    Ok(())
}

fn matches_key(db: &Connection, project: &str, work: &str, key: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM help_launches WHERE project_id=?1 AND work_id=?2 AND launch_key=?3)",
        params![project,work,key], |r| r.get(0),
    )?)
}

pub(crate) fn bind_launch(
    db: &Connection,
    app: &App,
    headers: &HeaderMap,
    project: &str,
    work: &str,
    member: &str,
    key: &str,
) -> Result<()> {
    let inserted = db.execute(
        "INSERT INTO help_launches(project_id,work_id,launch_key) VALUES (?,?,?) ON CONFLICT DO NOTHING",
        params![project,work,key],
    )?;
    if inserted == 0 && !matches_key(db, project, work, key)? {
        return Err(Error::Conflict);
    }
    if matches!(app.0.access, Policy::Standalone(_)) {
        return Ok(());
    }
    if inserted == 1 {
        db.execute(
            "INSERT INTO help_executions(project_id,work_id,member,owner_device,round,updated_at,released)
             VALUES (?1,?2,?3,?4,1,?5,0)",
            params![project,work,member,device(app,headers,member)?,now_sql()],
        )?;
    }
    // A historical launch key contains no authenticated device. Never adopt one.
    load(db, project, work)?
        .ok_or(Error::Conflict)?
        .check_writer(app, headers, member)
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
enum Change {
    Fail {
        round: i64,
        head_sha: String,
        stopped: bool,
    },
    Retry {
        round: i64,
        head_sha: String,
        launch_key: String,
    },
    Prepare {
        round: i64,
        head_sha: String,
        launch_key: String,
    },
    Release {
        transfer_id: String,
        round: i64,
        head_sha: String,
        target_device: String,
        clean: bool,
        stopped: bool,
    },
    Claim {
        transfer_id: String,
        round: i64,
        head_sha: String,
        launch_key: String,
    },
    Cancel {
        transfer_id: String,
        round: i64,
        head_sha: String,
        target_device: String,
    },
}

impl Change {
    fn name(&self) -> &'static str {
        match self {
            Self::Fail { .. } => "child_fail",
            Self::Retry { .. } => "child_retry",
            Self::Prepare { .. } => "execution_prepare",
            Self::Release { .. } => "execution_release",
            Self::Claim { .. } => "execution_claim",
            Self::Cancel { .. } => "execution_cancel",
        }
    }
}

impl Execution {
    fn change(
        &mut self,
        db: &Connection,
        project: &str,
        work: &str,
        device: &str,
        head: &str,
        action: Change,
    ) -> Result<()> {
        let old_round = self.round;
        let old_owner = self.owner.clone();
        let prepared = |id: &str, round: i64, sha: &str| {
            round == old_round
                && self.snapshot.as_deref() == Some(sha)
                && self.transfer_id.as_deref() == Some(id)
        };
        if self.failed && !matches!(action, Change::Retry { .. }) {
            return Err(Error::Conflict);
        }
        match action {
            Change::Fail {
                round,
                head_sha,
                stopped,
            } => {
                if !stopped
                    || round != self.round
                    || head_sha != head
                    || device != self.owner
                    || self.target.is_some()
                {
                    return Err(Error::Conflict);
                }
                crate::children::failure(db, project, work, true)?;
                self.failed = true;
            }
            Change::Retry {
                round,
                head_sha,
                launch_key,
            } => {
                if !self.failed
                    || round != self.round
                    || head_sha != head
                    || device != self.owner
                    || self.target.is_some()
                    || matches_key(db, project, work, &launch_key)?
                {
                    return Err(Error::Conflict);
                }
                crate::children::failure(db, project, work, false)?;
                self.rotate(db, project, work, &launch_key)?;
                self.failed = false;
            }
            Change::Prepare {
                round,
                head_sha,
                launch_key,
            } => {
                if launch_key.len() != 32 || !launch_key.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(Error::Invalid);
                }
                let key_hash = digest(&launch_key);
                if self.target.as_deref() == Some(device)
                    && self.key_hash.as_ref() == Some(&key_hash)
                    && round == old_round
                    && self.snapshot.as_ref() == Some(&head_sha)
                    && head_sha == head
                {
                    return Ok(());
                }
                if round != old_round
                    || head_sha != head
                    || device == old_owner
                    || self.target.is_some()
                    || matches_key(db, project, work, &launch_key)?
                {
                    return Err(Error::Conflict);
                }
                self.target = Some(device.to_owned());
                self.snapshot = Some(head_sha);
                self.key_hash = Some(key_hash);
                // A cancelled request might be retried with the very same key, device, round and SHA.
                self.transfer_id =
                    Some(db.query_row("SELECT lower(hex(randomblob(16)))", [], |row| row.get(0))?);
            }
            Change::Release {
                transfer_id,
                round,
                head_sha,
                target_device,
                clean,
                stopped,
            } => {
                if !clean
                    || !stopped
                    || self.released
                    || device != old_owner
                    || head_sha != head
                    || !prepared(&transfer_id, round, &head_sha)
                    || self.target.as_ref() != Some(&target_device)
                {
                    return Err(Error::Conflict);
                }
                self.released = true;
            }
            Change::Claim {
                transfer_id,
                round,
                head_sha,
                launch_key,
            } => {
                if !self.released
                    || self.target.as_deref() != Some(device)
                    || head_sha != head
                    || !prepared(&transfer_id, round, &head_sha)
                    || self.key_hash.as_ref() != Some(&digest(&launch_key))
                {
                    return Err(Error::Conflict);
                }
                self.rotate(db, project, work, &launch_key)?;
                self.owner = device.to_owned();
                self.clear_transfer();
            }
            Change::Cancel {
                transfer_id,
                round,
                head_sha,
                target_device,
            } => {
                // Even if Git moved, the original device can withdraw this exact unclaimed offer.
                if device != old_owner
                    || !prepared(&transfer_id, round, &head_sha)
                    || self.target.as_ref() != Some(&target_device)
                {
                    return Err(Error::Conflict);
                }
                self.clear_transfer();
            }
        }
        self.updated = now_sql();
        let changed = db.execute(
            "UPDATE help_executions SET owner_device=?5, round=?6, target_device=?7, target_key_sha256=?8,
             target_sha=?9, released=?10, updated_at=?11, transfer_id=?12 WHERE project_id=?1 AND work_id=?2 AND owner_device=?3 AND round=?4",
            params![project,work,old_owner,old_round,self.owner,self.round,self.target,self.key_hash,
                self.snapshot,self.released,self.updated,self.transfer_id],
        )?;
        if changed != 1 {
            return Err(Error::Conflict);
        }
        Ok(())
    }

    fn rotate(&mut self, db: &Connection, project: &str, work: &str, key: &str) -> Result<()> {
        if key.len() != 32 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::Invalid);
        }
        if db.execute(
            "UPDATE help_launches SET launch_key=?3 WHERE project_id=?1 AND work_id=?2",
            params![project, work, key],
        )? != 1
        {
            return Err(Error::Conflict);
        }
        self.round = self.round.checked_add(1).ok_or(Error::Conflict)?;
        Ok(())
    }

    fn clear_transfer(&mut self) {
        self.target = None;
        self.transfer_id = None;
        self.snapshot = None;
        self.key_hash = None;
        self.released = false;
    }
}

fn execute(
    app: &App,
    headers: &HeaderMap,
    project: &str,
    work: &str,
    member: &str,
    change: Option<Change>,
    confirm: bool,
) -> Result<Value> {
    let before = {
        let db = app.0.database.lock()?;
        let card = assigned(&db, app, project, work, member)?;
        let granted: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM help_launches WHERE project_id=?1 AND work_id=?2)",
            params![project, work],
            |r| r.get(0),
        )?;
        if !granted {
            return Err(Error::NotFound);
        }
        if card.task != Some(true) || load(&db, project, work)?.is_none() {
            return Err(Error::Conflict);
        }
        card
    };
    let tasks = app.0.tasks.as_ref().ok_or(Error::Unavailable)?;
    let source = tasks.execution_source(&before.details.scope(project))?;
    let mut db = app.0.database.lock()?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let who = app.project(headers, project, Permission::Write)?;
    if !matches!(&who, Identity::Link(id) if id == member)
        || (confirm && !guard::confirmed_by_human(app, &who, headers)?)
    {
        return Err(Error::Forbidden);
    }
    let device = device(app, headers, member)?;
    let card = assigned(&tx, app, project, work, member)?;
    if card.details != before.details || card.task != Some(true) {
        return Err(Error::Conflict);
    }
    (source.recheck)(&tx)?;
    let mut state = load(&tx, project, work)?.ok_or(Error::Conflict)?;
    if state.member != member {
        return Err(Error::Forbidden);
    }
    if let Some(action) = change {
        if card.status != CardStatus::Accepted {
            return Err(Error::Conflict);
        }
        state.change(&tx, project, work, &device, &source.head_sha, action)?;
    }
    for label in [Some(&device), Some(&state.owner), state.target.as_ref()]
        .into_iter()
        .flatten()
    {
        app.safe(Some(project), label)?;
    }
    let phase = if state.failed {
        "failed"
    } else if state.released {
        "released"
    } else if state.target.is_some() {
        "prepared"
    } else {
        "active"
    };
    let result = json!({
        "project_id":project,"work_id":work,"role":"worker","member":member,"device":device,
        "owner_device":state.owner,"round":state.round,"updated_at":state.updated,
        "phase":phase,"target_device":state.target,"target_sha":state.snapshot,"transfer_id":state.transfer_id,
        "head_sha":source.head_sha,"base_sha":source.base_sha,
        "can_write":card.status == CardStatus::Accepted && !state.failed && !state.released && state.owner == device,
    });
    tx.commit()?;
    Ok(result)
}

pub(crate) async fn read(
    State(app): State<App>,
    Path((project, work)): Path<(String, String)>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, ApiError> {
    handle(app, headers, project, work, None).await
}

pub(crate) async fn change(
    State(app): State<App>,
    Path((project, work)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> std::result::Result<Json<Value>, ApiError> {
    write_intent(&headers)?;
    handle(app, headers, project, work, Some(decode(body)?)).await
}

async fn handle(
    app: App,
    headers: HeaderMap,
    project: String,
    work: String,
    change: Option<Change>,
) -> std::result::Result<Json<Value>, ApiError> {
    let action = change.as_ref().map_or("execution", Change::name);
    let who = authorize_help(
        &app,
        &headers,
        &project,
        Permission::Write,
        action,
        Some(&work),
    )?;
    let Identity::Link(member) = &who else {
        return Err(Error::Forbidden.into());
    };
    let decision = change
        .as_ref()
        .map(|_| check_help_guard(&app, &who, &headers, &project, member, &work, action))
        .transpose()?;
    let confirm = decision
        .as_ref()
        .is_some_and(|(d, _)| d.verdict == Verdict::Confirm);
    let result = {
        let (app, project, work, member) =
            (app.clone(), project.clone(), work.clone(), member.clone());
        tokio::task::spawn_blocking(move || {
            execute(&app, &headers, &project, &work, &member, change, confirm)
        })
        .await
        .map_err(|_| Error::Unavailable)??
    };
    if let Some((decision, confirmed)) = decision {
        audit_help_allowed(&app, &project, member, &work, action, decision, confirmed);
    }
    Ok(Json(result))
}
