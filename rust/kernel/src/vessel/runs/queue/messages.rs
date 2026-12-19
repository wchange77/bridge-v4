//! Optional scoped conversations. Callers cannot name a native session. Only a
//! committed predecessor in the same authorization epoch can be resumed.
use super::{
    Connection, Grant, Online, OptionalExtension, Side, Worker, db_error, enqueue, once, receipt,
    require_side,
};
use rusqlite::params;
use serde_json::{Value, json};
use vessel_intel::{Error, Result, digest};

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS crush_messages_v1(
  id TEXT PRIMARY KEY NOT NULL REFERENCES crush_runs_v1(id),
  stream TEXT NOT NULL,
  previous TEXT,
  sealed TEXT NOT NULL,
  answer TEXT,
  cursor INTEGER NOT NULL UNIQUE
);
CREATE INDEX IF NOT EXISTS crush_messages_cursor_v1 ON crush_messages_v1(stream,cursor);
CREATE TRIGGER IF NOT EXISTS crush_message_change_v1 AFTER UPDATE OF status ON crush_runs_v1
WHEN OLD.status<>NEW.status
BEGIN
  UPDATE crush_messages_v1 SET cursor=(SELECT MAX(cursor)+1 FROM crush_messages_v1) WHERE id=NEW.id;
END;";

const PAGE: usize = 12;

fn epoch(grant: &Grant, stream: &str) -> Result<String> {
    if grant.stream.as_deref() != Some(stream) {
        return Err(Error::Forbidden);
    }
    Ok(digest(
        &json!(["crush-stream-v1", grant.stamp, stream]).to_string(),
    ))
}

fn sealed(value: &str) -> bool {
    (40..=12288).contains(&value.len())
        && value.len() % 4 != 1
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn active_offer(grant: &Grant, online: &Option<Online>, stream: &str) -> Option<String> {
    online
        .as_ref()
        .filter(|v| v.ready && v.worker.stream.as_deref() == Some(stream))
        .map(|v| v.worker.offer(grant))
}

struct Head {
    tip: Option<String>,
    hold: Option<Value>,
    offer: Option<String>,
}

fn head(db: &Connection, grant: &Grant, stream: &str) -> Result<Head> {
    let current = db.query_row(
        "SELECT r.id,r.status,r.created,r.updated,r.offer FROM crush_messages_v1 m JOIN crush_runs_v1 r ON r.id=m.id
         WHERE r.grant_stamp=?1 AND m.stream=?2 AND r.status NOT IN ('cancelled','rejected','expired')
         ORDER BY m.cursor DESC LIMIT 1",params![grant.stamp,stream],
        |row| Ok((receipt(row)?,row.get::<_,String>(4)?))).optional().map_err(db_error)?;
    Ok(match current {
        None => Head {
            tip: None,
            hold: None,
            offer: None,
        },
        Some((r, offer)) if r["status"] == "done" => Head {
            tip: r["id"].as_str().map(String::from),
            hold: None,
            offer: Some(offer),
        },
        Some((r, offer)) => Head {
            tip: None,
            hold: Some(r),
            offer: Some(offer),
        },
    })
}

pub(super) fn observe(
    db: &Connection,
    grant: &Grant,
    online: &Option<Online>,
    stream: &str,
) -> Result<Value> {
    require_side(grant, Side::Sender)?;
    let current = epoch(grant, stream)?;
    let Head {
        tip,
        hold,
        offer: prior,
    } = head(db, grant, stream)?;
    let offer = active_offer(grant, online, stream)
        .filter(|new| prior.as_ref().is_none_or(|old| old == new));
    Ok(json!({"stream":stream,"epoch":current,"offer":offer,"previous":tip,"hold":hold}))
}

pub(super) struct Post {
    pub stream: String,
    pub epoch: String,
    pub previous: Option<String>,
    pub id: String,
    pub offer: String,
    pub text: String,
    pub copy: String,
}

fn signature(
    id: &str,
    epoch: &str,
    stream: &str,
    previous: Option<&str>,
    offer: &str,
    text: &str,
    copy: &str,
) -> String {
    digest(
        &json!([
            "crush-letter-v1",
            id,
            epoch,
            stream,
            previous,
            offer,
            text,
            copy
        ])
        .to_string(),
    )
}

pub(super) fn post(
    db: &Connection,
    grant: &Grant,
    online: &Option<Online>,
    post: Post,
    when: i64,
) -> Result<Value> {
    require_side(grant, Side::Sender)?;
    let Post {
        stream,
        epoch: expected,
        previous,
        id,
        offer,
        text,
        copy,
    } = post;
    if epoch(grant, &stream)? != expected || !sealed(&copy) || !crate::pow::sha256(&offer) {
        return Err(Error::Forbidden);
    }
    let signature = signature(
        &id,
        &expected,
        &stream,
        previous.as_deref(),
        &offer,
        &text,
        &copy,
    );
    // The existing queue requires a non-null field while waiting. An empty
    // value fails ordinary task validation if the sealed row goes missing.
    let result = enqueue(db, grant, online, &id, &offer, "", &signature, when)?;
    if result["duplicate"] == true {
        return Ok(result);
    }
    // This check and the enqueue share the caller's immediate transaction.
    // Any stale predecessor, offer or in-flight turn rolls back both writes.
    let current = head(db, grant, &stream)?;
    if active_offer(grant, online, &stream).as_ref() != Some(&offer)
        || current.hold.is_some()
        || current.tip != previous
        || current.offer.is_some_and(|prior| prior != offer)
    {
        return Err(Error::Forbidden);
    }
    once(db.execute(
        "INSERT INTO crush_messages_v1(id,stream,previous,sealed,cursor)
        VALUES(?1,?2,?3,?4,(SELECT COALESCE(MAX(cursor),0)+1 FROM crush_messages_v1))",
        params![id, stream, previous, copy],
    ))?;
    Ok(result)
}

#[derive(serde::Serialize)]
pub(super) struct Claim {
    stream: String,
    epoch: String,
    previous: Option<String>,
    copy: String,
    proof: String,
}

pub(super) fn claim(
    db: &Connection,
    grant: &Grant,
    worker: &Worker,
    id: &str,
) -> Result<Option<Claim>> {
    let tuple = db
        .query_row(
            "SELECT m.stream, m.previous, m.sealed, r.signature FROM crush_messages_v1 m
          JOIN crush_runs_v1 r ON r.id=m.id WHERE m.id=?1 AND r.grant_stamp=?2",
            params![id, grant.stamp],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            },
        )
        .optional()
        .map_err(db_error)?;
    let Some((stream, previous, copy, proof)) = tuple else {
        return Ok(None);
    };
    if worker.stream.as_ref() != Some(&stream) {
        return Err(Error::Forbidden);
    }
    Ok(Some(Claim {
        epoch: epoch(grant, &stream)?,
        stream,
        previous,
        copy,
        proof,
    }))
}

