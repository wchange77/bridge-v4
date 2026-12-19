//! Only the first successful claim returns text. A lost response is reconciled
//! against the worker's own journal, never converted into a second delivery.
mod messages;
use super::{Action, Grant, Online, Side, Worker, id};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::time::Instant;
use vessel_intel::{Error, Privacy, Result, digest};

const WAIT_MS: i64 = 10 * 60_000;
const MAX_WAITING: i64 = 32;
const MAX_RECEIPTS: i64 = 100_000;
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS crush_runs_v1 (
    id TEXT PRIMARY KEY NOT NULL,
    grant_stamp TEXT NOT NULL,
    offer TEXT NOT NULL,
    signature TEXT NOT NULL,
    status TEXT NOT NULL CHECK(status IN (
        'queued','preparing','running','done','cancelled','rejected','unknown','expired')),
    prompt TEXT,
    instance TEXT,
    created INTEGER NOT NULL,
    updated INTEGER NOT NULL,
    CHECK ((status='queued')=(prompt IS NOT NULL))
);
CREATE INDEX IF NOT EXISTS crush_runs_recent_v1 ON crush_runs_v1(grant_stamp,updated DESC,id DESC);
CREATE INDEX IF NOT EXISTS crush_runs_wait_v1 ON crush_runs_v1(status,created);
CREATE INDEX IF NOT EXISTS crush_runs_offer_v1 ON crush_runs_v1(offer,status,created);
";

pub(super) fn db_error(_: rusqlite::Error) -> Error {
    Error::Unavailable
}

fn receipt(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    Ok(
        json!({"id":row.get::<_,String>(0)?, "status":row.get::<_,String>(1)?,
        "created":row.get::<_,i64>(2)?, "updated":row.get::<_,i64>(3)?}),
    )
}

fn get(db: &Connection, grant: &Grant, key: &str) -> Result<Value> {
    db.query_row(
        "SELECT id,status,created,updated FROM crush_runs_v1 WHERE id=?1 AND grant_stamp=?2",
        params![key, grant.stamp],
        receipt,
    )
    .optional()
    .map_err(db_error)?
    .ok_or(Error::Forbidden)
}

fn require_side(grant: &Grant, required: Side) -> Result<()> {
    if grant.side != required {
        return Err(Error::Forbidden);
    }
    Ok(())
}

fn check_worker(grant: &Grant, online: &Option<Online>, worker: &Worker) -> Result<String> {
    require_side(grant, Side::Worker)?;
    worker.validate()?;
    if online.as_ref().is_none_or(|row| row.worker != *worker) {
        return Err(Error::Forbidden);
    }
    Ok(worker.offer(grant))
}

fn valid_text(text: &str, privacy: &Privacy) -> Result<()> {
    if text.trim().is_empty()
        || text.len() > 8192
        || text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err(Error::Invalid);
    }
    privacy.check(text, &[])
}

fn once(rows: rusqlite::Result<usize>) -> Result<()> {
    if rows.map_err(db_error)? != 1 {
        return Err(Error::Forbidden);
    }
    Ok(())
}

fn enqueue(
    db: &Connection,
    grant: &Grant,
    online: &Option<Online>,
    id: &str,
    offer: &str,
    text: &str,
    signature: &str,
    when: i64,
) -> Result<Value> {
    let prior: Option<String> = db
        .query_row(
            "SELECT signature FROM crush_runs_v1 WHERE id=?1",
            [id],
            |r| r.get(0),
        )
        .optional()
        .map_err(db_error)?;
    if let Some(old) = prior {
        if old != signature {
            return Err(Error::Forbidden);
        }
        return Ok(json!({"duplicate":true,"receipt":get(db,grant,id)?}));
    }
    if online
        .as_ref()
        .is_none_or(|row| !row.ready || row.worker.offer(grant) != offer)
    {
        return Err(Error::Forbidden);
    }
    let count: i64 = db
        .query_row(
            "SELECT count(*) FROM crush_runs_v1 WHERE offer=?1
                AND status IN ('queued','preparing','running')",
            [offer],
            |row| row.get(0),
        )
        .map_err(db_error)?;
    let total: i64 = db
        .query_row("SELECT count(*) FROM crush_runs_v1", [], |r| r.get(0))
        .map_err(db_error)?;
    // Never evict idempotency records to make a retry appear new.
    if count >= MAX_WAITING || total >= MAX_RECEIPTS {
        return Err(Error::Unavailable);
    }
    once(db.execute(
        "INSERT INTO crush_runs_v1
                (id,grant_stamp,offer,signature,status,prompt,created,updated)
                VALUES (?1,?2,?3,?4,'queued',?5,?6,?6)",
        params![id, grant.stamp, offer, signature, text, when],
    ))?;
    Ok(json!({"duplicate":false,"receipt":get(db,grant,id)?}))
}

