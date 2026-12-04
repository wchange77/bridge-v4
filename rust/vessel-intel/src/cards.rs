//! 卡：一句话出卡。底层是一张帮忙卡加任务板上锁定的轻档任务，讨论长在卡自己的话题里。
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use rusqlite::{TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    App, Error, Identity, Permission, Result,
    acl::slug,
    chat::{append, checked_text, tell_project},
    decode,
    guard::{self, ActionContext, ApiError, GuardDecision, Surface, Verdict},
    help::{Card, CardStatus, Details, audit_help_allowed, authorize_help, card_row, check_proof, checked},
    link::{LinkKind, enqueue},
    now_sql, write_intent,
};

/// 宿主锁定的任务：基线、交回分支和验收命令。
pub struct NewTask {
    pub work_id: String,
    pub repo: String,
    /// 交回分支，不带 `refs/heads/`。
    pub branch: String,
    pub base_sha: String,
    pub command: Vec<String>,
}

/// 宿主的任务板。出卡时先锁定任务，再记卡。
pub trait TaskFactory: Send + Sync {
    /// `command` 为空时由宿主按仓库认验收命令。
    fn create_light(&self, project: &str, issuer: &str, worker: &str, title: &str, command: Option<Vec<String>>)
        -> Result<NewTask>;
    fn merged(&self, project: &str, work_id: &str) -> bool;
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewCard {
    goal: String,
    #[serde(default)]
    to_member: Option<String>,
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    command: Option<Vec<String>>,
    /// 出卡人给的请求号。同一个号再来，原样返回第一次出的卡，客户端可以放心重试。
    #[serde(default)]
    request_id: Option<String>,
}

/// 一个请求号现在的样子：没用过、已经出过卡、正在出。
enum Request {
    Fresh,
    Done(Box<Card>),
    Busy,
}

fn request_id(value: Option<&str>) -> Result<Option<String>> {
    let Some(id) = value else { return Ok(None) };
    if !(8..=64).contains(&id.len()) || !id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) {
        return Err(Error::Invalid);
    }
    Ok(Some(id.to_owned()))
}

fn reserve(app: &App, project: &str, member: &str, request: &str) -> Result<Request> {
    let mut db = app.0.database.lock()?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let fresh = tx.execute(
        "INSERT INTO card_requests(project_id,member,request_id,created_at) VALUES (?1,?2,?3,?4) ON CONFLICT DO NOTHING",
        params![project, member, request, now_sql()],
    )? == 1;
    let found = if fresh {
        Request::Fresh
    } else {
        let work: Option<String> = tx.query_row(
            "SELECT work_id FROM card_requests WHERE project_id=?1 AND member=?2 AND request_id=?3",
            params![project, member, request],
            |row| row.get(0),
        )?;
        match work {
            None => Request::Busy,
            Some(work) => Request::Done(Box::new(tx.query_row(
                "SELECT thread_id,from_member,details,status,proof FROM help_cards WHERE project_id=?1 AND work_id=?2",
                params![project, work],
                card_row,
            )?)),
        }
    };
    tx.commit()?;
    Ok(found)
}

/// 出卡失败时放掉请求号，同一个号还能再出。
fn release(app: &App, project: &str, member: &str, request: &str) {
    if let Ok(db) = app.0.database.lock() {
        let _ = db.execute(
            "DELETE FROM card_requests WHERE project_id=?1 AND member=?2 AND request_id=?3 AND work_id IS NULL",
            params![project, member, request],
        );
    }
}

/// 看板上的一张卡：待接、在做、待验收、已合并。
#[derive(Serialize)]
struct BoardCard {
    #[serde(flatten)]
    card: Card,
    stage: &'static str,
}

fn title_of(goal: &str) -> String {
    let line = goal.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or_default();
    line.chars().take(80).collect()
}

