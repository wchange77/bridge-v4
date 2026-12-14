//! 公共助手的每日一帖（第 5 步「舰艇开始主动找你」，用户 12-04 定）。
//!
//! 每个项目一个「每日一帖」话题。舰艇所在机器的早上 9 点以后发一条：昨天合并的卡、超过一天没动静的卡、
//! 等审查的卡、昨天新的风向。什么都没有就不发，同一天只发一次。不调模型。
//! 设备告警不写进去：各人只该看自己的设备。

use std::{collections::BTreeSet, time::Duration};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::{
    App, Result,
    cards::title_of,
    chat::{BOT, append, checked_text, tell_project},
    components::ComponentId,
    help::{Card, card_row, check_proof, checked, lookup},
    link::LinkKind,
    now_sql,
};

#[cfg(test)]
mod tests;

pub(crate) const DAY: i64 = 86_400;
/// 本机时间几点以后发：早上 9 点。
pub(crate) const POST_AT: i64 = 9 * 3600;
/// 后台多久看一次。
const EVERY: Duration = Duration::from_secs(10 * 60);
/// 每样最多列几条，多了写「还有 N 张」。
const MAX_LINES: usize = 10;
/// 风向最多列几条。
const MAX_NEWS: usize = 3;
/// 话题的标题和请求号：每个项目只建一次。
const TITLE: &str = "每日一帖";
pub(crate) const THREAD: &str = "daily";
/// 一条帖子最长多少字节：三样各十条、标题最长八十个字，再加三条风向。
const MAX_POST: usize = 16_384;

/// 一天要说的事。条目都已经过了检查。
#[derive(Default)]
pub(crate) struct Day {
    /// 昨天合并的卡：标题、接卡人。
    pub(crate) merged: Vec<(String, String)>,
    /// 超过一天没动静的卡：标题、接卡人、最后一次动静（Unix 秒）。
    pub(crate) stale: Vec<(String, String, i64)>,
    /// 等审查的卡：标题、还没审的人。
    pub(crate) reviews: Vec<(String, Vec<String>)>,
    /// 昨天新的风向：标题。
    pub(crate) news: Vec<String>,
}

/// 拼帖子。`today` 是本机时区的今天（1970-01-01 起第几天），`offset` 是本机时区比 UTC 快几秒。四样都空回 None。
pub(crate) fn compose(day: &Day, today: i64, offset: i64) -> Option<String> {
    if day.merged.is_empty() && day.stale.is_empty() && day.reviews.is_empty() && day.news.is_empty() {
        return None;
    }
    let (_, month, date) = civil_from_days(today - 1);
    let mut lines = vec![format!("每日一帖 · {month}月{date}日（昨天）")];
    if !day.merged.is_empty() {
        section(&mut lines, format!("合并了 {} 张卡：", day.merged.len()),
            day.merged.iter().map(|(title, worker)| format!("{title}（{worker}）")));
    }
    if !day.stale.is_empty() {
        section(&mut lines, format!("超过一天没动静 {} 张：", day.stale.len()),
            day.stale.iter().map(|(title, worker, at)| format!("{title}（{worker} 在做，最后一次动静 {}）", when(*at, offset))));
    }
    if !day.reviews.is_empty() {
        section(&mut lines, format!("等审查 {} 张：", day.reviews.len()),
            day.reviews.iter().map(|(title, reviewers)| format!("{title}（等 {}）", reviewers.join("、"))));
    }
    if !day.news.is_empty() {
        lines.push("新的风向：".into());
        lines.extend(day.news.iter().take(MAX_NEWS).map(|title| format!("- {title}")));
    }
    Some(lines.join("\n"))
}

/// 一样事：先一行总数，再最多十条，多了写还有几张。
fn section(lines: &mut Vec<String>, head: String, items: impl ExactSizeIterator<Item = String>) {
    let more = items.len().saturating_sub(MAX_LINES);
    lines.push(head);
    lines.extend(items.take(MAX_LINES).map(|item| format!("- {item}")));
    if more > 0 {
        lines.push(format!("还有 {more} 张"));
    }
}

