//! The ordinary pull queue owns admission, expiry, run receipts and presence.
//! A workflow adds an immutable task assignment and a commit-bound outcome in
//! the very same SQLite transaction. Model replies stay on the execution host.
use super::{Action, Grant, Worker, id, queue::db_error};
use rusqlite::{OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use vessel_intel::{Error, Result, digest};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS crush_workflow_runs_v1 (
    run TEXT PRIMARY KEY NOT NULL,
    binding TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS crush_workflows_v1 (
    dispatch TEXT PRIMARY KEY NOT NULL,
    lead TEXT NOT NULL,
    run TEXT NOT NULL,
    task TEXT NOT NULL,
    attempt INTEGER NOT NULL,
    ticket TEXT NOT NULL,
    started INTEGER NOT NULL DEFAULT 0 CHECK(started IN (0,1)),
    proof TEXT,
    UNIQUE(run,task,attempt)
);
CREATE UNIQUE INDEX IF NOT EXISTS crush_workflow_session_v1
    ON crush_workflows_v1(json_extract(proof,'$.session')) WHERE proof IS NOT NULL;
";

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Ticket {
    run: String,
    task: String,
    head: String,
    role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    previous: Option<String>,
}

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Proof {
    head: String,
    actor: String,
    session: String,
    decision: String,
    digest: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    execution: Option<Box<Execution>>,
}

// Node and Rust hash the same ordered array. The authenticated worker owns
// execution. A fingerprint binds observations, it does not authenticate a
// malicious worker. Never accept a command or tests from the submitting side.
#[derive(Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Execution {
    run: String,
    task: String,
    attempt: String,
    head: String,
    command: String,
    suite: String,
    started: i64,
    finished: i64,
    exit_code: u32,
    passed: u32,
    artifact: String,
    report: String,
}

impl Execution {
    fn bound(&self, proof: &Proof, spec: &Ticket, id: &str, started: i64, now: i64) -> bool {
        let fingerprint = digest(
            &json!([
                "crush-workflow-test-v1",
                self.run,
                self.task,
                self.attempt,
                self.head,
                proof.actor,
                proof.session,
                proof.decision,
                self.command,
                self.suite,
                self.started,
                self.finished,
                self.exit_code,
                self.passed,
                self.artifact,
                self.report
            ])
            .to_string(),
        );
        self.run == spec.run
            && self.task == spec.task
            && self.attempt == id
            && self.head == spec.head
            && self.command == "node:test-v1"
            && sha256(&self.suite)
            && sha256(&self.artifact)
            && sha256(&self.report)
            && self.started > 0
            && self.started >= started.saturating_sub(60_000)
            && self.finished >= self.started
            && self.finished - self.started <= 30_000
            && self.finished <= now.saturating_add(60_000)
            && self.finished >= now.saturating_sub(600_000)
            && self.exit_code == 0
            && (1..=1_000_000).contains(&self.passed)
            && proof.digest == fingerprint
    }
}

fn sha256(s: &str) -> bool {
    crate::pow::sha256(s) && s.bytes().any(|c| c != b'0')
}

fn valid_commit(s: &str) -> bool {
    matches!(s.len(), 40 | 64)
        && s.bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
        && s.bytes().any(|c| c != b'0')
}

impl Ticket {
    fn validate(&self, key: &str) -> Result<()> {
        if !id(&self.run)
            || !id(&self.task)
            || self.task == self.run
            || self.task == key
            || self.run == key
            || self.previous.as_deref().is_some_and(|v| !id(v) || v == key)
            || !matches!(self.role.as_str(), "analyze" | "verify" | "review")
            || !valid_commit(&self.head)
        {
            return Err(Error::Invalid);
        }
        Ok(())
    }
}

struct Stored {
    ticket: Ticket,
    started: bool,
    proof: Option<Proof>,
}

fn load(tx: &Transaction<'_>, grant: &Grant, key: &str) -> Result<Stored> {
    let (raw, started, body): (String, bool, Option<String>) = tx
        .query_row(
            "SELECT ticket,started,proof FROM crush_workflows_v1 w JOIN crush_runs_v1 r
         ON w.dispatch=r.id WHERE r.id=?1 AND w.lead=?2 AND r.grant_stamp=?3",
            params![key, grant.lead, grant.stamp],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(db_error)?
        .ok_or(Error::Forbidden)?;
    let ticket: Ticket = serde_json::from_str(&raw).map_err(|_| Error::Unavailable)?;
    ticket.validate(key)?;
    let proof = body
        .map(|s| serde_json::from_str(&s))
        .transpose()
        .map_err(|_| Error::Unavailable)?;
    Ok(Stored {
        ticket,
        started,
        proof,
    })
}

// One lead, checkout and public request for the entire remote graph. Only
// a fingerprint survives claim. Changing the goal requires a new run, even
// when the sender selects a different task id or another worker.
fn bind_run(tx: &Transaction<'_>, grant: &Grant, ticket: &Ticket, text: &str) -> Result<()> {
    let binding =
        digest(&json!(["crush-workflow-run-v1", grant.lead, ticket.head, text]).to_string());
    tx.execute(
        "INSERT OR IGNORE INTO crush_workflow_runs_v1(run,binding)
         SELECT ?1,?2 WHERE NOT EXISTS(SELECT 1 FROM crush_workflows_v1 WHERE run=?1)",
        params![ticket.run, binding],
    )
    .map_err(db_error)?;
    let matches: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM crush_workflow_runs_v1 WHERE run=?1 AND binding=?2)",
            params![ticket.run, binding],
            |row| row.get(0),
        )
        .map_err(db_error)?;
    if !matches {
        return Err(Error::Forbidden);
    }
    Ok(())
}

