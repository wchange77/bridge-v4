//! Local task threads. Access requires both a valid device binding and an explicit seat.
use super::{Vessel, db, workspace};
use axum::{
    body::to_bytes,
    extract::{Request, State},
    http::HeaderMap,
    response::Response,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use vessel_intel::{Error, Identity, Privacy, Result, digest};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Room {
    name: String,
    devices: Vec<String>,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
enum Command {
    List,
    Publish {
        title: String,
        note: String,
        audience: String,
    },
    Read {
        id: String,
    },
    Reply {
        id: String,
        note: String,
    },
    Finish {
        id: String,
    },
    Reopen {
        id: String,
    },
    Withdraw {
        id: String,
    },
}

impl Room {
    fn for_actor(&self, actor: &str) -> Result<BTreeSet<String>> {
        let ids: BTreeSet<_> = self.devices.iter().cloned().collect();
        if self.name.is_empty()
            || self.name.chars().count() > 60
            || self.name.chars().any(char::is_control)
            || ids.len() != self.devices.len()
            || ids.len() > 64
            || !ids.iter().all(|s| crate::pow::sha256(s))
            || !ids.contains(actor)
        {
            return Err(Error::Forbidden);
        }
        Ok(ids)
    }
}
fn binding(app: &Vessel, headers: &HeaderMap) -> Result<(String, Room)> {
    if headers.get("X-Bridge").and_then(|v| v.to_str().ok()) != Some("1")
        || headers.contains_key("origin")
        || headers.get("content-type").and_then(|v| v.to_str().ok()) != Some("application/json")
    {
        return Err(Error::Forbidden);
    }
    let (who, _) = app.members.intel_snapshot(headers)?;
    let Identity::Link(member) = who else {
        return Err(Error::Forbidden);
    };
    if super::intel_bridge::service_actor(&member) {
        return Err(Error::Forbidden);
    }
    let device = app.members.intel_link_device(headers, &member)?;
    let actor = digest(&format!("bridge-share-v1\0{member}\0{device}"));
    let raw = std::fs::read(&app.shared_members).map_err(|_| Error::Forbidden)?;
    if raw.len() > 16384 {
        return Err(Error::Invalid);
    }
    let room: Room = serde_json::from_slice(&raw).map_err(|_| Error::Forbidden)?;
    room.for_actor(&actor)?;
    Ok((actor, room))
}

fn db_error(_: rusqlite::Error) -> Error {
    Error::Unavailable
}
fn random_id() -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::getrandom(&mut bytes).map_err(|_| Error::Unavailable)?;
    Ok(format!("{:032x}", u128::from_be_bytes(bytes)))
}
fn text(value: &str, limit: usize, privacy: &Privacy) -> Result<String> {
    let s = value.trim();
    if s.is_empty()
        || s.chars().count() > limit
        || s.chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err(Error::Invalid);
    }
    privacy.check(s, &[])?;
    Ok(s.to_owned())
}
fn run(
    db: &mut Connection,
    actor: &str,
    room: &Room,
    command: Command,
    privacy: &Privacy,
    still_authorized: impl FnOnce() -> Result<()>,
) -> Result<Value> {
    let recipients = room.for_actor(actor)?;
    let audience = digest(&recipients.iter().cloned().collect::<Vec<_>>().join(","));
    let when = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::Unavailable)?
        .as_millis() as i64;
    let mut nonce = None;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_error)?;
    tx.execute_batch("CREATE TABLE IF NOT EXISTS bridge_shares_v1(id TEXT PRIMARY KEY, author TEXT NOT NULL,title TEXT NOT NULL,closed INTEGER NOT NULL,updated INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS bridge_share_seats_v1(id TEXT NOT NULL,actor TEXT NOT NULL,PRIMARY KEY(id,actor));
        CREATE INDEX IF NOT EXISTS bridge_share_inbox_v1 ON bridge_share_seats_v1(actor,id);
        CREATE TABLE IF NOT EXISTS bridge_share_entries_v1(seq INTEGER PRIMARY KEY,id TEXT NOT NULL,author TEXT NOT NULL,note TEXT NOT NULL,stamp INTEGER NOT NULL);
        CREATE INDEX IF NOT EXISTS bridge_share_history_v1 ON bridge_share_entries_v1(id,seq);").map_err(db_error)?;
    let add = |id: &str, note: &str| -> Result<()> {
        let n: i64 = tx
            .query_row(
                "SELECT count(*) FROM bridge_share_entries_v1 WHERE id=?1",
                [id],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        if n >= 80 {
            return Err(Error::Invalid);
        }
        let msg = text(note, 1200, privacy)?;
        tx.execute(
            "INSERT INTO bridge_share_entries_v1(id,author,note,stamp) VALUES (?1,?2,?3,?4)",
            params![id, actor, msg, when],
        )
        .map_err(db_error)?;
        Ok(())
    };
    let value = match &command {
        Command::List => {
            let mut q=tx.prepare("SELECT t.id,t.title,t.closed,t.author=?1,t.updated FROM bridge_shares_v1 t JOIN bridge_share_seats_v1 s ON t.id=s.id WHERE s.actor=?1 ORDER BY t.updated DESC,t.id DESC LIMIT 101").map_err(db_error)?;
            let tasks=q.query_map([actor],|r|Ok(json!({"id":r.get::<_,String>(0)?,"title":r.get::<_,String>(1)?,
                "closed":r.get::<_,bool>(2)?,"mine":r.get::<_,bool>(3)?,"updated":r.get::<_,i64>(4)?}))).map_err(db_error)?
                .collect::<rusqlite::Result<Vec<_>>>().map_err(db_error)?;
            json!({"tasks":tasks,"host":room.name,"seats":recipients.len(),"audience":audience})
        }
        Command::Publish {
            title,
            note,
            audience: confirmed,
        } => {
            if *confirmed != audience {
                return Err(Error::Forbidden);
            }
            let title = text(title, 120, privacy)?;
            let id = random_id()?;
            let n: i64 = tx
                .query_row(
                    "SELECT count(*) FROM bridge_shares_v1 WHERE author=?1",
                    [actor],
                    |r| r.get(0),
                )
                .map_err(db_error)?;
            if n >= 100 {
                return Err(Error::Invalid);
            }
            tx.execute(
                "INSERT INTO bridge_shares_v1 VALUES (?1,?2,?3,0,?4)",
                params![id, actor, title, when],
            )
            .map_err(db_error)?;
            for seat in &recipients {
                tx.execute(
                    "INSERT INTO bridge_share_seats_v1 VALUES (?1,?2)",
                    params![id, seat],
                )
                .map_err(db_error)?;
            }
            add(&id, note)?;
            nonce = Some(id);
            json!({"published":true})
        }
        Command::Read { id }
        | Command::Reply { id, .. }
        | Command::Finish { id }
        | Command::Reopen { id }
        | Command::Withdraw { id } => {
            if id.len() != 32 || !id.bytes().all(|c| c.is_ascii_hexdigit()) {
                return Err(Error::Invalid);
            }
            let (owner,title,closed):(String,String,bool)=tx.query_row("SELECT t.author,t.title,t.closed FROM bridge_shares_v1 t JOIN bridge_share_seats_v1 s ON t.id=s.id WHERE s.actor=?1 AND t.id=?2",params![actor,id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional().map_err(db_error)?.ok_or(Error::Forbidden)?;
            let mine = owner == actor;
            match &command {
                Command::Read { .. } => {
                    let mut q=tx.prepare("SELECT author,note,stamp FROM bridge_share_entries_v1 WHERE id=?1 ORDER BY seq").map_err(db_error)?;
                    let notes = q
                        .query_map([id], |r| {
                            let author = r.get::<_, String>(0)?;
                            Ok(json!({"mine":author==actor,"owner":author==owner,
                        "note":r.get::<_,String>(1)?,"at":r.get::<_,i64>(2)?}))
                        })
                        .map_err(db_error)?
                        .collect::<rusqlite::Result<Vec<_>>>()
                        .map_err(db_error)?;
                    json!({"id":id,"title":title,"closed":closed,"mine":mine,"notes":notes})
                }
                Command::Reply { note, .. } if !closed => {
                    add(id, note)?;
                    tx.execute(
                        "UPDATE bridge_shares_v1 SET updated=?1 WHERE id=?2",
                        params![when, id],
                    )
                    .map_err(db_error)?;
                    json!({"sent":true})
                }
                Command::Finish { .. } | Command::Reopen { .. } if mine => {
                    let flag = matches!(command, Command::Finish { .. });
                    tx.execute(
                        "UPDATE bridge_shares_v1 SET closed=?1,updated=?2 WHERE id=?3",
                        params![flag, when, id],
                    )
                    .map_err(db_error)?;
                    json!({"closed":flag})
                }
                Command::Withdraw { .. } if mine => {
                    for sql in [
                        "DELETE FROM bridge_share_entries_v1 WHERE id=?1",
                        "DELETE FROM bridge_share_seats_v1 WHERE id=?1",
                        "DELETE FROM bridge_shares_v1 WHERE id=?1",
                    ] {
                        tx.execute(sql, [id]).map_err(db_error)?;
                    }
                    json!({"withdrawn":true})
                }
                _ => return Err(Error::Forbidden),
            }
        }
    };
    still_authorized()?;
    tx.commit().map_err(db_error)?;
    Ok(json!({"ok":true,"data":value,"created":nonce}))
}

pub(super) async fn endpoint(State(app): State<Arc<Vessel>>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let bytes = tokio::time::timeout(Duration::from_secs(6), to_bytes(body, 16384)).await;
    let Ok(Ok(bytes)) = bytes else {
        return workspace::reply(Err(Error::Invalid));
    };
    let Ok(command) = serde_json::from_slice::<Command>(&bytes) else {
        return workspace::reply(Err(Error::Invalid));
    };
    if parts.uri.query().is_some() {
        return workspace::reply(Err(Error::Invalid));
    }
    let result = tokio::task::spawn_blocking(move || {
        let (actor, room) = binding(&app, &parts.headers)?;
        let mut db = db::open(&app.shared_db).map_err(db_error)?;
        run(&mut db, &actor, &room, command, &app.privacy, || {
            let (who, current) = binding(&app, &parts.headers)?;
            if actor != who || room.devices != current.devices {
                return Err(Error::Forbidden);
            }
            Ok(())
        })
    })
    .await
    .unwrap_or(Err(Error::Unavailable));
    workspace::reply(result)
}
#[cfg(test)]
mod tests {
    use super::*;
    fn room(names: &[&str]) -> Room {
        Room {
            name: "Test".into(),
            devices: names.iter().map(|s| digest(s)).collect(),
        }
    }
    fn request(db: &mut Connection, r: &Room, user: &str, v: Value) -> Result<Value> {
        run(
            db,
            &digest(user),
            r,
            serde_json::from_value(v).unwrap(),
            &Privacy::default(),
            || Ok(()),
        )
    }
    #[test]
    fn collaboration_is_explicit_private_and_revocable() {
        let mut db = Connection::open_in_memory().unwrap();
        let r = room(&["a", "b", "c", "d"]);
        let list = request(&mut db, &r, "a", json!({"op":"list"})).unwrap();
        let publish = json!({"op":"publish","title":"demo","note":"test","audience":list["data"]["audience"]});
        let id = request(&mut db, &r, "a", publish.clone()).unwrap()["created"].clone();
        let read = json!({"op":"read","id":id});
        assert!(request(&mut db, &r, "other", read.clone()).is_err());
        let extra = room(&["a", "b", "c", "d", "other"]);
        assert!(request(&mut db, &extra, "other", read.clone()).is_err());
        assert!(request(&mut db, &extra, "a", publish.clone()).is_err());
        assert!(request(&mut db, &room(&["a"]), "b", read.clone()).is_err());
        assert!(request(&mut db, &r, "b", json!({"op":"finish","id":id})).is_err());
        request(
            &mut db,
            &r,
            "b",
            json!({"op":"reply","id":id,"note":"responded"}),
        )
        .unwrap();
        assert_eq!(
            request(&mut db, &r, "c", read.clone()).unwrap()["data"]["notes"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        request(&mut db, &r, "a", json!({"op":"finish","id":id})).unwrap();
        assert!(
            request(
                &mut db,
                &r,
                "d",
                json!({"op":"reply","id":id,"note":"late"})
            )
            .is_err()
        );
        request(&mut db, &r, "a", json!({"op":"reopen","id":id})).unwrap();
        assert!(request(&mut db, &r, "c", json!({"op":"withdraw","id":id})).is_err());
        request(&mut db, &r, "a", json!({"op":"withdraw","id":id})).unwrap();
        assert!(request(&mut db, &r, "a", read).is_err());
    }
    #[test]
    fn no_partial_writes_after_revocation() {
        let mut db = Connection::open_in_memory().unwrap();
        let r = room(&["a"]);
        let l = json!({"op":"list"});
        let aud = request(&mut db, &r, "a", l.clone()).unwrap()["data"]["audience"]
            .as_str()
            .unwrap()
            .to_owned();
        let cmd = Command::Publish {
            title: "demo".into(),
            note: "hello".into(),
            audience: aud,
        };
        assert!(
            run(&mut db, &digest("a"), &r, cmd, &Privacy::default(), || Err(
                Error::Forbidden
            ))
            .is_err()
        );
        assert_eq!(
            request(&mut db, &r, "a", l).unwrap()["data"]["tasks"],
            json!([])
        );
    }
}