pub(super) fn apply(
    db: &rusqlite::Transaction<'_>,
    grant: &Grant,
    online: &mut Option<Online>,
    action: Action,
    privacy: &Privacy,
    now: Instant,
    when: i64,
) -> Result<Value> {
    use Action::*;
    db.execute_batch(SCHEMA).map_err(db_error)?;
    db.execute_batch(messages::SCHEMA).map_err(db_error)?;
    // Expiry is for instructions that have not crossed the start barrier.
    // A live or uncertain native execution must never be recycled on a timer.
    db.execute(
        "UPDATE crush_runs_v1 SET status='expired',prompt=NULL,updated=max(updated,?1)
        WHERE status IN ('queued','preparing') AND (created<=?2 OR created>?1)",
        params![when, when - WAIT_MS],
    )
    .map_err(db_error)?;
    let key = match &action {
        Letter { id, .. }
        | Post { id, .. }
        | Get { id }
        | Submit { id, .. }
        | Cancel { id }
        | Claim { id, .. }
        | Start { id, .. }
        | Finish { id, .. } => Some(id),
        _ => None,
    };
    if key.is_some_and(|key| !id(key)) {
        return Err(Error::Invalid);
    }
    match action {
        Recent {} => {
            let mut recent = db
                .prepare(
                    "SELECT id,status,created,updated FROM crush_runs_v1
                WHERE grant_stamp=?1 ORDER BY updated DESC,id DESC LIMIT 50",
                )
                .map_err(db_error)?;
            let rows = recent
                .query_map([&grant.stamp], receipt)
                .map_err(db_error)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(db_error)?;
            Ok(json!({"runs":rows}))
        }
        Get { id } => get(db, grant, &id),
        Submit { id, text, offer } => {
            require_side(grant, Side::Sender)?;
            valid_text(&text, privacy)?;
            if !crate::pow::sha256(&offer) {
                return Err(Error::Invalid);
            }
            let signature =
                digest(&json!(["crush-run-v1", id, grant.stamp, offer, text]).to_string());
            enqueue(db, grant, online, &id, &offer, &text, &signature, when)
        }
        Stream { stream } => messages::observe(db, grant, online, &stream),
        Sync { stream, after } => messages::sync(db, grant, &stream, after),
        Letter { stream, id } => messages::letter(db, grant, &stream, &id),
        Post {
            stream,
            epoch,
            previous,
            id,
            offer,
            text,
            copy,
        } => {
            valid_text(&text, privacy)?;
            messages::post(
                db,
                grant,
                online,
                messages::Post {
                    stream,
                    epoch,
                    previous,
                    id,
                    offer,
                    text,
                    copy,
                },
                when,
            )
        }
        Cancel { id } => {
            require_side(grant, Side::Sender)?;
            let prior = get(db, grant, &id)?;
            if prior["status"] == "cancelled" {
                return Ok(prior);
            }
            once(db.execute(
                "UPDATE crush_runs_v1 SET status='cancelled',prompt=NULL,updated=max(updated,?3)
                WHERE id=?1 AND grant_stamp=?2 AND status IN ('queued','preparing')",
                params![id, grant.stamp, when],
            ))?;
            get(db, grant, &id)
        }
        Pulse {
            worker,
            ready,
            previous,
        } => {
            require_side(grant, Side::Worker)?;
            worker.validate()?;
            if worker.stream.is_some() && worker.stream != grant.stream {
                return Err(Error::Forbidden);
            }
            if online.as_ref().is_some_and(|row| row.worker != worker) {
                return Err(Error::Forbidden);
            }
            let offer = worker.offer(grant);
            if previous.is_some_and(|v| v != offer) {
                return Err(Error::Forbidden);
            }
            let next = db
                .query_row(
                    "SELECT id,status,created,updated FROM crush_runs_v1
                WHERE grant_stamp=?1 AND offer=?2 AND status IN ('queued','preparing','running')
                AND (?3 OR status<>'queued') ORDER BY (status='queued'),created,rowid LIMIT 1",
                    params![grant.stamp, offer, ready],
                    receipt,
                )
                .optional()
                .map_err(db_error)?;
            *online = Some(Online {
                worker,
                seen: now,
                ready,
            });
            Ok(json!({"offer":offer,"next":next}))
        }
        Stop { worker } => {
            let offer = check_worker(grant, online, &worker)?;
            let cancelled = db.execute("UPDATE crush_runs_v1 SET status='cancelled',prompt=NULL,updated=max(updated,?3)
                WHERE grant_stamp=?1 AND offer=?2 AND status IN ('queued','preparing')",
                params![grant.stamp,offer,when]).map_err(db_error)?;
            *online = None;
            Ok(json!({"stopped":true,"cancelled":cancelled}))
        }
        Claim { id, worker } => {
            if !online.as_ref().is_some_and(|row| row.ready) {
                return Err(Error::Forbidden);
            }
            let offer = check_worker(grant, online, &worker)?;
            let text: String = db.query_row("SELECT prompt FROM crush_runs_v1
                WHERE id=?1 AND grant_stamp=?2 AND offer=?3 AND status='queued'
                AND NOT EXISTS(SELECT 1 FROM crush_runs_v1 WHERE offer=?3 AND status IN ('preparing','running'))",
                params![id,grant.stamp,offer], |row| row.get(0)).optional().map_err(db_error)?
                .ok_or(Error::Forbidden)?;
            let message = messages::claim(db, grant, &worker, &id)?;
            if message.is_none() {
                valid_text(&text, privacy)?;
            }
            once(db.execute(
                "UPDATE crush_runs_v1 SET status='preparing',prompt=NULL,instance=?2,
                updated=max(updated,?3) WHERE id=?1 AND status='queued'",
                params![id, worker.instance, when],
            ))?;
            let row = get(db, grant, &id)?;
            Ok(match message {
                Some(value) => json!({"receipt":row,"message":value}),
                None => json!({"receipt":row,"text":text}),
            })
        }
        Start { id, worker, text } => {
            if !online.as_ref().is_some_and(|row| row.ready) {
                return Err(Error::Forbidden);
            }
            let offer = check_worker(grant, online, &worker)?;
            if let Some(body) = &text {
                valid_text(body, privacy)?;
            }
            messages::verify_start(db, grant, &worker, &id, &offer, text.as_deref())?;
            once(db.execute(
                "UPDATE crush_runs_v1 SET status='running',updated=max(updated,?5)
                WHERE id=?1 AND grant_stamp=?2 AND offer=?3 AND instance=?4 AND status='preparing'",
                params![id, grant.stamp, offer, worker.instance, when],
            ))?;
            get(db, grant, &id)
        }
        Finish {
            id,
            worker,
            status,
            answer,
        } => {
            let offer = check_worker(grant, online, &worker)?;
            if !matches!(
                status.as_str(),
                "done" | "rejected" | "cancelled" | "unknown"
            ) {
                return Err(Error::Invalid);
            }
            let old: String = db
                .query_row(
                    "SELECT status FROM crush_runs_v1 WHERE id=?1 AND grant_stamp=?2 AND offer=?3",
                    params![id, grant.stamp, offer],
                    |r| r.get(0),
                )
                .optional()
                .map_err(db_error)?
                .ok_or(Error::Forbidden)?;
            messages::answer(
                db,
                grant,
                &worker,
                &id,
                &status,
                answer.as_deref(),
                old == status,
            )?;
            if old == status {
                return get(db, grant, &id);
            }
            if !(old == "running" || (old == "preparing" && status != "done")) {
                return Err(Error::Forbidden);
            }
            once(db.execute(
                "UPDATE crush_runs_v1 SET status=?2,updated=max(updated,?3) WHERE id=?1",
                params![id, status, when],
            ))?;
            get(db, grant, &id)
        }
    }
}