fn assign(
    tx: &Transaction<'_>,
    grant: &Grant,
    key: &str,
    ticket: Ticket,
    duplicate: bool,
) -> Result<()> {
    if duplicate {
        return if load(tx, grant, key)?.ticket == ticket {
            Ok(())
        } else {
            Err(Error::Forbidden)
        };
    }
    // Do not infer "never started" from a final status. A cancellation or
    // rejection can arrive *after* the native agent accepted the turn.
    let last=tx.query_row(
        "SELECT w.attempt,w.dispatch,w.lead,w.started,r.status,w.ticket FROM crush_workflows_v1 w
         JOIN crush_runs_v1 r ON w.dispatch=r.id WHERE w.run=?1 AND w.task=?2
         ORDER BY w.attempt DESC LIMIT 1",params![ticket.run,ticket.task],|row|
        Ok((row.get::<_,u32>(0)?,row.get::<_,String>(1)?,row.get::<_,String>(2)?,
            row.get::<_,bool>(3)?,row.get::<_,String>(4)?,row.get::<_,String>(5)?)))
        .optional().map_err(db_error)?;
    let attempt = match last {
        None if ticket.previous.is_none() => 1,
        Some((attempt, old, owner, false, status, raw))
            if attempt < 16
                && owner == grant.lead
                && ticket.previous.as_ref() == Some(&old)
                && matches!(status.as_str(), "expired" | "rejected" | "cancelled") =>
        {
            let prior: Ticket = serde_json::from_str(&raw).map_err(|_| Error::Unavailable)?;
            if prior.role != ticket.role || prior.head != ticket.head {
                return Err(Error::Forbidden);
            }
            attempt + 1
        }
        _ => return Err(Error::Forbidden),
    };
    tx.execute(
        "INSERT INTO crush_workflows_v1(dispatch,lead,run,task,attempt,ticket)
                VALUES (?1,?2,?3,?4,?5,?6)",
        params![
            key,
            grant.lead,
            ticket.run,
            ticket.task,
            attempt,
            json!(ticket).to_string()
        ],
    )
    .map_err(db_error)?;
    Ok(())
}

