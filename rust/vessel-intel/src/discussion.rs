//! 卡上的共享来源。话题允许挂多张卡，禁止按话题、作者或文字前缀猜测关联。
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    App, Error, Identity, Permission, Result, cards, chat, decode, digest,
    guard::ApiError,
    help::{self, Card, PageQuery},
    link::LinkKind,
    review, write_intent,
};

const LIMIT: usize = 100;
type Response = std::result::Result<Json<Value>, ApiError>;

#[derive(Serialize)]
struct Source {
    source_id: String,
    work_id: String,
    kind: String,
    at: Option<i64>,
    summary: String,
    sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    target_id: Option<String>,
}

impl Source {
    fn new(
        project: &str,
        work: &str,
        kind: &str,
        revision: Value,
        at: Option<i64>,
        text: &str,
    ) -> Self {
        // 标识绑定全文和版本。前端只需核验显示的摘要，不能凭相同的摘要引用另一次交回。
        let id = digest(&json!([project, work, kind, revision, at, digest(text)]).to_string());
        let summary: String = text.trim().chars().take(320).collect();
        Self {
            source_id: id,
            work_id: work.into(),
            kind: kind.into(),
            at,
            sha256: digest(&summary),
            summary,
            target_id: None,
        }
    }
}

fn visible_card(app: &App, db: &Connection, project: &str, work: &str) -> Result<Card> {
    help::lookup(app, db, project, work)?
        .filter(|c| c.details.work_id == work && c.visible(app, project))
        .ok_or(Error::NotFound)
}

// 读时还原消息并重新查隐私名单，不能凭孤立索引把已屏蔽的文字送回桌面。
const POSTS: &str = "SELECT p.message_id,p.author,p.kind,p.round,p.text_sha256,p.source_id,
    p.target_id,p.target_sha256,m.created_at,m.text FROM card_posts p JOIN chat_messages m
    ON m.project_id=p.project_id AND m.thread_id=p.thread_id AND m.id=p.message_id
    AND m.author=p.author AND m.request_id=p.request_id AND m.kind='member'
    WHERE p.project_id=?1 AND p.work_id=?2 AND p.thread_id=?3";

struct Line {
    id: i64,
    author: String,
    kind: String,
    round: Option<i64>,
    hash: String,
    source_id: String,
    target_id: Option<String>,
    target_sha: Option<String>,
    at: i64,
    message: String,
}

impl Line {
    fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            author: row.get(1)?,
            kind: row.get(2)?,
            round: row.get(3)?,
            hash: row.get(4)?,
            source_id: row.get(5)?,
            target_id: row.get(6)?,
            target_sha: row.get(7)?,
            at: row.get(8)?,
            message: row.get(9)?,
        })
    }

    fn source(&self, app: &App, project: &str, card: &Card) -> Option<Source> {
        let text = match self.kind.as_str() {
            "progress" => self.message.strip_prefix("进展：")?,
            "summary" => self.message.strip_prefix("说明：")?,
            "followup" => &self.message,
            _ => return None,
        };
        if digest(text) != self.hash || app.safe(Some(project), &self.message).is_err() {
            return None;
        }
        let revision = json!([
            card.thread_id,
            self.id,
            self.author,
            self.round,
            self.target_id,
            self.target_sha
        ]);
        let mut source = Source::new(
            project,
            &card.details.work_id,
            &self.kind,
            revision,
            Some(self.at),
            text,
        );
        source.target_id = self.target_id.clone();
        (self.source_id == source.source_id).then_some(source)
    }
}

pub(crate) struct Post<'a> {
    pub author: &'a str,
    pub request: &'a str,
    pub kind: &'a str,
    pub text: &'a str,
    pub target: Option<(&'a str, &'a str)>,
}

