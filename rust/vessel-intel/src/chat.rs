use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    App, Error, Permission, Result,
    acl::slug,
    decode,
    link::{LinkKind, enqueue},
    now_sql, write_intent,
};

pub(crate) const BOT: &str = "vessel-bot";
pub(crate) const SYSTEM: &str = "vessel-system";

#[derive(Serialize)]
struct Thread {
    id: i64,
    title: String,
    created_by: String,
    created_at: i64,
}

#[derive(Clone, Serialize)]
pub(crate) struct Message {
    pub id: i64,
    pub text: String,
    pub author: String,
    pub kind: String,
    pub created_at: i64,
}

fn thread_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Thread> {
    Ok(Thread {
        id: row.get(0)?,
        title: row.get(1)?,
        created_by: row.get(2)?,
        created_at: row.get(3)?,
    })
}

fn message_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Message> {
    Ok(Message {
        id: row.get(0)?,
        text: row.get(1)?,
        author: row.get(2)?,
        kind: row.get(3)?,
        created_at: row.get(4)?,
    })
}

pub(crate) fn thread_exists(conn: &Connection, project: &str, id: i64) -> Result<()> {
    let found = conn
        .query_row(
            "SELECT 1 FROM chat_threads WHERE project_id=? AND id=?",
            params![project, id],
            |_| Ok(()),
        )
        .optional()?;
    found.ok_or(Error::NotFound)
}

pub(crate) fn message(conn: &Connection, project: &str, thread: i64, id: i64) -> Result<Message> {
    conn.query_row("SELECT id,text,author,kind,created_at FROM chat_messages WHERE project_id=? AND thread_id=? AND id=?",
        params![project,thread,id], message_row).optional()?.ok_or(Error::NotFound)
}

pub(crate) fn append(
    tx: &Transaction<'_>,
    project: &str,
    thread: i64,
    kind: &str,
    author: &str,
    text: &str,
    request_id: Option<&str>,
) -> Result<Message> {
    let created_at = now_sql();
    let id = tx.query_row("INSERT INTO chat_messages(project_id,thread_id,id,author,kind,text,request_id,created_at)
        SELECT ?1,?2,coalesce(max(id),0)+1,?3,?4,?5,?6,?7 FROM chat_messages WHERE project_id=?1 AND thread_id=?2 RETURNING id",
        params![project,thread,author,kind,text,request_id,created_at], |row| row.get::<_, i64>(0))?;
    Ok(Message {
        id,
        text: text.into(),
        author: author.into(),
        kind: kind.into(),
        created_at,
    })
}

pub(crate) fn tell_project(
    app: &App,
    tx: &Transaction<'_>,
    project: &str,
    kind: LinkKind,
    reference: &str,
) -> Result<()> {
    for member in app.0.access.members(project) {
        if app.0.access.permits(&member, project, Permission::Read) {
            enqueue(tx, project, &member, kind, reference)?;
        }
    }
    Ok(())
}

pub(crate) fn checked_text(app: &App, project: &str, text: &str, max_len: usize) -> Result<()> {
    app.safe(Some(project), text)?;
    if text.trim().is_empty() || text.len() > max_len {
        return Err(Error::Invalid);
    }
    Ok(())
}

pub(crate) fn post_member_message(
    app: &App,
    project: &str,
    thread: i64,
    author: &str,
    text: &str,
    request_id: Option<&str>,
) -> Result<Message> {
    let mut db = app.0.database.lock()?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    thread_exists(&tx, project, thread)?;
    let prior = if let Some(req_id) = request_id {
        tx.query_row(
            "SELECT id,text,author,kind,created_at FROM chat_messages
             WHERE project_id=? AND thread_id=? AND author=? AND request_id=?",
            params![project, thread, author, req_id],
            message_row,
        )
        .optional()?
    } else {
        None
    };
    let (line, created) = if let Some(prior) = prior {
        if prior.text != text {
            return Err(Error::Conflict);
        }
        (prior, false)
    } else {
        let line = append(&tx, project, thread, "member", author, text, request_id)?;
        tell_project(app, &tx, project, LinkKind::ChatUpdated, &thread.to_string())?;
        (line, true)
    };
    tx.commit()?;
    if created {
        app.0.link_changed.send_replace(());
    }
    Ok(line)
}