/// 本机时间写成「12月3日 18:20」。
pub(crate) fn when(at: i64, offset: i64) -> String {
    let local = at + offset;
    let (_, month, date) = civil_from_days(local.div_euclid(DAY));
    let seconds = local.rem_euclid(DAY);
    format!("{month}月{date}日 {:02}:{:02}", seconds / 3600, seconds % 3600 / 60)
}

/// 风向的发布时间是 UTC：2026-12-04T16:00:00Z。
pub(crate) fn utc(at: i64) -> String {
    let (year, month, date) = civil_from_days(at.div_euclid(DAY));
    let seconds = at.rem_euclid(DAY);
    format!("{year:04}-{month:02}-{date:02}T{:02}:{:02}:{:02}Z", seconds / 3600, seconds % 3600 / 60, seconds % 60)
}

/// 1970-01-01 起第几天是哪年哪月哪日（Howard Hinnant 的算法）。
pub(crate) fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z - era * 146_097;
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 { shifted + 3 } else { shifted - 9 };
    (year_of_era + era * 400 + i64::from(month <= 2), month, day)
}

/// 本机时区在 `at` 那一刻比 UTC 快几秒。查不到就当 UTC。
#[cfg(unix)]
#[allow(clippy::unnecessary_cast)] // tm_gmtoff 是 c_long，各平台宽度不同。
pub(crate) fn local_offset(at: i64) -> i64 {
    let time = at as libc::time_t;
    // SAFETY: 两个指针都指向本函数里活着的值；localtime_r 只写 `tm`。
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&time, &mut tm) }.is_null() {
        return 0;
    }
    tm.tm_gmtoff as i64
}

/// 别的平台当 UTC。
#[cfg(not(unix))]
pub(crate) fn local_offset(_: i64) -> i64 {
    0
}

/// 现在该不该发：本机时间过了 9 点，今天还没发完。该发就回本机的今天。
fn due(now: i64, offset: i64, done: Option<i64>) -> Option<i64> {
    let local = now + offset;
    let today = local.div_euclid(DAY);
    (done != Some(today) && local.rem_euclid(DAY) >= POST_AT).then_some(today)
}

/// 这一轮：现在、本机时区、本机的今天、昨天的起止（Unix 秒，左闭右开）、帖子的请求号、昨天的风向。
struct Round {
    now: i64,
    offset: i64,
    today: i64,
    since: i64,
    until: i64,
    request: String,
    news: Vec<String>,
}

/// 发今天的每日一帖。`now` 是现在（Unix 秒），`offset` 是本机时区比 UTC 快几秒；「昨天」是本机时区里今天之前的那一天。
/// 一个项目出错不挡别的项目：都试过以后回第一个错。回这一轮发了几个项目。
pub(crate) fn post_daily(app: &App, now: i64, offset: i64) -> Result<usize> {
    if !app.component_enabled(ComponentId::Daily) || !app.component_enabled(ComponentId::Chat) {
        return Ok(0);
    }
    let today = (now + offset).div_euclid(DAY);
    // 夏令时切换的那天差一个钟头，不管。
    let until = today * DAY - offset;
    let since = until - DAY;
    let (year, month, date) = civil_from_days(today);
    let news = if app.component_enabled(ComponentId::Radar) {
        app.radar_titles(&utc(since), &utc(until), MAX_NEWS)?.iter().map(|title| title_of(title)).collect()
    } else {
        Vec::new()
    };
    let round = Round { now, offset, today, since, until, request: format!("daily-{year:04}{month:02}{date:02}"), news };
    let mut posted = 0;
    let mut failed = None;
    for project in app.0.access.projects() {
        match post_project(app, &project, &round) {
            Ok(true) => posted += 1,
            Ok(false) => {}
            Err(err) => {
                failed.get_or_insert(err);
            }
        }
    }
    failed.map_or(Ok(posted), Err)
}