impl Post<'_> {
    pub(crate) fn write(
        &self,
        app: &App,
        tx: &Transaction<'_>,
        project: &str,
        card: &Card,
    ) -> Result<(i64, String, bool)> {
        let work = &card.details.work_id;
        let thread = card.thread_id;
        let (target, target_sha) = self.target.unzip();
        let round: Option<i64> = if target.is_none() {
            tx.query_row(
                "SELECT round FROM help_executions WHERE project_id=?1 AND work_id=?2",
                params![project, work],
                |r| r.get(0),
            )
            .optional()?
        } else {
            None
        };
        let message = match self.kind {
            "progress" => format!("进展：{}", self.text),
            "summary" => format!("说明：{}", self.text),
            "followup" => self.text.to_owned(),
            _ => return Err(Error::Invalid),
        };
        app.safe(Some(project), &message)?;
        // 原讨论与卡片共用请求号空间。已有普通消息、旧消息或别卡的消息均不能冒作本卡回执。
        let prior = tx.query_row(
            "SELECT id FROM chat_messages WHERE project_id=?1 AND thread_id=?2 AND author=?3 AND request_id=?4",
            params![project,thread,self.author,self.request], |r| r.get::<_,i64>(0)
        ).optional()?;
        if let Some(id) = prior {
            let line = tx
                .query_row(
                    &format!("{POSTS} AND p.message_id=?4"),
                    params![project, work, thread, id],
                    Line::read,
                )
                .optional()?
                .ok_or(Error::Conflict)?;
            if line.kind != self.kind
                || line.round != round
                || line.message != message
                || line.target_id.as_deref() != target
                || line.target_sha.as_deref() != target_sha
                || line.source(app, project, card).is_none()
            {
                return Err(Error::Conflict);
            }
            return Ok((id, line.source_id, false));
        }
        if let Some((id, sha)) = self.target {
            // 和写入共用 IMMEDIATE 事务，原回执在读后失效时拒绝写入。
            let (sources, _) = sources(app, tx, project, card, 0, Some(id))?;
            if !sources.iter().any(|s| s.source_id == id && s.sha256 == sha) {
                return Err(Error::Conflict);
            }
        }
        let line = chat::append(
            tx,
            project,
            thread,
            "member",
            self.author,
            &message,
            Some(self.request),
        )?;
        let revision = json!([thread, line.id, self.author, round, target, target_sha]);
        let source = Source::new(
            project,
            work,
            self.kind,
            revision,
            Some(line.created_at),
            self.text,
        );
        tx.execute("INSERT INTO card_posts(project_id,work_id,thread_id,message_id,author,request_id,kind,round,
            text_sha256,source_id,target_id,target_sha256) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
            params![project,work,thread,line.id,self.author,self.request,self.kind,round,
                digest(self.text),source.source_id,target,target_sha])?;
        chat::tell_project(app, tx, project, LinkKind::ChatUpdated, &thread.to_string())?;
        Ok((line.id, source.source_id, true))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReceiptQuery {
    request_id: String,
}

pub(crate) async fn note_receipt(
    State(app): State<App>,
    Path((project, work)): Path<(String, String)>,
    Query(query): Query<ReceiptQuery>,
    headers: HeaderMap,
) -> Response {
    if !help::valid_work_id(&work) {
        return Err(Error::Invalid.into());
    }
    let caller = help::authorize_help(
        &app,
        &headers,
        &project,
        Permission::Read,
        "note_receipt",
        Some(&work),
    )
    .map_err(cards::unavailable_card)?;
    let author = caller.member().ok_or(Error::NotFound)?;
    let request = cards::request_id(Some(&query.request_id))?.ok_or(Error::Invalid)?;
    let db = app.0.database.lock()?;
    let card = visible_card(&app, &db, &project, &work)?;
    if card.details.to_member != author {
        return Err(Error::NotFound.into());
    }
    let line = db
        .query_row(
            &format!(
                "{POSTS} AND p.author=?4 AND p.request_id=?5 AND p.kind IN ('progress','summary')"
            ),
            params![project, work, card.thread_id, author, request],
            Line::read,
        )
        .optional()?
        .ok_or(Error::NotFound)?;
    if line.source(&app, &project, &card).is_none()
        || app.project(&headers, &project, Permission::Read)?.member() != Some(author)
    {
        return Err(Error::NotFound.into());
    }
    Ok(Json(
        json!({"project_id":project,"work_id":work,"thread_id":card.thread_id,
        "request_id":request,"message_id":line.id,"author":author,"kind":line.kind,
        "round":line.round,"at":line.at,"text_sha256":line.hash,"source_id":line.source_id}),
    ))
}