pub(crate) fn safe_message(app: &App, project: &str, mut line: Message) -> Message {
    if line.kind == "receipt" {
        // Older receipts included proof summaries and commit IDs.
        line.text = crate::help::public_receipt(line.text.split_whitespace().next().unwrap_or(""));
    }
    if app.safe(Some(project), &line.text).is_err() {
        line.text = "[内容已拦截]".into();
    }
    line
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewThread {
    title: String,
    request_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewMessage {
    text: String,
    request_id: String,
    expected_member: Option<String>,
}

#[derive(Deserialize)]
struct Past {
    before: Option<i64>,
}

async fn list_threads(
    State(app): State<App>,
    Path(project): Path<String>,
    Query(past): Query<Past>,
    headers: HeaderMap,
) -> Result<Json<Vec<Thread>>> {
    app.project(&headers, &project, Permission::Read)?;
    let db = app.0.database.lock()?;
    let rows = db.prepare("SELECT id,title,created_by,created_at FROM chat_threads WHERE project_id=? AND id<? ORDER BY id DESC LIMIT 50")?
        .query_map(params![project, past.before.unwrap_or(i64::MAX)], thread_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(Json(
        rows.into_iter()
            .filter(|thread| app.safe(Some(&project), &thread.title).is_ok())
            .collect(),
    ))
}

async fn new_thread(
    State(app): State<App>,
    Path(project): Path<String>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> std::result::Result<(StatusCode, Json<Thread>), crate::guard::ApiError> {
    write_intent(&headers)?;
    let caller = app.project(&headers, &project, Permission::Write)?;
    let author = caller.member().ok_or(Error::Forbidden)?;
    let confirmed = crate::guard::confirmed_header(&caller, &headers);
    let decision = app.evaluate_guard(&crate::guard::ActionContext {
        ts: now_sql(),
        actor: author,
        project_id: &project,
        work_id: None,
        surface: crate::guard::Surface::Pod,
        action: "chat_new_thread",
        target: &project,
        is_write_or_egress: true,
        is_read: false,
        is_authorized_project: true,
        confirmed,
    })?;
    if (decision.verdict == crate::guard::Verdict::Block
        && decision.has_flag("sensitive_probe_escalation")) || decision.needs_fragment_confirmation(confirmed)
    {
        let _ = app.record_guard_decision(
            &project,
            author,
            None,
            crate::guard::Surface::Pod,
            "chat_new_thread",
            &project,
            &decision,
            None,
        );
        return Err(crate::guard::ApiError::Guard(decision));
    }
    let input: NewThread = decode(payload)?;
    checked_text(&app, &project, &input.title, 240)?;
    if !slug(&input.request_id) {
        return Err(Error::Invalid.into());
    }
    let mut db = app.0.database.lock()?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let prior = tx.query_row("SELECT id,title,created_by,created_at FROM chat_threads WHERE project_id=? AND created_by=? AND request_id=?",
        params![project,author,input.request_id], thread_row).optional()?;
    let thread = if let Some(prior) = prior {
        if prior.title != input.title {
            return Err(Error::Conflict.into());
        }
        prior
    } else {
        let thread = tx.query_row("INSERT INTO chat_threads(project_id,id,title,created_by,request_id,created_at)
            SELECT ?1,coalesce(max(id),0)+1,?2,?3,?4,?5 FROM chat_threads WHERE project_id=?1 RETURNING id,title,created_by,created_at",
            params![project,input.title,author,input.request_id,now_sql()], thread_row)?;
        tell_project(
            &app,
            &tx,
            &project,
            LinkKind::ChatUpdated,
            &thread.id.to_string(),
        )?;
        thread
    };
    tx.commit()?;
    app.0.link_changed.send_replace(());
    Ok((StatusCode::CREATED, Json(thread)))
}

async fn messages(
    State(app): State<App>,
    Path((project, thread)): Path<(String, i64)>,
    Query(past): Query<Past>,
    headers: HeaderMap,
) -> Result<Json<Vec<Message>>> {
    app.project(&headers, &project, Permission::Read)?;
    let db = app.0.database.lock()?;
    thread_exists(&db, &project, thread)?;
    let mut list = db
        .prepare(
            "SELECT id,text,author,kind,created_at FROM chat_messages
        WHERE project_id=? AND thread_id=? AND id<? ORDER BY id DESC LIMIT 75",
        )?
        .query_map(
            params![project, thread, past.before.unwrap_or(i64::MAX)],
            message_row,
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    list.reverse();
    Ok(Json(
        list.into_iter()
            .map(|line| safe_message(&app, &project, line))
            .collect(),
    ))
}

pub(crate) fn check_message_guard(
    app: &App, caller: &crate::Identity, headers: &HeaderMap, project: &str, thread: i64, author: &str,
) -> std::result::Result<(), crate::guard::ApiError> {
    let thread_target = thread.to_string();
    let confirmed = crate::guard::confirmed_header(caller, headers);
    let decision = app.evaluate_guard(&crate::guard::ActionContext {
        ts: now_sql(),
        actor: author,
        project_id: project,
        work_id: None,
        surface: crate::guard::Surface::Pod,
        action: "chat_new_message",
        target: &thread_target,
        is_write_or_egress: true,
        is_read: false,
        is_authorized_project: true,
        confirmed,
    })?;
    if (decision.verdict == crate::guard::Verdict::Block
        && decision.has_flag("sensitive_probe_escalation")) || decision.needs_fragment_confirmation(confirmed)
    {
        let _ = app.record_guard_decision(
            project,
            author,
            None,
            crate::guard::Surface::Pod,
            "chat_new_message",
            &thread_target,
            &decision,
            None,
        );
        return Err(crate::guard::ApiError::Guard(decision));
    }
    Ok(())
}

async fn new_message(
    State(app): State<App>,
    Path((project, thread)): Path<(String, i64)>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> std::result::Result<(StatusCode, Json<Message>), crate::guard::ApiError> {
    write_intent(&headers)?;
    let caller = app.project(&headers, &project, Permission::Write)?;
    let author = caller.member().ok_or(Error::Forbidden)?;
    // 旧端可以省略身份校验。已传此字段时（包括显式 null）不能退回旧行为。
    let bound = payload.get("expected_member").is_some();
    let input: NewMessage = decode(payload)?;
    if bound && input.expected_member.as_deref() != Some(author) {
        return Err(Error::Forbidden.into());
    }
    check_message_guard(&app, &caller, &headers, &project, thread, author)?;
    checked_text(&app, &project, &input.text, 8_192)?;
    if !slug(&input.request_id) {
        return Err(Error::Invalid.into());
    }
    let mut db = app.0.database.lock()?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if app.project(&headers, &project, Permission::Write)?.member() != Some(author) {
        return Err(Error::Forbidden.into());
    }
    thread_exists(&tx, &project, thread)?;
    let prior = tx.query_row("SELECT id,text,author,kind,created_at FROM chat_messages WHERE project_id=? AND thread_id=? AND author=? AND request_id=?",
        params![project, thread, author, input.request_id], message_row).optional()?;
    let line = if let Some(prior) = prior {
        if prior.text != input.text {
            return Err(Error::Conflict.into());
        }
        prior
    } else {
        let line = append(
            &tx,
            &project,
            thread,
            "member",
            author,
            &input.text,
            Some(&input.request_id),
        )?;
        tell_project(
            &app,
            &tx,
            &project,
            LinkKind::ChatUpdated,
            &thread.to_string(),
        )?;
        line
    };
    tx.commit()?;
    app.0.link_changed.send_replace(());
    Ok((StatusCode::CREATED, Json(line)))
}

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route(
            "/v1/projects/{project}/threads",
            get(list_threads).post(new_thread),
        )
        .route(
            "/v1/projects/{project}/threads/{thread}/messages",
            get(messages).post(new_message),
        )
}
