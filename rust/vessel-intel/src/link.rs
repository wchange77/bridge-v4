use std::{collections::BTreeSet, convert::Infallible, time::Duration};

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::HeaderMap,
    response::sse::{Event, KeepAlive, Sse},
    routing::get,
};
use futures_util::stream;
use hyper::Method;
use rusqlite::{OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use tokio::time::Instant;
use url::Url;

use crate::{
    App, Error,
    Error::Invalid,
    Permission, Result,
    acl::slug,
    outbound::{loopback, request_json, parse_http_url},
};

const MAX_WAIT: u64 = 25;

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum LinkKind {
    KnowledgeUpdated,
    ChatUpdated,
    HelpOffered,
    HelpAccepted,
    HelpReturned,
    /// 卡的审查人下了结论（出卡人、接卡人都收到）。
    HelpReviewed,
    /// 接卡人报了进展或说明（出卡人收到）。
    HelpProgress,
    /// 任务板上这张卡有了新的证据、审查结论，或者合并了（内核写的，要动手的人都收到）。
    HelpUpdated,
    ArtifactCreated,
    #[serde(rename = "handover_finalized")]
    HandoverFinalized,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LinkEvent {
    pub seq: u64,
    pub kind: LinkKind,
    pub reference: String,
}

fn kind_key(kind: LinkKind) -> &'static str {
    match kind {
        LinkKind::KnowledgeUpdated => "knowledge-updated",
        LinkKind::ChatUpdated => "chat-updated",
        LinkKind::HelpOffered => "help-offered",
        LinkKind::HelpAccepted => "help-accepted",
        LinkKind::HelpReturned => "help-returned",
        LinkKind::HelpReviewed => "help-reviewed",
        LinkKind::HelpProgress => "help-progress",
        LinkKind::HelpUpdated => "help-updated",
        LinkKind::ArtifactCreated => "artifact-created",
        LinkKind::HandoverFinalized => "handover_finalized",
    }
}

pub(crate) fn enqueue(
    tx: &Transaction<'_>,
    project: &str,
    member: &str,
    kind: LinkKind,
    reference: &str,
) -> Result<()> {
    tx.execute("INSERT INTO link_events(project_id,member_id,seq,kind,reference)
        SELECT ?1,?2,coalesce(max(seq),0)+1,?3,?4 FROM link_events WHERE project_id=?1 AND member_id=?2",
        params![project, member, kind_key(kind), reference])?;
    // Keep a bounded replay window. The snapshot endpoints remain the source of truth.
    tx.execute(
        "DELETE FROM link_events WHERE project_id=?1 AND member_id=?2 AND seq <=
        (SELECT max(seq)-1000 FROM link_events WHERE project_id=?1 AND member_id=?2)",
        params![project, member],
    )?;
    Ok(())
}

/// 任务板上这张卡有了新的证据、审查结论，或者合并了（第 4 步真机：之前只能等 5 分钟一次的兜底，对方 4–5 分钟才看到）。
/// 内核给要动手的人各记一条 `help-updated`，这张卡的出卡人、接卡人这里补上，同一个人只记一条；舰桥收到就重取看板和任务板。
/// 内核和这里共用一个库，直接写进去：推送那头至多 5 秒再看一眼库，不用叫醒。
pub fn announce_task_change(db: &std::path::Path, project: &str, members: &[&str], work_id: &str) -> Result<()> {
    if !slug(project) || !slug(work_id) {
        return Err(Invalid);
    }
    crate::guard::with_guard_write(db, |tx| {
        let card: Option<(String, String)> = tx
            .query_row(
                "SELECT from_member,to_member FROM help_cards WHERE project_id=?1 AND work_id=?2",
                params![project, work_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let mut told: BTreeSet<&str> = members.iter().copied().filter(|member| slug(member)).collect();
        if let Some((from, to)) = &card {
            told.extend([from.as_str(), to.as_str()]);
        }
        for member in told {
            enqueue(tx, project, member, LinkKind::HelpUpdated, work_id)?;
        }
        Ok(())
    })
}

impl App {
    /// Stop the embedded server's link reads while Axum drains other requests.
    /// Repeated calls from separate listeners are safe.
    pub fn close_link_subscriptions(&self) {
        self.0.link_slots.close();
        self.0.link_changed.send_replace(());
    }

    pub fn announce_knowledge(&self, project: &str) -> Result<()> {
        if !self
            .0
            .access
            .project(project)
            .is_some_and(|p| p.public_engineering)
        {
            return Err(Error::Forbidden);
        }
        let mut db = self.0.database.lock()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        for member in self.0.access.members(project) {
            enqueue(&tx, project, &member, LinkKind::KnowledgeUpdated, "kb")?;
        }
        tx.commit()?;
        self.0.link_changed.send_replace(());
        Ok(())
    }

    async fn wait_events(
        &self,
        headers: &HeaderMap,
        project: &str,
        after: u64,
        wait: u64,
    ) -> Result<Vec<LinkEvent>> {
        let mut changed = self.0.link_changed.subscribe();
        let end = Instant::now() + Duration::from_secs(wait.min(MAX_WAIT));
        loop {
            // Subscribe before checking the persistent flag so a shutdown cannot be missed.
            if self.0.link_slots.is_closed() {
                return Err(Error::Unavailable);
            }
            let caller = self.project(headers, project, Permission::Read)?;
            let member = caller.member().ok_or(Error::Forbidden)?;
            let events = self.link_events(project, member, after)?;
            if !events.is_empty() || Instant::now() >= end {
                return Ok(events);
            }
            let _ = tokio::time::timeout_at(
                end.min(Instant::now() + Duration::from_secs(5)),
                changed.changed(),
            )
            .await;
        }
    }

    fn link_events(&self, project: &str, member: &str, after: u64) -> Result<Vec<LinkEvent>> {
        let db = self.0.database.lock()?;
        let mut statement = db.prepare("SELECT seq,kind,reference FROM link_events WHERE project_id=? AND member_id=? AND seq>? ORDER BY seq LIMIT 50")?;
        let rows = statement.query_map(
            params![project, member, i64::try_from(after).map_err(|_| Invalid)?],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )?;
        rows.map(|row| {
            let (seq, kind, mut reference) = row?;
            let kind = serde_json::from_value(serde_json::Value::String(kind))
                .map_err(|_| Error::Storage)?;
            if !slug(&reference) || self.safe(Some(project), &reference).is_err() {
                reference.clear();
            }
            Ok(LinkEvent {
                seq: u64::try_from(seq).map_err(|_| Error::Storage)?,
                kind,
                reference,
            })
        })
        .collect()
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    #[serde(default)]
    after: u64,
    #[serde(default)]
    wait: u64,
}

async fn poll(
    State(app): State<App>,
    Path(project): Path<String>,
    Query(cursor): Query<Cursor>,
    headers: HeaderMap,
) -> Result<Json<Vec<LinkEvent>>> {
    app.project(&headers, &project, Permission::Read)?;
    let _slot = app
        .0
        .link_slots
        .try_acquire()
        .map_err(|_| Error::Unavailable)?;
    Ok(Json(
        app.wait_events(&headers, &project, cursor.after, cursor.wait)
            .await?,
    ))
}

async fn sse(
    State(app): State<App>,
    Path(project): Path<String>,
    Query(cursor): Query<Cursor>,
    headers: HeaderMap,
) -> Result<Sse<impl futures_util::Stream<Item = std::result::Result<Event, Infallible>>>> {
    app.project(&headers, &project, Permission::Read)?;
    let after = headers
        .get("last-event-id")
        .map_or(Ok(cursor.after), |value| {
            value
                .to_str()
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .ok_or(Invalid)
        })?;
    if after > i64::MAX as u64 {
        return Err(Invalid);
    }
    let slot = app
        .0
        .link_slots
        .clone()
        .try_acquire_owned()
        .map_err(|_| Error::Unavailable)?;
    let state = (
        app,
        headers,
        project,
        after,
        Instant::now() + Duration::from_secs(300),
    );
    let events = stream::unfold(
        (state, slot),
        |((app, headers, project, after, end), slot)| async move {
            if Instant::now() >= end {
                return None;
            }
            let events = app.wait_events(&headers, &project, after, 15).await.ok()?;
            let seq = events.last().map_or(after, |last| last.seq);
            let event = if events.is_empty() {
                Event::default().comment("alive")
            } else {
                Event::default()
                    .id(seq.to_string())
                    .event("vessel-link")
                    .json_data(events)
                    .ok()?
            };
            Some((Ok(event), ((app, headers, project, seq, end), slot)))
        },
    );
    Ok(Sse::new(events).keep_alive(KeepAlive::default()))
}

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/v1/projects/{project}/link", get(poll))
        .route("/v1/projects/{project}/link/events", get(sse))
}

/// The desktop initiates the connection and keeps its replay cursor per project.
pub struct LinkClient {
    base: Url,
    token: String,
}

impl LinkClient {
    pub fn new(base: &str, token: String) -> Result<Self> {
        let base = parse_http_url(base)?;
        if (base.scheme() != "https" && !loopback(&base))
            || base.path() != "/"
            || base.query().is_some()
            || !(token.starts_with("bvl_") || token.starts_with("bm_"))
            || !slug(&token)
        {
            return Err(Invalid);
        }
        Ok(Self { base, token })
    }

    pub async fn poll(&self, project: &str, after: u64) -> Result<Vec<LinkEvent>> {
        if !slug(project) {
            return Err(Invalid);
        }
        let mut url = self.base.clone();
        url.set_path(&format!("/v1/projects/{project}/link"));
        url.query_pairs_mut()
            .append_pair("after", &after.to_string())
            .append_pair("wait", "25");
        let reply = request_json(
            &url,
            Method::GET,
            Some(&self.token),
            None,
            Duration::from_secs(30),
        )
        .await?;
        serde_json::from_value(reply).map_err(|_| Error::Unavailable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 内核写的「任务板有动静」：给的人和这张卡的出卡人、接卡人各一条，同一个人只记一条，推送那头读得出来。
    #[test]
    fn task_changes_reach_the_given_members_and_both_ends_of_the_card() {
        let dir = std::env::temp_dir().join(format!("vessel-link-task-{}-{}", std::process::id(), crate::now_sql()));
        std::fs::create_dir_all(&dir).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(dir.clone());
        let path = dir.join("vessel.db");
        let database = crate::Database::open(&path).unwrap();
        let work = "wk-20261204-2033-299d";
        {
            let db = database.lock().unwrap();
            db.execute("INSERT INTO chat_threads(project_id,id,title,created_by,request_id,created_at) VALUES ('alpha',1,'卡','alice','r1',1)", [])
                .unwrap();
            db.execute("INSERT INTO help_cards(project_id,work_id,thread_id,from_member,to_member,details,status,created_at)
                VALUES ('alpha',?1,1,'alice','bob','{}','accepted',1)", [work])
                .unwrap();
        }
        // 内核给的：审查人 alice、能合并的 carol，alice 给了两遍；接卡人 bob 由卡补上。
        announce_task_change(&path, "alpha", &["alice", "carol", "alice"], work).unwrap();
        // 没有卡的：只记给的人。格式不对的不写。
        announce_task_change(&path, "alpha", &["carol", "Not An Id"], "wk-20261204-2033-aaaa").unwrap();
        assert_eq!(announce_task_change(&path, "alpha", &["carol"], "not a work id"), Err(Invalid));
        let db = database.lock().unwrap();
        let rows: Vec<(String, String, String)> = db
            .prepare("SELECT member_id,kind,reference FROM link_events WHERE project_id='alpha' ORDER BY member_id,seq")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let told = |member: &str, reference: &str| (member.to_owned(), "help-updated".to_owned(), reference.to_owned());
        assert_eq!(rows, [told("alice", work), told("bob", work), told("carol", work), told("carol", "wk-20261204-2033-aaaa")]);
        // 存的名字和推送时认的名字一样，不然推送那头读不出来，整批都断。
        assert!(matches!(
            serde_json::from_value::<LinkKind>(serde_json::Value::String(kind_key(LinkKind::HelpUpdated).into())),
            Ok(LinkKind::HelpUpdated)
        ));
    }
}