fn handover(app: &App, db: &Connection, project: &str, work: &str) -> Result<Option<Source>> {
    Ok(
        review::finalized_reference(app, db, project, work)?.map(|(title, hash, at)| {
            Source::new(project, work, "handover", json!(hash), Some(at), &title)
        }),
    )
}

fn receipt(db: &Connection, project: &str, card: &Card) -> Result<Option<Source>> {
    let Some(proof) = &card.proof else {
        return Ok(None);
    };
    if card.status != help::CardStatus::Returned {
        return Ok(None);
    }
    let work = &card.details.work_id;
    let hash = digest(&serde_json::to_string(proof).map_err(|_| Error::Storage)?);
    let at = db.query_row(
        "SELECT at FROM card_receipt_times WHERE project_id=?1 AND work_id=?2 AND proof_sha256=?3",
        params![project,work,hash], |r| r.get(0)
    ).optional()?;
    Ok(Some(Source::new(
        project,
        work,
        "receipt",
        json!(hash),
        at,
        &proof.summary,
    )))
}

fn sources(
    app: &App,
    db: &Connection,
    project: &str,
    card: &Card,
    offset: u32,
    target: Option<&str>,
) -> Result<(Vec<Source>, Option<u64>)> {
    let work = &card.details.work_id;
    let mut list = vec![];
    if offset == 0 {
        let at = db.query_row(
            "SELECT created_at FROM help_cards WHERE project_id=?1 AND work_id=?2",
            params![project, work],
            |r| r.get(0),
        )?;
        list.push(Source::new(
            project,
            work,
            "goal",
            json!(card.thread_id),
            Some(at),
            &card.details.goal,
        ));
        list.extend(receipt(db, project, card)?);
        list.extend(handover(app, db, project, work)?);
    }
    let mut statement = db.prepare(&format!(
        "{POSTS} AND (?4 IS NULL OR p.source_id=?4) ORDER BY p.message_id DESC LIMIT ?5 OFFSET ?6"
    ))?;
    let posts = statement.query_map(
        params![
            project,
            work,
            card.thread_id,
            target,
            LIMIT as i64 + 1,
            offset
        ],
        Line::read,
    )?;
    let mut next = None;
    for (i, line) in posts.enumerate() {
        if i == LIMIT {
            next = Some(u64::from(offset) + LIMIT as u64);
            break;
        }
        list.extend(line?.source(app, project, card));
    }
    list.retain(|source| app.safe(Some(project), &source.summary).is_ok());
    Ok((list, next))
}

/// 讨论只沿用原成员话题权限。交接来源还要走原交接的读门和审计。
fn member(
    app: &App,
    headers: &HeaderMap,
    project: &str,
    work: Option<&str>,
    permission: Permission,
) -> std::result::Result<String, ApiError> {
    if work.is_some_and(|id| !help::valid_work_id(id)) {
        return Err(Error::Invalid.into());
    }
    let caller = help::authorize_help(app, headers, project, permission, "discussion", work)?;
    let Identity::Member(ref author) = caller else {
        return Err(Error::Forbidden.into());
    };
    let action = if work.is_some() {
        "handover_get"
    } else {
        "handover_list"
    };
    let (decision, confirmed) =
        review::check_handover_read_guard(app, &caller, headers, project, author, work, action)?;
    review::audit_handover_allowed(
        app,
        project,
        author,
        work.unwrap_or(project),
        action,
        decision,
        confirmed,
    );
    Ok(author.clone())
}

fn recheck(
    app: &App,
    headers: &HeaderMap,
    project: &str,
    permission: Permission,
    author: &str,
) -> Result<()> {
    if matches!(app.project(headers,project,permission)?, Identity::Member(current) if current==author)
    {
        Ok(())
    } else {
        Err(Error::Forbidden)
    }
}