pub(super) fn verify_start(
    db: &Connection,
    grant: &Grant,
    worker: &Worker,
    id: &str,
    offer: &str,
    text: Option<&str>,
) -> Result<()> {
    match (claim(db, grant, worker, id)?, text) {
        (None, None) => Ok(()),
        (Some(row), Some(body))
            if row.proof
                == signature(
                    id,
                    &row.epoch,
                    &row.stream,
                    row.previous.as_deref(),
                    offer,
                    body,
                    &row.copy,
                ) =>
        {
            Ok(())
        }
        _ => Err(Error::Forbidden),
    }
}

pub(super) fn answer(
    db: &Connection,
    grant: &Grant,
    worker: &Worker,
    id: &str,
    status: &str,
    text: Option<&str>,
    repeat: bool,
) -> Result<()> {
    let Some(text) = text else { return Ok(()) };
    if status != "done" || !sealed(text) || worker.stream.is_none() || worker.stream != grant.stream
    {
        return Err(Error::Forbidden);
    }
    if repeat {
        let same:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM crush_messages_v1 WHERE id=?1 AND stream=?2 AND answer=?3)",
            params![id,worker.stream,text],|r|r.get(0)).map_err(db_error)?;
        return if same { Ok(()) } else { Err(Error::Forbidden) };
    }
    once(db.execute(
        "UPDATE crush_messages_v1 SET answer=?3 WHERE id=?1 AND stream=?2 AND answer IS NULL",
        params![id, worker.stream, text],
    ))
}

const SELECT: &str =
    "SELECT r.id,r.status,r.created,r.updated,m.previous,m.sealed,m.answer,m.cursor
    FROM crush_messages_v1 m JOIN crush_runs_v1 r ON r.id=m.id
    WHERE r.grant_stamp=?1 AND m.stream=?2";

fn item(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    Ok(
        json!({"receipt":receipt(row)?, "previous":row.get::<_,Option<String>>(4)?,
        "copy":row.get::<_,String>(5)?, "answer":row.get::<_,Option<String>>(6)?,
        "cursor":row.get::<_,i64>(7)?}),
    )
}

pub(super) fn letter(db: &Connection, grant: &Grant, stream: &str, id: &str) -> Result<Value> {
    require_side(grant, Side::Sender)?;
    let current = epoch(grant, stream)?;
    let data = db
        .query_row(
            &format!("{SELECT} AND m.id=?3"),
            params![grant.stamp, stream, id],
            item,
        )
        .optional()
        .map_err(db_error)?
        .ok_or(Error::Forbidden)?;
    Ok(json!({"stream":stream,"epoch":current,"item":data}))
}

pub(super) fn sync(db: &Connection, grant: &Grant, stream: &str, after: i64) -> Result<Value> {
    require_side(grant, Side::Sender)?;
    let current = epoch(grant, stream)?;
    if !(0..=9_007_199_254_740_991).contains(&after) {
        return Err(Error::Invalid);
    }
    let mut query = db
        .prepare(&format!(
            "{SELECT} AND m.cursor>?3 ORDER BY m.cursor LIMIT ?4"
        ))
        .map_err(db_error)?;
    let mut items = query
        .query_map(params![grant.stamp, stream, after, PAGE as i64 + 1], item)
        .map_err(db_error)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(db_error)?;
    let more = items.len() > PAGE;
    items.truncate(PAGE);
    Ok(json!({"stream":stream,"epoch":current,"items":items,"more":more}))
}