fn complete(
    tx: &Transaction<'_>,
    grant: &Grant,
    id: &str,
    worker: &Worker,
    proof: Proof,
    when: i64,
) -> Result<()> {
    let old = load(tx, grant, id)?;
    if !old.started
        || proof.head != old.ticket.head
        || proof.actor != worker.scope
        || !sha256(&proof.actor)
        || !sha256(&proof.digest)
        || !sha256(&proof.session)
        || !matches!(proof.decision.as_str(), "pass" | "changes" | "blocked")
    {
        return Err(Error::Forbidden);
    }
    if let Some(prior) = old.proof {
        return if prior == proof {
            Ok(())
        } else {
            Err(Error::Forbidden)
        };
    }
    let required = old.ticket.role == "verify" && proof.decision == "pass";
    if required != proof.execution.is_some() {
        return Err(Error::Forbidden);
    }
    if let Some(e) = &proof.execution {
        let started: i64 = tx.query_row(
            "SELECT updated FROM crush_runs_v1 WHERE id=?1 AND grant_stamp=?2 AND status='running'",
            params![id, grant.stamp], |row| row.get(0),
        ).optional().map_err(db_error)?.ok_or(Error::Forbidden)?;
        if !e.bound(&proof, &old.ticket, id, started, when) {
            return Err(Error::Forbidden);
        }
    }
    if tx.execute("UPDATE crush_workflows_v1 SET proof=?1 WHERE dispatch=?2 AND proof IS NULL AND started=1",
        params![json!(proof).to_string(),id]).map_err(|_| Error::Forbidden)?!=1 {
        return Err(Error::Forbidden)
    }
    Ok(())
}

pub(super) fn apply(
    tx: &Transaction<'_>,
    grant: &Grant,
    action: Action,
    ticket: Option<Ticket>,
    proof: Option<Proof>,
    when: i64,
    queue: impl FnOnce(Action) -> Result<Value>,
) -> Result<Value> {
    use Action::*;
    if ticket.is_some() != matches!(action, Submit { .. })
        || proof.is_some() != matches!(&action,Finish{status,..} if status=="done")
    {
        return Err(Error::Invalid);
    }
    let key = match &action {
        Pulse { worker, .. } | Stop { worker } if worker.stream.is_none() => return queue(action),
        Claim { id, worker }
        | Start {
            id,
            worker,
            text: None,
        }
        | Finish {
            id,
            worker,
            answer: None,
            ..
        } if worker.stream.is_none() => id.clone(),
        Get { id } | Cancel { id } | Submit { id, .. } => id.clone(),
        _ => return Err(Error::Invalid),
    };
    tx.execute_batch(SCHEMA).map_err(db_error)?;
    // All secondary writes happen before the outer transaction can commit.
    let start = matches!(action, Start { .. });
    let claim = matches!(action, Claim { .. });
    let get = matches!(action, Get { .. });
    if let (Finish { worker, .. }, Some(proof)) = (&action, proof) {
        complete(tx, grant, &key, worker, proof, when)?;
    }
    if let (Submit { text, .. }, Some(ticket)) = (&action, &ticket) {
        ticket.validate(&key)?;
        bind_run(tx, grant, ticket, text)?;
    }
    let mut value = queue(action)?;
    if let Some(ticket) = ticket {
        let duplicate = value["duplicate"].as_bool().ok_or(Error::Unavailable)?;
        assign(tx, grant, &key, ticket, duplicate)?;
    } else if start {
        if tx.execute("UPDATE crush_workflows_v1 SET started=1 WHERE dispatch=?1 AND lead=?2 AND started=0",
            params![key,grant.lead]).map_err(db_error)?!=1 {return Err(Error::Forbidden)}
    } else if claim || get {
        let info = load(tx, grant, &key)?;
        if get {
            value = json!({"receipt":value,"ticket":info.ticket,"started":info.started,"proof":info.proof});
        } else {
            value["ticket"] = json!(info.ticket);
        }
    }
    Ok(value)
}