fn card_guard(
    app: &App,
    caller: &Identity,
    headers: &HeaderMap,
    project: &str,
    member: &str,
) -> std::result::Result<(GuardDecision, bool), ApiError> {
    let confirmed = guard::confirmed_by_human(app, caller, headers)?;
    let decision = app.evaluate_guard(&ActionContext {
        ts: now_sql(),
        actor: member,
        project_id: project,
        work_id: None,
        surface: Surface::Help,
        action: "card",
        target: project,
        is_write_or_egress: true,
        is_read: false,
        is_authorized_project: true,
        confirmed,
    })?;
    if decision.verdict == Verdict::Block || (decision.verdict == Verdict::Confirm && !confirmed) {
        let _ = app.record_guard_decision(project, member, None, Surface::Help, "card", project, &decision, None);
        return Err(ApiError::Guard(decision));
    }
    Ok((decision, confirmed))
}

async fn create(
    State(app): State<App>,
    Path(project): Path<String>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> std::result::Result<(StatusCode, Json<Card>), ApiError> {
    write_intent(&headers)?;
    let who = authorize_help(&app, &headers, &project, Permission::Write, "card", None)?;
    let issuer = who.member().ok_or(Error::Forbidden)?.to_owned();
    let input: NewCard = decode(payload)?;
    let Some(request) = request_id(input.request_id.as_deref())? else {
        return make(&app, &who, &headers, &project, issuer, input, None).await;
    };
    match reserve(&app, &project, &issuer, &request)? {
        Request::Done(card) => return Ok((StatusCode::OK, Json(*card))),
        Request::Busy => return Err(Error::Conflict.into()),
        Request::Fresh => {}
    }
    let made = make(&app, &who, &headers, &project, issuer.clone(), input, Some(&request)).await;
    if made.is_err() {
        release(&app, &project, &issuer, &request);
    }
    made
}

async fn make(
    app: &App,
    who: &Identity,
    headers: &HeaderMap,
    project: &str,
    issuer: String,
    input: NewCard,
    request: Option<&str>,
) -> std::result::Result<(StatusCode, Json<Card>), ApiError> {
    let goal = input.goal.trim().to_owned();
    checked_text(app, project, &goal, 640)?;
    let to_member = input.to_member.map_or_else(|| issuer.clone(), |member| member.trim().to_owned());
    if !slug(&to_member) || !app.0.access.permits(&to_member, project, Permission::Write) {
        return Err(Error::Forbidden.into());
    }
    let prompt = input
        .prompt
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| goal.clone());
    checked_text(app, project, &prompt, 8_192)?;
    let tasks = app.0.tasks.clone().ok_or(Error::Unavailable)?;
    let (decision, confirmed) = card_guard(app, who, headers, project, &issuer)?;
    let title = title_of(&goal);
    let task = {
        let (project, issuer, worker, title, command) =
            (project.to_owned(), issuer.clone(), to_member.clone(), title.clone(), input.command);
        tokio::task::spawn_blocking(move || tasks.create_light(&project, &issuer, &worker, &title, command))
            .await
            .map_err(|_| Error::Unavailable)??
    };
    let details = Details {
        work_id: task.work_id,
        repo: task.repo,
        branch: task.branch,
        goal,
        prompt,
        criteria: task.command,
        to_member,
    };
    checked(app, project, &details)?;
    // 自己的卡直接算接了；给别人的卡等对方接。
    let status = if details.to_member == issuer { CardStatus::Accepted } else { CardStatus::Offered };
    let thread_id = {
        let mut db = app.0.database.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let thread_id: i64 = tx.query_row(
            "INSERT INTO chat_threads(project_id,id,title,created_by,request_id,created_at)
            SELECT ?1,coalesce(max(id),0)+1,?2,?3,?4,?5 FROM chat_threads WHERE project_id=?1 RETURNING id",
            params![project, title, issuer, details.work_id, now_sql()],
            |row| row.get(0),
        )?;
        let content = serde_json::to_string(&details).map_err(|_| Error::Storage)?;
        tx.execute(
            "INSERT INTO help_cards(project_id,work_id,thread_id,from_member,to_member,details,status,created_at)
            VALUES (?,?,?,?,?,?,?,?)",
            params![project, details.work_id, thread_id, issuer, details.to_member, content, status.as_str(), now_sql()],
        )?;
        append(&tx, project, thread_id, "member", &issuer, &details.goal, Some(&details.work_id))?;
        if let Some(request) = request {
            tx.execute(
                "UPDATE card_requests SET work_id=?1 WHERE project_id=?2 AND member=?3 AND request_id=?4",
                params![details.work_id, project, issuer, request],
            )?;
        }
        let kind = if status == CardStatus::Accepted { LinkKind::HelpAccepted } else { LinkKind::HelpOffered };
        enqueue(&tx, project, &details.to_member, kind, &details.work_id)?;
        tell_project(app, &tx, project, LinkKind::ChatUpdated, &thread_id.to_string())?;
        tx.commit()?;
        thread_id
    };
    app.0.link_changed.send_replace(());
    audit_help_allowed(app, project, &issuer, &details.work_id, "card", decision, confirmed);
    Ok((
        StatusCode::CREATED,
        Json(Card { card_type: "vessel-help", thread_id, from_member: issuer, details, status, proof: None }),
    ))
}