/// 给一个项目发今天的帖子。今天发过了、没东西可说回 false。
fn post_project(app: &App, project: &str, round: &Round) -> Result<bool> {
    {
        let db = app.0.database.lock()?;
        if let Some(thread) = thread_of(&db, project)? && posted(&db, project, thread, &round.request)? {
            return Ok(false);
        }
    }
    let Some(text) = compose(&gather(app, project, round)?, round.today, round.offset) else {
        return Ok(false);
    };
    checked_text(app, project, &text, MAX_POST)?;
    let mut db = app.0.database.lock()?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let thread = match thread_of(&tx, project)? {
        Some(thread) => thread,
        None => tx.query_row(
            "INSERT INTO chat_threads(project_id,id,title,created_by,request_id,created_at)
            SELECT ?1,coalesce(max(id),0)+1,?2,?3,?4,?5 FROM chat_threads WHERE project_id=?1 RETURNING id",
            params![project, TITLE, BOT, THREAD, now_sql()],
            |row| row.get(0),
        )?,
    };
    // 两轮撞在一起时只发一条。
    if posted(&tx, project, thread, &round.request)? {
        return Ok(false);
    }
    append(&tx, project, thread, "bot", BOT, &text, Some(&round.request))?;
    tell_project(app, &tx, project, LinkKind::ChatUpdated, &thread.to_string())?;
    tx.commit()?;
    app.0.link_changed.send_replace(());
    Ok(true)
}

/// 这个项目的「每日一帖」话题。
fn thread_of(db: &Connection, project: &str) -> Result<Option<i64>> {
    Ok(db
        .query_row(
            "SELECT id FROM chat_threads WHERE project_id=?1 AND created_by=?2 AND request_id=?3",
            params![project, BOT, THREAD],
            |row| row.get(0),
        )
        .optional()?)
}

