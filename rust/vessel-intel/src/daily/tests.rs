use std::sync::{Arc, Mutex};

use axum::{body::Body, http::Request};
use http_body_util::BodyExt;
use rusqlite::params;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::*;
use crate::{
    AccessConfig, Database, Error, NewTask, Outbound, TaskFactory,
    guard::{Surface, Verdict, insert_audit_event},
};

/// 东八区 12月5日 0 点：「昨天」从这里开始。
const YESTERDAY: i64 = 1_796_400_000;
/// 东八区 12月6日 9:30。
const NOW: i64 = 1_796_520_600;
const EAST8: i64 = 8 * 3600;
const HOUR: i64 = 3600;
const OWNER: &str = concat!("bm_", "daily_fixture_owner_member_0123456789");

/// 东八区 2026 年 12 月 `date` 日 `hour`:`minute`。
fn at(date: i64, hour: i64, minute: i64) -> i64 {
    YESTERDAY + (date - 5) * DAY + hour * HOUR + minute * 60
}

/// 本机（东八区）的今天。
fn local_day(now: i64) -> i64 {
    (now + EAST8).div_euclid(DAY)
}

/// 假的任务板：哪些合并了、哪些等审查，测试里直接给。
#[derive(Default)]
struct Board {
    merged: Mutex<Vec<String>>,
    waiting: Mutex<Vec<(String, Vec<String>)>>,
}

impl TaskFactory for Board {
    fn create_card(&self, _: &str, _: &str, _: &str, _: &str, _: Option<Vec<String>>, _: Option<&str>) -> Result<NewTask> {
        Err(Error::Unavailable)
    }

    fn review(&self, _: &str, _: &str, _: &str, _: &str, _: &str, _: &str, _: bool) -> Result<()> {
        Err(Error::Unavailable)
    }

    fn merged(&self, _: &str, work_id: &str) -> bool {
        self.merged.lock().unwrap().iter().any(|work| work == work_id)
    }

    fn waiting_reviews(&self, project: &str) -> Vec<(String, Vec<String>)> {
        if project == "alpha" { self.waiting.lock().unwrap().clone() } else { Vec::new() }
    }
}

/// alpha 有 owner、bob、carol，beta 只有 dave。
fn fixture() -> (App, Arc<Board>) {
    let cfg: AccessConfig = serde_json::from_value(json!({
        "projects": { "alpha": { "public_engineering": true, "repos": ["demo/alpha"] },
            "beta": { "public_engineering": true, "repos": ["demo/beta"] } },
        "grants": { "owner": { "alpha": "write" }, "bob": { "alpha": "write" }, "carol": { "alpha": "write" },
            "dave": { "beta": "write" } },
        "tokens": [{ "kind": "member", "member": "owner", "sha256": crate::digest(OWNER) }]
    }))
    .unwrap();
    let board = Arc::new(Board::default());
    let app = App::new(Database::memory().unwrap(), cfg, Outbound::default()).unwrap().with_task_factory(board.clone()).unwrap();
    (app, board)
}

/// 记一张 alpha 的卡：话题、卡、话题里的消息，时间照给的。
fn card(app: &App, work: &str, worker: &str, goal: &str, status: &str, created: i64, said: &[i64]) {
    let db = app.0.database.lock().unwrap();
    let thread: i64 = db
        .query_row(
            "INSERT INTO chat_threads(project_id,id,title,created_by,request_id,created_at)
            SELECT 'alpha',coalesce(max(id),0)+1,?1,'owner',?2,?3 FROM chat_threads WHERE project_id='alpha' RETURNING id",
            params![title_of(goal), work, created],
            |row| row.get(0),
        )
        .unwrap();
    let details = json!({"work_id":work,"repo":"demo/alpha","branch":format!("handback/{worker}/{work}"),"goal":goal,
        "prompt":goal,"criteria":["cargo test"],"to_member":worker});
    let proof = (status == "returned").then(|| {
        json!({"base_sha":"1".repeat(40),"head_sha":"2".repeat(40),"test_exit_code":0,
            "diff_stat":[{"path":"src/a.rs","insertions":1,"deletions":0}],"review":"pass","summary":"done"})
        .to_string()
    });
    db.execute(
        "INSERT INTO help_cards(project_id,work_id,thread_id,from_member,to_member,details,status,proof,created_at)
        VALUES ('alpha',?1,?2,'owner',?3,?4,?5,?6,?7)",
        params![work, thread, worker, details.to_string(), status, proof, created],
    )
    .unwrap();
    for (n, said) in said.iter().enumerate() {
        db.execute(
            "INSERT INTO chat_messages(project_id,thread_id,id,author,kind,text,created_at) VALUES ('alpha',?1,?2,?3,'member','进展',?4)",
            params![thread, n as i64 + 1, worker, said],
        )
        .unwrap();
    }
}