async fn board(
    State(app): State<App>,
    Path(project): Path<String>,
    headers: HeaderMap,
) -> std::result::Result<Json<Vec<BoardCard>>, ApiError> {
    authorize_help(&app, &headers, &project, Permission::Read, "cards", None)?;
    let rows = {
        let db = app.0.database.lock()?;
        let mut statement = db.prepare(
            "SELECT thread_id,from_member,details,status,proof FROM help_cards WHERE project_id=?1
            ORDER BY created_at DESC, work_id DESC LIMIT 200",
        )?;
        let rows = statement.query_map(params![project], card_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        rows
    };
    // 合并与否要读 Git，放到阻塞线程里。
    let cards = tokio::task::spawn_blocking(move || {
        let tasks = app.0.tasks.clone();
        rows.into_iter()
            .filter(|card| {
                checked(&app, &project, &card.details).is_ok()
                    && card.proof.as_ref().is_none_or(|proof| check_proof(&app, &project, proof).is_ok())
            })
            .map(|card| {
                let merged = || tasks.as_ref().is_some_and(|t| t.merged(&project, &card.details.work_id));
                let stage = match card.status {
                    CardStatus::Offered => "open",
                    CardStatus::Accepted => "doing",
                    CardStatus::Returned if merged() => "merged",
                    CardStatus::Returned => "verify",
                };
                BoardCard { card, stage }
            })
            .collect::<Vec<_>>()
    })
    .await
    .map_err(|_| Error::Unavailable)?;
    Ok(Json(cards))
}

pub(crate) fn routes() -> Router<App> {
    Router::new().route("/v1/projects/{project}/cards", get(board).post(create))
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    };

    use axum::{body::Body, http::Request};
    use http_body_util::BodyExt;
    use serde_json::json;
    use tower::ServiceExt;

    use super::*;

    struct FakeTasks(AtomicU32);

    impl TaskFactory for FakeTasks {
        fn create_light(&self, project: &str, _: &str, worker: &str, title: &str, command: Option<Vec<String>>)
            -> Result<NewTask> {
            assert_eq!(project, "alpha");
            assert!(!title.is_empty() && title.chars().count() <= 80 && !title.contains('\n'));
            let n = self.0.fetch_add(1, Ordering::SeqCst) + 1;
            let work_id = format!("wk-20261204-0100-{n:04x}");
            Ok(NewTask {
                branch: format!("handback/{worker}/{work_id}"),
                work_id,
                repo: "demo/alpha".into(),
                base_sha: "1".repeat(40),
                command: command.unwrap_or_else(|| vec!["cargo".into(), "test".into(), "--locked".into()]),
            })
        }

        fn merged(&self, _: &str, work_id: &str) -> bool {
            work_id.ends_with("0001")
        }
    }

    const ALICE: &str = concat!("bm_", "card_fixture_alice_member_0123456789ab");
    const BOB: &str = concat!("bm_", "card_fixture_bob_member_0123456789abcd");

    fn fixture(tasks: bool) -> App {
        let cfg: crate::AccessConfig = serde_json::from_value(json!({
            "projects": { "alpha": { "public_engineering": true, "repos": ["demo/alpha"] } },
            "grants": { "alice": { "alpha": "write" }, "bob": { "alpha": "write" }, "reader": { "alpha": "read" } },
            "tokens": [
                { "kind": "member", "member": "alice", "sha256": crate::digest(ALICE) },
                { "kind": "member", "member": "bob", "sha256": crate::digest(BOB) }
            ]
        }))
        .unwrap();
        let app = App::new(crate::Database::memory().unwrap(), cfg, crate::Outbound::default()).unwrap();
        if tasks { app.with_task_factory(Arc::new(FakeTasks(AtomicU32::new(0)))).unwrap() } else { app }
    }

    async fn send(app: &App, method: &str, uri: &str, token: &str, payload: Option<Value>) -> (u16, Value) {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header("authorization", format!("Bearer {token}"))
            .header("x-bridge", "1")
            .header("content-type", "application/json");
        let body = payload.map_or_else(Body::empty, |v| Body::from(v.to_string()));
        let resp = crate::router(app.clone()).oneshot(req.body(body).unwrap()).await.unwrap();
        let code = resp.status().as_u16();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (code, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    fn stages(board: &Value) -> Vec<(String, String)> {
        board
            .as_array()
            .unwrap()
            .iter()
            .map(|c| (c["work_id"].as_str().unwrap().to_owned(), c["stage"].as_str().unwrap().to_owned()))
            .collect()
    }

    #[tokio::test]
    async fn one_sentence_cards_lock_a_task_open_a_thread_and_reach_the_worker() {
        let app = fixture(true);
        let goal = "把导出按钮挪到右上角\n细节见话题";
        let (code, own) =
            send(&app, "POST", "/v1/projects/alpha/cards", ALICE, Some(json!({"goal": format!("  {goal} ")}))).await;
        assert_eq!(code, 201, "{own}");
        assert_eq!(own["status"], "accepted");
        assert_eq!((own["from_member"].as_str(), own["to_member"].as_str()), (Some("alice"), Some("alice")));
        assert_eq!((own["goal"].as_str(), own["prompt"].as_str()), (Some(goal), Some(goal)));
        assert_eq!(own["criteria"], json!(["cargo", "test", "--locked"]));
        let own_id = own["work_id"].as_str().unwrap().to_owned();
        assert_eq!(own["branch"], format!("handback/alice/{own_id}"));

        let (code, given) = send(&app, "POST", "/v1/projects/alpha/cards", ALICE,
            Some(json!({"goal":"修一下登录页","to_member":"bob","command":["make","check"]}))).await;
        assert_eq!(code, 201, "{given}");
        assert_eq!(given["status"], "offered");
        assert_eq!(given["criteria"], json!(["make", "check"]));
        let given_id = given["work_id"].as_str().unwrap().to_owned();
        {
            let db = app.0.database.lock().unwrap();
            let mut statement =
                db.prepare("SELECT member_id,kind,reference FROM link_events WHERE project_id='alpha'").unwrap();
            let events = statement
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap();
            assert!(events.contains(&("alice".into(), "help-accepted".into(), own_id.clone())), "{events:?}");
            assert!(events.contains(&("bob".into(), "help-offered".into(), given_id.clone())), "{events:?}");
            let thread = own["thread_id"].as_i64().unwrap();
            let first: (String, String) = db
                .query_row(
                    "SELECT author,text FROM chat_messages WHERE project_id='alpha' AND thread_id=?1 ORDER BY id LIMIT 1",
                    [thread],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(first, ("alice".into(), goal.into()));
            let title: String = db
                .query_row("SELECT title FROM chat_threads WHERE project_id='alpha' AND id=?1", [thread], |r| r.get(0))
                .unwrap();
            assert_eq!(title, "把导出按钮挪到右上角");
        }

        // 不能派给没有写权限的人；目标不能是空的；不认识的字段拒收。
        let post = |payload: Value| send(&app, "POST", "/v1/projects/alpha/cards", ALICE, Some(payload));
        assert_eq!(post(json!({"goal":"x","to_member":"reader"})).await.0, 403);
        assert_eq!(post(json!({"goal":"x","to_member":"Bad Name"})).await.0, 403);
        assert_eq!(post(json!({"goal":"   "})).await.0, 400);
        assert_eq!(post(json!({"goal":"x","level":"strict"})).await.0, 400);

        // 看板：给 bob 的待接、自己的在做；bob 接了就在做。
        let (code, board) = send(&app, "GET", "/v1/projects/alpha/cards", BOB, None).await;
        assert_eq!(code, 200, "{board}");
        assert_eq!(stages(&board), vec![(given_id.clone(), "open".into()), (own_id.clone(), "doing".into())]);
        assert_eq!(send(&app, "POST", &format!("/v1/projects/alpha/help/{given_id}/accept"), BOB, None).await.0, 200);
        let (_, board) = send(&app, "GET", "/v1/projects/alpha/cards", ALICE, None).await;
        assert_eq!(stages(&board), vec![(given_id.clone(), "doing".into()), (own_id.clone(), "doing".into())]);

        // 交回之后待验收；宿主合并过的算已合并。
        let proof = json!({"base_sha":"1".repeat(40),"head_sha":"2".repeat(40),"test_exit_code":0,
            "diff_stat":[{"path":"src/a.rs","insertions":1,"deletions":0}],"review":"pass","summary":"done"}).to_string();
        app.0.database.lock().unwrap()
            .execute("UPDATE help_cards SET status='returned',proof=?1 WHERE project_id='alpha'", [proof])
            .unwrap();
        let (_, board) = send(&app, "GET", "/v1/projects/alpha/cards", ALICE, None).await;
        assert_eq!(stages(&board), vec![(given_id, "verify".into()), (own_id, "merged".into())]);
    }

    #[tokio::test]
    async fn a_request_number_makes_card_creation_safe_to_retry() {
        let app = fixture(true);
        let post = |payload: Value| send(&app, "POST", "/v1/projects/alpha/cards", ALICE, Some(payload));
        let (code, first) = post(json!({"goal":"补上导出测试","request_id":"req-0001-abcd"})).await;
        assert_eq!(code, 201, "{first}");
        // 同一个号再来：原样返回第一张，不再出卡。
        let (code, again) = post(json!({"goal":"补上导出测试","request_id":"req-0001-abcd"})).await;
        assert_eq!((code, &again["work_id"]), (200, &first["work_id"]), "{again}");
        // 别人用同一个号，是别人的卡。
        let (code, bob) =
            send(&app, "POST", "/v1/projects/alpha/cards", BOB, Some(json!({"goal":"x","request_id":"req-0001-abcd"}))).await;
        assert_eq!(code, 201, "{bob}");
        assert_ne!(bob["work_id"], first["work_id"]);
        // 号的格式不对拒收；出卡失败放掉号，修好再用同一个号能出。
        assert_eq!(post(json!({"goal":"x","request_id":"short"})).await.0, 400);
        assert_eq!(post(json!({"goal":"x","request_id":"has space 0001"})).await.0, 400);
        assert_eq!(post(json!({"goal":"x","to_member":"reader","request_id":"req-0002-abcd"})).await.0, 403);
        assert_eq!(post(json!({"goal":"x","request_id":"req-0002-abcd"})).await.0, 201);
        // 正在出的号（还没有卡）回冲突，让客户端稍后再试。
        app.0.database.lock().unwrap()
            .execute("INSERT INTO card_requests(project_id,member,request_id,created_at) VALUES ('alpha','alice','req-0003-abcd',0)", [])
            .unwrap();
        assert_eq!(post(json!({"goal":"x","request_id":"req-0003-abcd"})).await.0, 409);
        let (_, board) = send(&app, "GET", "/v1/projects/alpha/cards", ALICE, None).await;
        assert_eq!(board.as_array().unwrap().len(), 3, "{board}");
    }

    #[tokio::test]
    async fn cards_need_a_host_task_board() {
        let app = fixture(false);
        assert_eq!(send(&app, "POST", "/v1/projects/alpha/cards", ALICE, Some(json!({"goal":"x"}))).await.0, 503);
        let (code, board) = send(&app, "GET", "/v1/projects/alpha/cards", ALICE, None).await;
        assert_eq!((code, board), (200, json!([])));
    }
}