async fn discussion(
    State(app): State<App>,
    Path((project, work)): Path<(String, String)>,
    Query(page): Query<PageQuery>,
    headers: HeaderMap,
) -> Response {
    let author = member(&app, &headers, &project, Some(&work), Permission::Read)?;
    let mut db = app.0.database.lock()?;
    let tx = db.transaction()?;
    let card = visible_card(&app, &tx, &project, &work)?;
    let (list, next) = sources(&app, &tx, &project, &card, page.offset.unwrap_or(0), None)?;
    recheck(&app, &headers, &project, Permission::Read, &author)?;
    tx.commit()?;
    Ok(Json(
        json!({"project_id":project,"work_id":work,"thread_id":card.thread_id,"member_id":author,
        "sources":list,"next_offset":next}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Question {
    expected_member: String,
    thread_id: i64,
    request_id: String,
    text: String,
    target_id: String,
    target_sha256: String,
}

async fn followup(
    State(app): State<App>,
    Path((project, work)): Path<(String, String)>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> std::result::Result<(StatusCode, Json<Value>), ApiError> {
    write_intent(&headers)?;
    let author = member(&app, &headers, &project, Some(&work), Permission::Write)?;
    let input: Question = decode(payload)?;
    if author != input.expected_member {
        return Err(Error::Forbidden.into());
    }
    chat::check_message_guard(
        &app,
        &Identity::Member(author.clone()),
        &headers,
        &project,
        input.thread_id,
        &author,
    )?;
    chat::checked_text(&app, &project, &input.text, 8_192)?;
    if !crate::acl::slug(&input.request_id) {
        return Err(Error::Invalid.into());
    }
    let post = Post {
        author: &author,
        request: &input.request_id,
        kind: "followup",
        text: &input.text,
        target: Some((&input.target_id, &input.target_sha256)),
    };
    let mut db = app.0.database.lock()?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let card = visible_card(&app, &tx, &project, &work)?;
    if card.thread_id != input.thread_id {
        return Err(Error::Conflict.into());
    }
    chat::thread_exists(&tx, &project, card.thread_id)?;
    recheck(&app, &headers, &project, Permission::Write, &author)?;
    let (message_id, source_id, created) = post.write(&app, &tx, &project, &card)?;
    tx.commit()?;
    if created {
        app.0.link_changed.send_replace(());
    }
    Ok((
        StatusCode::CREATED,
        Json(json!({"ok":true,"message_id":message_id,"source_id":source_id})),
    ))
}

pub(crate) async fn decisions(
    State(app): State<App>,
    Path(project): Path<String>,
    Query(page): Query<PageQuery>,
    headers: HeaderMap,
) -> Response {
    let author = member(&app, &headers, &project, None, Permission::Read)?;
    let offset = page.offset.unwrap_or(0);
    let mut db = app.0.database.lock()?;
    let tx = db.transaction()?;
    let mut list = vec![];
    let mut next = None;
    {
        // 只选当前验收通过的版本和交接定稿，决不以卡创建时间代替旧回执的实际时间。
        let mut statement = tx.prepare(
            "SELECT work_id,'handover' AS kind,updated_at AS stamp FROM handover_docs
                WHERE project_id=?1 AND status='finalized'
             UNION ALL
             SELECT h.work_id,'receipt',r.at FROM help_cards h LEFT JOIN card_receipt_times r
                ON r.project_id=h.project_id AND r.work_id=h.work_id
                WHERE h.project_id=?1 AND h.status='returned'
             ORDER BY stamp DESC, work_id, kind LIMIT ?2 OFFSET ?3",
        )?;
        let rows = statement.query_map(params![project, LIMIT as i64 + 1, offset], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        for (i, row) in rows.enumerate() {
            if i == LIMIT {
                next = Some(u64::from(offset) + LIMIT as u64);
                break;
            }
            let (work, kind) = row?;
            if kind == "handover" {
                list.extend(handover(&app, &tx, &project, &work)?);
            } else if let Some(card) = help::lookup(&app, &tx, &project, &work)?
                .filter(|c| c.details.work_id == work && c.visible(&app, &project))
            {
                list.extend(receipt(&tx, &project, &card)?);
            }
        }
    }
    list.retain(|source| app.safe(Some(&project), &source.summary).is_ok());
    recheck(&app, &headers, &project, Permission::Read, &author)?;
    tx.commit()?;
    Ok(Json(
        json!({"project_id":project,"member_id":author,"sources":list,"next_offset":next}),
    ))
}

pub(crate) fn routes() -> Router<App> {
    Router::new().route(
        "/v1/projects/{project}/cards/{work_id}/discussion",
        get(discussion).post(followup),
    )
}