/// 门卫记下的一次合并。
fn merge(app: &App, work: &str, ts: i64, verdict: Verdict) {
    let db = app.0.database.lock().unwrap();
    insert_audit_event(&db, ts, Some(work), "alpha", "owner", Surface::Pod, "merge", "head", &[], verdict, "").unwrap();
}

/// 收件箱里的一条风向。
fn news(app: &App, id: &str, title: &str, published_at: &str) {
    let brief = json!({"source":"trendradar","id":id,"title":title,"summary":"","url":format!("https://example.org/{id}"),
        "published_at":published_at});
    app.0.database.lock().unwrap()
        .execute("INSERT INTO radar_public VALUES ('trendradar',?1,?2,?3)", params![id, published_at, brief.to_string()])
        .unwrap();
}

/// 助手建的话题有几个。
fn daily_threads(app: &App, project: &str) -> i64 {
    app.0.database.lock().unwrap()
        .query_row("SELECT count(*) FROM chat_threads WHERE project_id=?1 AND created_by=?2", params![project, BOT], |row| row.get(0))
        .unwrap()
}

/// 「每日一帖」话题里的帖子：请求号、作者、类型、正文。
fn posts(app: &App, project: &str) -> Vec<(String, String, String, String)> {
    let db = app.0.database.lock().unwrap();
    let mut statement = db
        .prepare(
            "SELECT m.request_id,m.author,m.kind,m.text FROM chat_messages m JOIN chat_threads t
            ON t.project_id=m.project_id AND t.id=m.thread_id WHERE t.project_id=?1 AND t.created_by=?2 ORDER BY m.id",
        )
        .unwrap();
    statement
        .query_map(params![project, BOT], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
}

/// 某人收到的提醒：类型、引用。
fn events(app: &App, project: &str, member: &str) -> Vec<(String, String)> {
    let db = app.0.database.lock().unwrap();
    let mut statement =
        db.prepare("SELECT kind,reference FROM link_events WHERE project_id=?1 AND member_id=?2 ORDER BY seq").unwrap();
    statement.query_map(params![project, member], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap()
}

async fn get(app: &App, uri: &str) -> Value {
    let req = Request::builder().uri(uri).header("authorization", format!("Bearer {OWNER}")).body(Body::empty()).unwrap();
    let resp = crate::router(app.clone()).oneshot(req).await.unwrap();
    assert_eq!(resp.status().as_u16(), 200, "{uri}");
    serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap()
}

#[test]
fn compose_writes_each_kind_in_order_and_nothing_for_an_empty_day() {
    let today = local_day(NOW);
    assert_eq!(compose(&Day::default(), today, EAST8), None);
    let day = Day {
        merged: vec![("把导出按钮挪到右上角".into(), "bob".into())],
        stale: vec![("补一页使用说明".into(), "carol".into(), at(3, 18, 20))],
        reviews: vec![("给表格加排序".into(), vec!["owner".into()])],
        news: vec!["某条标题".into()],
    };
    assert_eq!(
        compose(&day, today, EAST8).unwrap(),
        "每日一帖 · 12月5日（昨天）\n合并了 1 张卡：\n- 把导出按钮挪到右上角（bob）\n超过一天没动静 1 张：\n\
         - 补一页使用说明（carol 在做，最后一次动静 12月3日 18:20）\n等审查 1 张：\n- 给表格加排序（等 owner）\n新的风向：\n- 某条标题"
    );
    // 只有一样也发；空的几样连标题都不写。
    let only = |day: Day| compose(&day, today, EAST8).unwrap();
    assert_eq!(only(Day { merged: day.merged.clone(), ..Day::default() }),
        "每日一帖 · 12月5日（昨天）\n合并了 1 张卡：\n- 把导出按钮挪到右上角（bob）");
    assert_eq!(only(Day { stale: day.stale.clone(), ..Day::default() }),
        "每日一帖 · 12月5日（昨天）\n超过一天没动静 1 张：\n- 补一页使用说明（carol 在做，最后一次动静 12月3日 18:20）");
    assert_eq!(only(Day { reviews: vec![("给表格加排序".into(), vec!["owner".into(), "carol".into()])], ..Day::default() }),
        "每日一帖 · 12月5日（昨天）\n等审查 1 张：\n- 给表格加排序（等 owner、carol）");
    assert_eq!(only(Day { news: day.news.clone(), ..Day::default() }), "每日一帖 · 12月5日（昨天）\n新的风向：\n- 某条标题");
}

#[test]
fn long_lists_stop_at_ten_and_count_the_rest() {
    let day = Day {
        merged: (1..=12).map(|n| (format!("卡{n}"), "bob".into())).collect(),
        stale: (1..=10).map(|n| (format!("旧卡{n}"), "carol".into(), at(3, 18, 20))).collect(),
        reviews: (1..=11).map(|n| (format!("待审{n}"), vec!["owner".into()])).collect(),
        news: (1..=5).map(|n| format!("标题{n}")).collect(),
    };
    let mut expected = vec!["每日一帖 · 12月5日（昨天）".to_owned(), "合并了 12 张卡：".into()];
    expected.extend((1..=10).map(|n| format!("- 卡{n}（bob）")));
    expected.push("还有 2 张".into());
    expected.push("超过一天没动静 10 张：".into());
    expected.extend((1..=10).map(|n| format!("- 旧卡{n}（carol 在做，最后一次动静 12月3日 18:20）")));
    expected.push("等审查 11 张：".into());
    expected.extend((1..=10).map(|n| format!("- 待审{n}（等 owner）")));
    expected.push("还有 1 张".into());
    expected.push("新的风向：".into());
    expected.extend((1..=3).map(|n| format!("- 标题{n}")));
    assert_eq!(compose(&day, local_day(NOW), EAST8).unwrap(), expected.join("\n"));
}

#[test]
fn dates_follow_the_vessels_clock() {
    // 最后一次动静按本机时区写。
    let seen = at(3, 18, 20);
    assert_eq!(when(seen, EAST8), "12月3日 18:20");
    assert_eq!(when(seen, 0), "12月3日 10:20");
    assert_eq!(when(seen, -5 * HOUR), "12月3日 05:20");
    assert_eq!((when(at(6, 0, 0), EAST8), when(at(6, 0, 0) - 60, EAST8)), ("12月6日 00:00".into(), "12月5日 23:59".into()));
    // 标题写昨天：跨年、闰年二月。
    let news = Day { news: vec!["某条标题".into()], ..Day::default() };
    let head = |today: i64| compose(&news, today, 0).unwrap().lines().next().unwrap().to_owned();
    assert_eq!(head(20_793), "每日一帖 · 12月5日（昨天）");
    assert_eq!(head(20_819), "每日一帖 · 12月31日（昨天）");
    assert_eq!(head(21_244), "每日一帖 · 2月29日（昨天）");
    // 风向的时间是 UTC。
    assert_eq!((utc(YESTERDAY), utc(0)), ("2026-12-04T16:00:00Z".into(), "1970-01-01T00:00:00Z".into()));
    // 本机 9 点以后、今天还没发完才发；东八区的 9:30 在 UTC 还是 1:30。
    let today = local_day(NOW);
    assert_eq!(due(NOW, EAST8, None), Some(today));
    assert_eq!(due(at(6, 9, 0) - 1, EAST8, None), None);
    assert_eq!(due(at(6, 9, 0), EAST8, Some(today - 1)), Some(today));
    assert_eq!(due(at(6, 23, 59), EAST8, Some(today)), None);
    assert_eq!(due(NOW + DAY, EAST8, Some(today)), Some(today + 1));
    assert_eq!(due(NOW, 0, None), None);
    // 本机时区不会超过 UTC 前后 14 个钟头。
    assert!(local_offset(NOW).abs() <= 14 * HOUR);
}

#[test]
fn the_daily_task_starts_only_inside_a_runtime() {
    let (app, _) = fixture();
    assert!(!app.start_daily_posts());
    let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    assert!(runtime.block_on(async { app.start_daily_posts() }));
}

#[test]
fn a_quiet_day_posts_nothing_and_opens_no_thread() {
    let (app, board) = fixture();
    // 刚动过的卡、等人接的旧卡、交回了的旧卡、前天合并的卡、前天和今天的风向：都不用说。
    card(&app, "wk-20261201-0900-0001", "bob", "刚动过的卡", "accepted", at(1, 9, 0), &[NOW - HOUR]);
    card(&app, "wk-20261201-0900-0002", "bob", "等人接的卡", "offered", at(1, 9, 0), &[]);
    card(&app, "wk-20261201-0900-0003", "bob", "交回了的卡", "returned", at(1, 9, 0), &[at(2, 9, 0)]);
    merge(&app, "wk-20261201-0900-0003", YESTERDAY - 1, Verdict::Allow);
    board.merged.lock().unwrap().push("wk-20261201-0900-0003".into());
    news(&app, "old", "前天的新闻", "2026-12-04T15:59:59Z");
    news(&app, "new", "今天的新闻", "2026-12-05T16:00:00Z");
    assert_eq!(post_daily(&app, NOW, EAST8), Ok(0));
    assert_eq!((daily_threads(&app, "alpha"), daily_threads(&app, "beta")), (0, 0));
}

#[tokio::test]
async fn a_day_goes_once_into_the_projects_daily_thread_and_the_next_day_again() {
    let (app, _) = fixture();
    news(&app, "first", "Headline first", "2026-12-05T01:00:00Z");
    // 风向各项目都一样：两个项目各发一条。
    assert_eq!(post_daily(&app, NOW, EAST8), Ok(2));
    let first = "每日一帖 · 12月5日（昨天）\n新的风向：\n- Headline first";
    let post = |request: &str, text: &str| (request.to_owned(), BOT.to_owned(), "bot".to_owned(), text.to_owned());
    assert_eq!(posts(&app, "alpha"), vec![post("daily-20261206", first)]);
    assert_eq!(posts(&app, "beta"), vec![post("daily-20261206", first)]);
    // 话题是助手建的「每日一帖」；项目里的人都收到提醒，别的项目的人不收。
    let threads = get(&app, "/v1/projects/alpha/threads").await;
    assert_eq!((threads.as_array().unwrap().len(), &threads[0]["title"], &threads[0]["created_by"]),
        (1, &json!("每日一帖"), &json!(BOT)));
    let thread = threads[0]["id"].as_i64().unwrap();
    let said = get(&app, &format!("/v1/projects/alpha/threads/{thread}/messages")).await;
    assert_eq!((&said[0]["text"], &said[0]["author"], &said[0]["kind"]), (&json!(first), &json!(BOT), &json!("bot")));
    for member in ["owner", "bob", "carol"] {
        assert_eq!(events(&app, "alpha", member), vec![("chat-updated".to_owned(), thread.to_string())], "{member}");
    }
    assert!(events(&app, "alpha", "dave").is_empty());

    // 同一天再看几次：不重发。
    assert_eq!(post_daily(&app, NOW + HOUR, EAST8), Ok(0));
    assert_eq!(post_daily(&app, at(6, 23, 59), EAST8), Ok(0));
    assert_eq!(posts(&app, "alpha").len(), 1);
    assert_eq!(events(&app, "alpha", "owner").len(), 1);

    // 第二天：同一个话题里再发一条，写那一天的风向。
    news(&app, "second", "Headline second", "2026-12-06T02:00:00Z");
    assert_eq!(post_daily(&app, NOW + DAY, EAST8), Ok(2));
    assert_eq!(posts(&app, "alpha"), vec![post("daily-20261206", first),
        post("daily-20261207", "每日一帖 · 12月6日（昨天）\n新的风向：\n- Headline second")]);
    assert_eq!((daily_threads(&app, "alpha"), daily_threads(&app, "beta")), (1, 1));
    assert_eq!(get(&app, "/v1/projects/alpha/threads").await.as_array().unwrap().len(), 1);
    // 第三天什么都没有：不发。
    assert_eq!(post_daily(&app, NOW + 2 * DAY, EAST8), Ok(0));
    assert_eq!(posts(&app, "alpha").len(), 2);
}

#[test]
fn the_post_takes_merges_the_board_confirms_idle_cards_and_waiting_reviews() {
    let (app, board) = fixture();
    let old = at(1, 9, 0);
    // 合并：昨天放行、任务板说合并了的才算。
    card(&app, "wk-20261201-0900-000a", "bob", "把导出按钮挪到右上角\n细节见话题", "returned", old, &[at(4, 10, 0)]);
    merge(&app, "wk-20261201-0900-000a", at(5, 10, 0), Verdict::Allow);
    merge(&app, "wk-20261201-0900-000a", at(5, 10, 5), Verdict::Allow);
    card(&app, "wk-20261201-0900-000b", "carol", "改一下首页文案", "returned", old, &[]);
    merge(&app, "wk-20261201-0900-000b", at(5, 11, 0), Verdict::Allow);
    card(&app, "wk-20261201-0900-000c", "bob", "换掉旧图标", "returned", old, &[]);
    merge(&app, "wk-20261201-0900-000c", YESTERDAY - 1, Verdict::Allow);
    card(&app, "wk-20261201-0900-000d", "bob", "删掉调试开关", "returned", old, &[]);
    merge(&app, "wk-20261201-0900-000d", at(5, 12, 0), Verdict::Block);
    // 任务板上合并了、但不是卡的任务不写。
    merge(&app, "wk-20261201-0900-00fe", at(5, 13, 0), Verdict::Allow);
    board.merged.lock().unwrap().extend(
        ["wk-20261201-0900-000a", "wk-20261201-0900-000c", "wk-20261201-0900-000d", "wk-20261201-0900-00fe"].map(str::to_owned));
    // 在做的卡按话题里最后一条消息算，没有消息按出卡的时候算；正好一天的不算。
    card(&app, "wk-20261201-0900-000e", "carol", "补一页使用说明", "accepted", at(2, 9, 0), &[at(2, 10, 0), at(3, 18, 20)]);
    card(&app, "wk-20261201-0900-000f", "bob", "整理发布清单", "accepted", old, &[at(2, 9, 0), NOW - 2 * HOUR]);
    card(&app, "wk-20261201-0900-0010", "bob", "修一下登录页", "accepted", at(4, 8, 0), &[]);
    card(&app, "wk-20261201-0900-0011", "bob", "等人接的卡", "offered", old, &[]);
    card(&app, "wk-20261201-0900-0012", "carol", "边界上的卡", "accepted", old, &[NOW - DAY]);
    // 过不了检查的不写。
    card(&app, "wk-20261201-0900-0013", "carol", "整理私密日志", "accepted", old, &[]);
    // 等审查的卡来自任务板：不算没动静；没有卡的任务不写。
    card(&app, "wk-20261201-0900-0014", "bob", "给表格加排序", "accepted", old, &[at(3, 12, 0)]);
    board.waiting.lock().unwrap().extend([("wk-20261201-0900-0014".to_owned(), vec!["owner".to_owned()]),
        ("wk-20261201-0900-00ff".to_owned(), vec!["owner".to_owned()])]);
    // 风向：昨天发布的，新的在前，最多三条，只写第一行。
    for (id, title, published_at) in [("a", "Headline A", "2026-12-04T16:00:00Z"), ("b", "Headline B\nsecond line", "2026-12-05T15:59:59Z"),
        ("c", "Headline C", "2026-12-05T08:00:00Z"), ("d", "Headline D", "2026-12-05T09:00:00Z"),
        ("old", "Headline old", "2026-12-04T15:59:59Z"), ("new", "Headline new", "2026-12-05T16:00:00Z")] {
        news(&app, id, title, published_at);
    }

    assert_eq!(post_daily(&app, NOW, EAST8), Ok(2));
    assert_eq!(posts(&app, "alpha")[0].3, "每日一帖 · 12月5日（昨天）\n合并了 1 张卡：\n- 把导出按钮挪到右上角（bob）\n\
        超过一天没动静 2 张：\n- 补一页使用说明（carol 在做，最后一次动静 12月3日 18:20）\n\
        - 修一下登录页（bob 在做，最后一次动静 12月4日 08:00）\n等审查 1 张：\n- 给表格加排序（等 owner）\n\
        新的风向：\n- Headline B\n- Headline D\n- Headline C");
    // 卡和审查只写在自己的项目里。
    assert_eq!(posts(&app, "beta")[0].3, "每日一帖 · 12月5日（昨天）\n新的风向：\n- Headline B\n- Headline D\n- Headline C");
}

#[test]
fn without_a_task_board_there_are_no_merges_or_reviews_to_report() {
    let cfg: AccessConfig = serde_json::from_value(json!({
        "projects": { "alpha": { "public_engineering": true, "repos": ["demo/alpha"] } },
        "grants": { "bob": { "alpha": "write" } }, "tokens": []
    }))
    .unwrap();
    let app = App::new(Database::memory().unwrap(), cfg, Outbound::default()).unwrap();
    card(&app, "wk-20261201-0900-000a", "bob", "把导出按钮挪到右上角", "returned", at(1, 9, 0), &[]);
    merge(&app, "wk-20261201-0900-000a", at(5, 10, 0), Verdict::Allow);
    assert_eq!(post_daily(&app, NOW, EAST8), Ok(0));
    // 没动静的卡照样写。
    card(&app, "wk-20261201-0900-000b", "bob", "补一页使用说明", "accepted", at(1, 9, 0), &[]);
    assert_eq!(post_daily(&app, NOW, EAST8), Ok(1));
    assert_eq!(posts(&app, "alpha")[0].3,
        "每日一帖 · 12月5日（昨天）\n超过一天没动静 1 张：\n- 补一页使用说明（bob 在做，最后一次动静 12月1日 09:00）");
}

#[test]
fn disabled_daily_component_skips_posting_until_reenabled() {
    let (app, _) = fixture();
    card(&app, "wk-20261201-0900-001a", "bob", "补一页使用说明", "accepted", at(1, 9, 0), &[]);
    news(&app, "n-1", "公开风向", "2026-12-05T08:00:00Z");

    // 关闭 Daily 或 Chat 时均跳过发帖，不落库。
    app.set_component_enabled(ComponentId::Daily, false, "owner").unwrap();
    assert_eq!(post_daily(&app, NOW, EAST8), Ok(0));
    assert_eq!(daily_threads(&app, "alpha"), 0);
    app.set_component_enabled(ComponentId::Daily, true, "owner").unwrap();

    app.set_component_enabled(ComponentId::Chat, false, "owner").unwrap();
    assert_eq!(post_daily(&app, NOW, EAST8), Ok(0));
    assert_eq!(daily_threads(&app, "alpha"), 0);
    app.set_component_enabled(ComponentId::Chat, true, "owner").unwrap();

    // 关闭 Radar 与 Cards 时两类数据源都被跳过，空日不发帖。
    app.set_component_enabled(ComponentId::Radar, false, "owner").unwrap();
    app.set_component_enabled(ComponentId::Cards, false, "owner").unwrap();
    assert_eq!(post_daily(&app, NOW, EAST8), Ok(0));

    // 只开启 Cards（Radar 仍关）：发帖仅含卡片，不含风向。
    app.set_component_enabled(ComponentId::Cards, true, "owner").unwrap();
    assert_eq!(post_daily(&app, NOW, EAST8), Ok(1));
    let text = &posts(&app, "alpha")[0].3;
    assert!(text.contains("补一页使用说明"));
    assert!(!text.contains("公开风向"));
}
