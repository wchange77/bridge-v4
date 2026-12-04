use std::{convert::Infallible, time::Duration};

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::HeaderMap,
    response::sse::{Event, KeepAlive, Sse},
    routing::get,
};
use futures_util::stream;
use hyper::Method;
use rusqlite::{Transaction, params};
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

impl App {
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