/// 这一天的帖子发过没有。
fn posted(db: &Connection, project: &str, thread: i64, request: &str) -> Result<bool> {
    Ok(db
        .query_row(
            "SELECT 1 FROM chat_messages WHERE project_id=?1 AND thread_id=?2 AND author=?3 AND request_id=?4",
            params![project, thread, BOT, request],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

/// 看板上看得到的卡才写：细节和交回的证明过检查，标题和要写出来的人名也过检查。回标题。
/// 风向标题逐条按本项目过隐私：一条命中别的项目标签只丢这一条，不挡整篇日帖 / 周报（卡片标题同理走 `shown`）。
pub(crate) fn safe_news(app: &App, project: &str, news: &[String]) -> Vec<String> {
    news.iter().filter(|title| checked_text(app, project, title.as_str(), 640).is_ok()).cloned().collect()
}

pub(crate) fn shown(app: &App, project: &str, card: &Card, names: &[&str]) -> Option<String> {
    let title = title_of(&card.details.goal);
    (checked(app, project, &card.details).is_ok()
        && card.proof.as_ref().is_none_or(|proof| check_proof(app, project, proof).is_ok())
        && checked_text(app, project, &title, 640).is_ok()
        && names.iter().all(|name| app.safe(Some(project), name).is_ok()))
    .then_some(title)
}

/// 一个项目昨天的事。
fn gather(app: &App, project: &str, round: &Round) -> Result<Day> {
    if !app.component_enabled(ComponentId::Cards) {
        return Ok(Day { news: safe_news(app, project, &round.news), ..Day::default() });
    }
    let tasks = app.0.tasks.clone();
    // 等审查的卡由宿主按任务板上记下的证据算，不跑 git。
    let waiting = tasks.as_ref().map(|tasks| tasks.waiting_reviews(project)).unwrap_or_default();
    let (merges, reviews, idle) = {
        let db = app.0.database.lock()?;
        let card = |work: &str| lookup(app, &db, project, work).ok().flatten();
        // 昨天门卫放行的合并。这条记在真合并之前，合并可能没成：下面再向任务板核一遍。
        let mut statement = db.prepare(
            "SELECT work_id FROM call_audit WHERE project_id=?1 AND surface='pod' AND action='merge' AND verdict='allow'
            AND work_id IS NOT NULL AND ts>=?2 AND ts<?3 GROUP BY work_id ORDER BY min(ts), work_id",
        )?;
        let worked = statement
            .query_map(params![project, round.since, round.until], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let merges: Vec<_> = worked.into_iter().filter_map(|work| Some((card(&work)?, work))).collect();
        let reviews: Vec<_> =
            waiting.into_iter().filter_map(|(work, reviewers)| Some((card(&work)?, work, reviewers))).collect();
        // 在做的卡和最后一次动静：话题里最后一条消息，没有就是出卡的时候。
        let mut statement = db.prepare(
            "SELECT c.thread_id,c.from_member,c.details,c.status,c.proof,max(c.created_at,coalesce((SELECT max(m.created_at)
            FROM chat_messages m WHERE m.project_id=c.project_id AND m.thread_id=c.thread_id),0)) AS last
            FROM help_cards c WHERE c.project_id=?1 AND c.status='accepted' ORDER BY last, c.work_id",
        )?;
        let idle = statement
            .query_map(params![project], |row| Ok((card_row(row)?, row.get::<_, i64>(5)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        (merges, reviews, idle)
    };
    let mut day = Day { news: safe_news(app, project, &round.news), ..Day::default() };
    // 等审查、昨天合并了的卡不算没动静：活不在接卡人手上。
    let mut busy: BTreeSet<String> = reviews.iter().map(|(_, work, _)| work.clone()).collect();
    for (card, work) in merges {
        let Some(title) = shown(app, project, &card, &[card.details.to_member.as_str()]) else { continue };
        // 合并了没有要读 Git，不拿着库锁。
        if tasks.as_ref().is_some_and(|tasks| tasks.merged(project, &work)) {
            day.merged.push((title, card.details.to_member));
            busy.insert(work);
        }
    }
    for (card, _, reviewers) in reviews {
        let names: Vec<&str> = reviewers.iter().map(String::as_str).collect();
        let Some(title) = shown(app, project, &card, &names) else { continue };
        day.reviews.push((title, reviewers));
    }
    for (card, last) in idle {
        if last >= round.now - DAY || busy.contains(&card.details.work_id) {
            continue;
        }
        let Some(title) = shown(app, project, &card, &[card.details.to_member.as_str()]) else { continue };
        day.stale.push((title, card.details.to_member, last));
    }
    Ok(day)
}

impl App {
    /// 起每日一帖的后台任务：每 10 分钟醒一次，舰艇本机时间过了 9 点、今天还没发完就发。
    /// 要在 tokio 运行时里调；不在运行时里不起，回 false。出错只记日志，不影响别的。
    pub fn start_daily_posts(&self) -> bool {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return false;
        };
        let app = self.clone();
        runtime.spawn(async move {
            let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + EVERY, EVERY);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            // 发完了的那天。重启以后从头看一遍：发过的项目按请求号跳过。
            let mut done = None;
            let mut failing: Option<String> = None;
            loop {
                ticker.tick().await;
                if !app.component_enabled(ComponentId::Daily) || !app.component_enabled(ComponentId::Chat) {
                    continue;
                }
                let now = now_sql();
                let offset = local_offset(now);
                let Some(today) = due(now, offset, done) else { continue };
                let worker = app.clone();
                let outcome = match tokio::task::spawn_blocking(move || post_daily(&worker, now, offset)).await {
                    Ok(Ok(_)) => None,
                    Ok(Err(err)) => Some(format!("{err:?}")),
                    Err(_) => Some("中途出错".to_owned()),
                };
                if outcome.is_none() {
                    done = Some(today);
                }
                // 只在情况变了时记一行，不每 10 分钟刷屏。
                if outcome != failing {
                    match &outcome {
                        Some(why) => eprintln!("每日一帖没发完（{why}），10 分钟后再试"),
                        None => eprintln!("每日一帖又发出去了"),
                    }
                    failing = outcome;
                }
            }
        });
        true
    }
}
