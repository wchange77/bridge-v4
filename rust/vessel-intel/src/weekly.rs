//! C 档周报组件引擎：
//! - 安全投影 8092 历史 `vessel_weekly`（仅 `8092-<digits>` 项目）与全局 `vessel_workflow_registry`；
//! - 原生周报读写（`vessel_weekly_reports`），带严格校验、隐私检测（触发门卫 Rule 3 升级）与幂等；
//! - 每周一 09:00 自动汇总上周进展，以及随时可触发的手动刷新与「每周一报」话题幂等播报。

use std::{collections::BTreeSet, sync::LazyLock, time::Duration};

use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, patch, post},
};
use regex::Regex;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    App, Error, Identity, Permission, Result,
    acl::slug,
    cards::title_of,
    chat::{BOT, append, checked_text, tell_project},
    components::ComponentId,
    daily::{self, DAY, POST_AT, civil_from_days, local_offset, safe_news, shown, utc, when},
    decode,
    guard::{self, ActionContext, ApiError, GuardDecision, Surface, Verdict},
    help::{card_row, lookup},
    link::LinkKind,
    now_sql, write_intent,
};

const MAX_LIST: i64 = 200;
const MAX_TITLE_CHARS: usize = 160;
const MAX_BODY_BYTES: usize = 32_768;
const MAX_ATTACHMENTS: usize = 20;
const MAX_ATTACHMENT_NAME_BYTES: usize = 120;
const MAX_ATTACHMENT_PATH_BYTES: usize = 360;
const MAX_ATTACHMENT_SIZE: u64 = 52_428_800; // 50 MiB
/// 单条原生周报最保守 JSON 序列化字节上限（200 × 70 KiB = 13.67 MiB，严格低于 `egress_guard`
/// 16 MiB 上限并留 >= 2.3 MiB 余量，同时高于既有 64 KiB 大响应配额阈值）。
const MAX_NATIVE_WEEKLY_ITEM_JSON_BYTES: usize = 70 * 1024;
const WEEKLY_ITEM_BUDGET_ERROR: &str = "单条周报序列化后超出 70 KiB 上限，请精简正文或附件";
const ALLOWED_WEEKLY_EXTS: &[&str] = &[
    "png", "jpg", "jpeg", "webp", "gif", "mp4", "webm", "mov", "pdf", "md", "txt", "csv", "json",
    "log", "zip", "xlsx", "docx", "pptx",
];
const FORBIDDEN_INNER_EXTS: &[&str] = &[
    "key", "pem", "p12", "pfx", "kdbx", "env", "svg", "html", "htm", "xhtml", "js", "mjs", "cjs",
    "sh", "bash", "zsh", "bat", "cmd", "ps1", "exe", "dll", "so", "dylib", "php", "jsp", "asp",
    "aspx", "cgi", "jar", "msi", "vbs", "hta", "scr", "com", "pif", "reg",
];
const MAX_WEEKLY_MERGED: usize = 20;
const MAX_WEEKLY_DAILY: usize = 7;
const MAX_WEEKLY_MANUAL: usize = 20;
const MAX_WEEKLY_CARDS: usize = 10;
const MAX_WEEKLY_NEWS: usize = 5;
const MAX_CHAT_POST: usize = 16_384;
const WEEKLY_THREAD_TITLE: &str = "每周一报";
const WEEKLY_THREAD_REQ: &str = "weekly";
const REDACTED: &str = "[已按隐私规则隐藏]";
const EVERY: Duration = Duration::from_secs(10 * 60);

static PERIOD_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[0-9]{4}-(?:W[0-9]{2}|[0-9]{2}-[0-9]{2})$").unwrap());

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Attachment {
    pub path: String,
    pub name: String,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct WeeklyItem {
    pub id: String,
    pub source: String,
    pub period: String,
    pub title: String,
    pub body: String,
    pub author: String,
    pub attachments: Vec<Attachment>,
    pub created_at: i64,
    pub updated_at: i64,
    pub updated_by: String,
    pub editable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct WorkflowItem {
    pub id: String,
    pub title: String,
    pub category: String,
    pub tags: String,
    pub body: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct WeeklyResponse {
    pub project_id: String,
    pub can_write: bool,
    pub items: Vec<WeeklyItem>,
    pub workflows: Vec<WorkflowItem>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateWeekly {
    period: String,
    title: String,
    body: String,
    #[serde(default)]
    attachments: Vec<Attachment>,
    #[serde(default)]
    request_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PatchWeekly {
    #[serde(default)]
    period: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    attachments: Option<Vec<Attachment>>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RollupRequest {
    #[serde(default)]
    period: Option<String>,
    #[serde(default)]
    last_week: bool,
    #[serde(default)]
    post_chat: Option<bool>,
}

#[derive(Default, Clone, Debug)]
pub(crate) struct WeekSummary {
    pub(crate) merged: Vec<(String, String)>,
    pub(crate) daily_count: usize,
    pub(crate) daily_highlights: Vec<String>,
    pub(crate) manual_reports: Vec<(String, String)>,
    pub(crate) reviews: Vec<(String, Vec<String>)>,
    pub(crate) stale: Vec<(String, String, i64)>,
    pub(crate) news: Vec<String>,
}

struct RollupOutcome {
    created: bool,
    period: String,
    item: Option<WeeklyItem>,
    empty: bool,
}

/// 1970-01-01 起第几天（Howard Hinnant 算法逆变换）。
pub(crate) fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// 星期几：周一为 0，周日为 6（1970-01-01 为周四 = 3）。
fn weekday_mon0(days: i64) -> i64 {
    (days + 3).rem_euclid(7)
}

/// 给定天数（1970-01-01 起）对应的 ISO 周年与周序号（1..=53）。
fn iso_week_of_days(days: i64) -> (i64, i64) {
    let mon = days - weekday_mon0(days);
    let thu = mon + 3;
    let (iso_year, _, _) = civil_from_days(thu);
    let jan4 = days_from_civil(iso_year, 1, 4);
    let w1_mon = jan4 - weekday_mon0(jan4);
    let week = (mon - w1_mon) / 7 + 1;
    (iso_year, week)
}

fn format_iso_week(year: i64, week: i64) -> String {
    format!("{year:04}-W{week:02}")
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: i64) -> Option<i64> {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => Some(31),
        4 | 6 | 9 | 11 => Some(30),
        2 => Some(if is_leap_year(year) { 29 } else { 28 }),
        _ => None,
    }
}

/// 解析周期字符串（`YYYY-Www` 或 `YYYY-MM-DD`），返回 `(规范 ISO 周, 周一日期天数, 下周一日期天数)`。
fn parse_period_week(period: &str) -> Option<(String, i64, i64)> {
    if !PERIOD_RE.is_match(period) {
        return None;
    }
    let year: i64 = period[0..4].parse().ok()?;
    if year < 1970 {
        return None;
    }
    if let Some(week_str) = period.get(5..).and_then(|s| s.strip_prefix('W')) {
        let week: i64 = week_str.parse().ok()?;
        if !(1..=53).contains(&week) {
            return None;
        }
        let jan4 = days_from_civil(year, 1, 4);
        let w1_mon = jan4 - weekday_mon0(jan4);
        let mon = w1_mon + (week - 1) * 7;
        if iso_week_of_days(mon) != (year, week) {
            return None;
        }
        Some((format_iso_week(year, week), mon, mon + 7))
    } else {
        let month: i64 = period[5..7].parse().ok()?;
        let day: i64 = period[8..10].parse().ok()?;
        let max_day = days_in_month(year, month)?;
        if !(1..=max_day).contains(&day) {
            return None;
        }
        let days = days_from_civil(year, month, day);
        let mon = days - weekday_mon0(days);
        let (iso_year, iso_week) = iso_week_of_days(mon);
        Some((format_iso_week(iso_year, iso_week), mon, mon + 7))
    }
}

/// 校验周报周期（`YYYY-Www` 真实 ISO 周或 `YYYY-MM-DD` 真实日历日期，且年份 >= 1970）。
pub fn valid_weekly_period(period: &str) -> bool {
    parse_period_week(period).is_some()
}

fn period_to_iso_week(period: &str) -> Option<String> {
    parse_period_week(period).map(|(iso, _, _)| iso)
}

fn resolve_target_week(
    period: Option<&str>,
    last_week: bool,
    now: i64,
    offset: i64,
) -> Result<(String, i64, i64)> {
    let (iso, start_day, end_day) = match period {
        Some(raw) => parse_period_week(raw).ok_or(Error::Invalid)?,
        None => {
            let today = (now + offset).div_euclid(DAY);
            let anchor = if last_week { today - 7 } else { today };
            let mon = anchor - weekday_mon0(anchor);
            let (y, w) = iso_week_of_days(mon);
            (format_iso_week(y, w), mon, mon + 7)
        }
    };
    let week_start = start_day * DAY - offset;
    let week_end = end_day * DAY - offset;
    Ok((iso, week_start, week_end))
}

/// 后台定时汇总触发条件：本机时间为周一 09:00 后，且上周尚未完成。返回上周 ISO 周号。
fn weekly_due(now: i64, offset: i64, done: Option<&str>) -> Option<String> {
    let local = now + offset;
    let today = local.div_euclid(DAY);
    if weekday_mon0(today) != 0 || local.rem_euclid(DAY) < POST_AT {
        return None;
    }
    let last_mon = today - 7;
    let (y, w) = iso_week_of_days(last_mon);
    let period = format_iso_week(y, w);
    (done != Some(period.as_str())).then_some(period)
}

/// 敏感路径段拦截（内部标记由 `app.safe` / `acl.rs` 统一覆盖，不在此重复字面量）。
fn sensitive_component(name: &str) -> bool {
    let name = name.trim_end_matches(['.', ' ']).to_ascii_lowercase();
    matches!(
        name.as_str(),
        ".env"
            | ".ssh"
            | ".aws"
            | ".gemini"
            | ".gnupg"
            | ".kube"
            | ".azure"
            | ".gcloud"
            | ".codex"
            | ".claude"
            | ".git"
            | ".git-credentials"
            | ".netrc"
            | ".npmrc"
            | ".pypirc"
            | ".config"
            | ".docker"
            | ".password-store"
            | "keychains"
            | "credentials"
            | "credentials.json"
            | "oauth_creds.json"
            | "auth.json"
            | "cookie.json"
            | "cookies.json"
            | "cookie.txt"
            | "cookies.txt"
            | "secrets"
            | "private-repos"
    ) || name.starts_with(".env.")
        || name.starts_with("id_")
        || name.starts_with("credentials.")
        || name.starts_with("oauth_creds.")
        || name.starts_with("oauth_token.")
        || name.starts_with("secrets.")
        || [".pem", ".key", ".p12", ".pfx", ".kdbx"]
            .iter()
            .any(|ext| name.ends_with(ext))
}

/// 校验周报附件文件名（供 `vessel-intel` 与 `bridge-kernel` 单源复用）：
/// UTF-8 ≤ 120 字节、无前导点/控制字符/首尾空白/路径穿越、不在敏感文件名清单、
/// 末扩展名在 18 项白名单且内层扩展名不含可执行/脚本/私钥等危险扩展名。
pub fn allowed_weekly_filename(name: &str) -> bool {
    if name.is_empty()
        || name.len() > MAX_ATTACHMENT_NAME_BYTES
        || name.trim() != name
        || name.starts_with('.')
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
        || name.chars().any(char::is_control)
        || sensitive_component(name)
    {
        return false;
    }
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    if stem.trim().is_empty() || stem.starts_with('.') {
        return false;
    }
    let ext_lower = ext.to_ascii_lowercase();
    if !ALLOWED_WEEKLY_EXTS.contains(&ext_lower.as_str()) {
        return false;
    }
    let parts: Vec<&str> = name.split('.').collect();
    if parts.len() < 2 || parts.iter().any(|p| p.trim().is_empty()) {
        return false;
    }
    for inner in &parts[1..parts.len() - 1] {
        let low = inner.trim().to_ascii_lowercase();
        if FORBIDDEN_INNER_EXTS.contains(&low.as_str()) {
            return false;
        }
    }
    true
}

fn strip_upload_hex_prefix(segment: &str) -> &str {
    let bytes = segment.as_bytes();
    if bytes.len() >= 9
        && bytes[8] == b'_'
        && bytes[..8]
            .iter()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
    {
        &segment[9..]
    } else {
        segment
    }
}

fn attachment_path_filename(path: &str) -> Option<&str> {
    if !path.starts_with("weekly/")
        || path.len() > MAX_ATTACHMENT_PATH_BYTES
        || path.ends_with('/')
        || path.contains('\\')
        || path.contains("..")
        || path.chars().any(char::is_control)
    {
        return None;
    }
    let rest = &path["weekly/".len()..];
    if rest.is_empty() {
        return None;
    }
    let segs: Vec<&str> = rest.split('/').collect();
    let (last, dirs) = segs.split_last()?;
    if !dirs.iter().all(|seg| {
        !seg.is_empty()
            && *seg != "."
            && *seg != ".."
            && !seg.starts_with('.')
            && !sensitive_component(seg)
    }) {
        return None;
    }
    let tail = strip_upload_hex_prefix(last);
    allowed_weekly_filename(tail).then_some(tail)
}

fn validate_attachments(attachments: &[Attachment]) -> Result<()> {
    if attachments.len() > MAX_ATTACHMENTS {
        return Err(Error::Invalid);
    }
    for att in attachments {
        let Some(path_name) = attachment_path_filename(&att.path) else {
            return Err(Error::Invalid);
        };
        if att.name != path_name
            || !allowed_weekly_filename(&att.name)
            || att.size == 0
            || att.size > MAX_ATTACHMENT_SIZE
        {
            return Err(Error::Invalid);
        }
    }
    Ok(())
}

fn validate_title(raw: &str) -> Result<String> {
    if raw.chars().any(char::is_control) {
        return Err(Error::Invalid);
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_TITLE_CHARS {
        return Err(Error::Invalid);
    }
    Ok(trimmed.to_owned())
}

fn validate_body(raw: &str) -> Result<String> {
    if raw.trim().is_empty() || raw.len() > MAX_BODY_BYTES {
        return Err(Error::Invalid);
    }
    Ok(raw.to_owned())
}

fn legacy_source_key(project: &str) -> Option<&str> {
    let key = project.strip_prefix("8092-")?;
    (!key.is_empty() && key.len() <= 18 && key.bytes().all(|b| b.is_ascii_digit())).then_some(key)
}

fn view_exists(db: &Connection, name: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type IN ('table','view') AND name=?1)",
        params![name],
        |row| row.get::<_, bool>(0),
    )?)
}

fn sanitize_field_with(app: &App, foreign: &[String], value: String) -> String {
    if app.0.privacy.check(&value, foreign).is_ok() {
        value
    } else {
        REDACTED.to_owned()
    }
}

fn sanitize_attachments_with(app: &App, foreign: &[String], raw_json: &str) -> Vec<Attachment> {
    let parsed: Vec<Attachment> = serde_json::from_str(raw_json).unwrap_or_default();
    parsed
        .into_iter()
        .take(MAX_ATTACHMENTS)
        .filter(|att| {
            attachment_path_filename(&att.path) == Some(att.name.as_str())
                && allowed_weekly_filename(&att.name)
                && att.size >= 1
                && att.size <= MAX_ATTACHMENT_SIZE
                && app.0.privacy.check(&att.path, foreign).is_ok()
                && app.0.privacy.check(&att.name, foreign).is_ok()
        })
        .collect()
}

fn check_weekly_privacy(
    app: &App,
    project: &str,
    actor: &str,
    action: &str,
    target: &str,
    texts: &[&str],
) -> Result<()> {
    for text in texts {
        if let Err(err) = app.safe(Some(project), text) {
            if err == Error::Forbidden {
                guard::record_denied_probe(
                    app,
                    project,
                    actor,
                    None,
                    Surface::Pod,
                    action,
                    target,
                    &["sensitive_probe"],
                    "privacy_rejected",
                );
            }
            return Err(err);
        }
    }
    Ok(())
}

fn check_weekly_guard(
    app: &App,
    caller: &Identity,
    headers: &HeaderMap,
    project: &str,
    actor: &str,
    action: &str,
    target: &str,
) -> std::result::Result<(GuardDecision, bool), ApiError> {
    let confirmed = guard::confirmed_header(caller, headers);
    let decision = app.evaluate_guard(&ActionContext {
        ts: now_sql(),
        actor,
        project_id: project,
        work_id: None,
        surface: Surface::Pod,
        action,
        target,
        is_write_or_egress: true,
        is_read: false,
        is_authorized_project: true,
        confirmed,
    })?;
    if decision.verdict == Verdict::Block || (decision.verdict == Verdict::Confirm && !confirmed) {
        let _ = app.record_guard_decision(
            project,
            actor,
            None,
            Surface::Pod,
            action,
            target,
            &decision,
            None,
        );
        return Err(ApiError::Guard(decision));
    }
    Ok((decision, confirmed))
}

struct ByteCounter(usize);

impl std::io::Write for ByteCounter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 = self.0.saturating_add(buf.len());
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn upper_bound_field(value: &str) -> &str {
    let mut c = ByteCounter(0);
    let _ = serde_json::to_writer(&mut c, value);
    if c.0 >= REDACTED.len() + 2 {
        value
    } else {
        REDACTED
    }
}

fn upper_bound_attachments(raw_json: &str) -> Vec<Attachment> {
    let parsed: Vec<Attachment> = serde_json::from_str(raw_json).unwrap_or_default();
    parsed
        .into_iter()
        .take(MAX_ATTACHMENTS)
        .filter(|att| {
            attachment_path_filename(&att.path) == Some(att.name.as_str())
                && allowed_weekly_filename(&att.name)
                && att.size >= 1
                && att.size <= MAX_ATTACHMENT_SIZE
        })
        .collect()
}

#[derive(Serialize)]
struct NativeItemUpperBound<'a> {
    id: &'a str,
    source: &'a str,
    period: &'a str,
    title: &'a str,
    body: &'a str,
    author: &'a str,
    attachments: Vec<Attachment>,
    created_at: i64,
    updated_at: i64,
    updated_by: &'a str,
    editable: bool,
}

#[allow(clippy::too_many_arguments)]
fn upper_bound_native_item_json_bytes_parts(
    id: &str,
    kind: &str,
    period: &str,
    title: &str,
    body: &str,
    author: &str,
    attachments_json: &str,
    created_at: i64,
    updated_at: i64,
    updated_by: &str,
) -> Result<usize> {
    let item = NativeItemUpperBound {
        id,
        source: kind,
        period: upper_bound_field(period),
        title: upper_bound_field(title),
        body: upper_bound_field(body),
        author: upper_bound_field(author),
        attachments: upper_bound_attachments(attachments_json),
        created_at,
        updated_at,
        updated_by: upper_bound_field(updated_by),
        editable: false,
    };
    let mut counter = ByteCounter(0);
    serde_json::to_writer(&mut counter, &item).map_err(|_| Error::Storage)?;
    Ok(counter.0)
}

fn upper_bound_native_item_json_bytes(row: &NativeRow) -> Result<usize> {
    upper_bound_native_item_json_bytes_parts(
        &row.id,
        &row.kind,
        &row.period,
        &row.title,
        &row.body,
        &row.author,
        &row.attachments_json,
        row.created_at,
        row.updated_at,
        &row.updated_by,
    )
}

#[allow(clippy::too_many_arguments)]
fn narrow_rollup_body_to_budget(
    auto_id: &str,
    period: &str,
    title: &str,
    body: String,
    author: &str,
    attachments_json: &str,
    created_at: i64,
    actor: &str,
) -> Result<String> {
    let measure = |candidate: &str| {
        upper_bound_native_item_json_bytes_parts(
            auto_id,
            "auto",
            period,
            title,
            candidate,
            author,
            attachments_json,
            created_at,
            i64::MIN,
            actor,
        )
    };
    if measure(&body)? <= MAX_NATIVE_WEEKLY_ITEM_JSON_BYTES {
        return Ok(body);
    }
    let mut bounds: Vec<usize> = body.char_indices().map(|(i, _)| i).collect();
    bounds.push(body.len());
    if measure("")? > MAX_NATIVE_WEEKLY_ITEM_JSON_BYTES {
        return Err(Error::Invalid);
    }
    let mut lo = 0usize;
    let mut hi = bounds.len() - 1;
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        if measure(&body[..bounds[mid]])? <= MAX_NATIVE_WEEKLY_ITEM_JSON_BYTES {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    Ok(body[..bounds[lo]].to_owned())
}

fn weekly_item_budget_exceeded_response() -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": WEEKLY_ITEM_BUDGET_ERROR })),
    )
        .into_response()
}

#[allow(clippy::too_many_arguments)]
fn audit_weekly_allowed_in_tx(
    app: &App,
    conn: &Connection,
    project: &str,
    actor: &str,
    action: &str,
    target: &str,
    decision: &GuardDecision,
    confirmed: bool,
) -> Result<()> {
    let mut flags = decision.risk_flags.clone();
    if decision.verdict == Verdict::Confirm && confirmed {
        flags.push("confirmed_by_human".into());
    }
    app.record_audit_raw_in_tx(
        conn,
        project,
        actor,
        None,
        Surface::Pod,
        action,
        target,
        &flags,
        Verdict::Allow,
        "ok",
    )?;
    Ok(())
}

struct NativeRow {
    id: String,
    kind: String,
    period: String,
    title: String,
    body: String,
    author: String,
    attachments_json: String,
    created_at: i64,
    updated_at: i64,
    updated_by: String,
}

fn native_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<NativeRow> {
    Ok(NativeRow {
        id: row.get(0)?,
        kind: row.get(1)?,
        period: row.get(2)?,
        title: row.get(3)?,
        body: row.get(4)?,
        author: row.get(5)?,
        attachments_json: row.get(6)?,
        created_at: row.get(7)?,
        updated_at: row.get(8)?,
        updated_by: row.get(9)?,
    })
}

fn to_weekly_item_with(
    app: &App,
    foreign: &[String],
    row: NativeRow,
    can_write: bool,
    caller_member: Option<&str>,
) -> WeeklyItem {
    let editable =
        can_write && (row.kind == "auto" || caller_member == Some(row.author.as_str()));
    WeeklyItem {
        id: row.id,
        source: row.kind,
        period: sanitize_field_with(app, foreign, row.period),
        title: sanitize_field_with(app, foreign, row.title),
        body: sanitize_field_with(app, foreign, row.body),
        author: sanitize_field_with(app, foreign, row.author),
        attachments: sanitize_attachments_with(app, foreign, &row.attachments_json),
        created_at: row.created_at,
        updated_at: row.updated_at,
        updated_by: sanitize_field_with(app, foreign, row.updated_by),
        editable,
    }
}

fn to_weekly_item(
    app: &App,
    project: &str,
    row: NativeRow,
    can_write: bool,
    caller_member: Option<&str>,
) -> Result<WeeklyItem> {
    let foreign = app.other_project_labels(Some(project))?;
    Ok(to_weekly_item_with(app, &foreign, row, can_write, caller_member))
}

/// 纯函数：把一周的 5 类进展拼装为周报正文。全部为空返回 `None`。
pub(crate) fn compose_weekly(week: &WeekSummary, period: &str, offset: i64) -> Option<String> {
    if week.merged.is_empty()
        && week.daily_count == 0
        && week.manual_reports.is_empty()
        && week.reviews.is_empty()
        && week.stale.is_empty()
        && week.news.is_empty()
    {
        return None;
    }
    let mut lines = vec![format!("周报自动汇总 · {period}")];
    if !week.merged.is_empty() {
        let more = week.merged.len().saturating_sub(MAX_WEEKLY_MERGED);
        lines.push(format!("\n### 已合并卡片（{} 张）", week.merged.len()));
        lines.extend(
            week.merged
                .iter()
                .take(MAX_WEEKLY_MERGED)
                .map(|(title, worker)| format!("- {title}（{worker}）")),
        );
        if more > 0 {
            lines.push(format!("- 还有 {more} 张"));
        }
    }
    if week.daily_count > 0 {
        lines.push(format!("\n### 本周每日一帖（共 {} 条）", week.daily_count));
        lines.extend(
            week.daily_highlights
                .iter()
                .take(MAX_WEEKLY_DAILY)
                .map(|item| format!("- {item}")),
        );
        let more = week.daily_count.saturating_sub(MAX_WEEKLY_DAILY);
        if more > 0 {
            lines.push(format!("- 还有 {more} 条"));
        }
    }
    if !week.manual_reports.is_empty() {
        let more = week.manual_reports.len().saturating_sub(MAX_WEEKLY_MANUAL);
        lines.push(format!("\n### 本周手写周报（{} 篇）", week.manual_reports.len()));
        lines.extend(
            week.manual_reports
                .iter()
                .take(MAX_WEEKLY_MANUAL)
                .map(|(title, author)| format!("- {title}（{author}）")),
        );
        if more > 0 {
            lines.push(format!("- 还有 {more} 篇"));
        }
    }
    if !week.reviews.is_empty() || !week.stale.is_empty() {
        lines.push("\n### 当前待处理事项".to_owned());
        if !week.reviews.is_empty() {
            let more = week.reviews.len().saturating_sub(MAX_WEEKLY_CARDS);
            lines.push(format!("待审查（{} 张）：", week.reviews.len()));
            lines.extend(
                week.reviews
                    .iter()
                    .take(MAX_WEEKLY_CARDS)
                    .map(|(title, reviewers)| format!("- {title}（等 {}）", reviewers.join("、"))),
            );
            if more > 0 {
                lines.push(format!("- 还有 {more} 张"));
            }
        }
        if !week.stale.is_empty() {
            let more = week.stale.len().saturating_sub(MAX_WEEKLY_CARDS);
            lines.push(format!("超过一天未动（{} 张）：", week.stale.len()));
            lines.extend(
                week.stale
                    .iter()
                    .take(MAX_WEEKLY_CARDS)
                    .map(|(title, worker, at)| {
                        format!("- {title}（{worker} 在做，最后动静 {}）", when(*at, offset))
                    }),
            );
            if more > 0 {
                lines.push(format!("- 还有 {more} 张"));
            }
        }
    }
    if !week.news.is_empty() {
        lines.push("\n### 本周风向".to_owned());
        lines.extend(
            week.news
                .iter()
                .take(MAX_WEEKLY_NEWS)
                .map(|title| format!("- {title}")),
        );
    }
    Some(lines.join("\n"))
}

fn summarize_daily_post(text: &str) -> String {
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let head = lines.next().unwrap_or("每日一帖");
    let date_label = head
        .strip_prefix("每日一帖 · ")
        .map(|s| s.trim_end_matches("（昨天）"))
        .unwrap_or(head);
    let sections: Vec<&str> = lines
        .filter(|line| !line.starts_with("- ") && !line.starts_with("还有 "))
        .map(|line| line.trim_end_matches(['：', ':']))
        .filter(|line| !line.is_empty())
        .take(4)
        .collect();
    if sections.is_empty() {
        title_of(text)
    } else {
        title_of(&format!("{date_label}：{}", sections.join("；")))
    }
}

fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let suffix = "\n…（完整内容见周报页）";
    let budget = max_bytes.saturating_sub(suffix.len());
    let mut end = budget;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let slice = text[..end].trim_end();
    format!("{slice}{suffix}")
}

fn gather_week(
    app: &App,
    project: &str,
    period: &str,
    week_start: i64,
    week_end: i64,
    now: i64,
) -> Result<WeekSummary> {
    let cards_on = app.component_enabled(ComponentId::Cards);
    let radar_on = app.component_enabled(ComponentId::Radar);
    let daily_on = app.component_enabled(ComponentId::Daily) && app.component_enabled(ComponentId::Chat);

    let tasks = cards_on.then(|| app.0.tasks.clone()).flatten();
    let waiting = tasks
        .as_ref()
        .map(|tasks| tasks.waiting_reviews(project))
        .unwrap_or_default();
    let news: Vec<String> = if radar_on {
        let titles: Vec<String> = app
            .radar_titles(&utc(week_start), &utc(week_end), MAX_WEEKLY_NEWS)?
            .into_iter()
            .map(|title| title_of(&title))
            .collect();
        safe_news(app, project, &titles)
    } else {
        Vec::new()
    };

    let (week_start_date, week_end_date) = match parse_period_week(period) {
        Some((_, start_day, end_day)) => {
            let (sy, sm, sd) = civil_from_days(start_day);
            let (ey, em, ed) = civil_from_days(end_day);
            (format!("{sy:04}-{sm:02}-{sd:02}"), format!("{ey:04}-{em:02}-{ed:02}"))
        }
        None => (String::new(), String::new()),
    };

    let (merges, reviews, idle, daily_texts, manual_rows) = {
        let db = app.0.database.lock()?;
        let (merges, reviews, idle) = if cards_on {
            let card = |work: &str| lookup(app, &db, project, work).ok().flatten();

            let mut stmt = db.prepare(
                "SELECT work_id FROM call_audit
                 WHERE project_id=?1 AND surface='pod' AND action='merge' AND verdict='allow'
                   AND work_id IS NOT NULL AND ts>=?2 AND ts<?3
                 GROUP BY work_id ORDER BY min(ts), work_id",
            )?;
            let worked = stmt
                .query_map(params![project, week_start, week_end], |row| {
                    row.get::<_, String>(0)
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let merges: Vec<_> = worked
                .into_iter()
                .filter_map(|work| Some((card(&work)?, work)))
                .collect();

            let reviews: Vec<_> = waiting
                .into_iter()
                .filter_map(|(work, reviewers)| Some((card(&work)?, work, reviewers)))
                .collect();

            let mut stmt = db.prepare(
                "SELECT c.thread_id,c.from_member,c.details,c.status,c.proof,
                        max(c.created_at,coalesce((SELECT max(m.created_at)
                        FROM chat_messages m WHERE m.project_id=c.project_id AND m.thread_id=c.thread_id),0)) AS last
                 FROM help_cards c WHERE c.project_id=?1 AND c.status='accepted' ORDER BY last, c.work_id",
            )?;
            let idle = stmt
                .query_map(params![project], |row| Ok((card_row(row)?, row.get::<_, i64>(5)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            (merges, reviews, idle)
        } else {
            (Vec::new(), Vec::new(), Vec::new())
        };

        let daily_texts = if daily_on {
            let mut stmt = db.prepare(
                "SELECT m.text FROM chat_messages m
                 JOIN chat_threads t ON t.project_id=m.project_id AND t.id=m.thread_id
                 WHERE t.project_id=?1 AND t.created_by=?2 AND t.request_id=?3
                   AND m.author=?2 AND m.kind='bot' AND m.created_at>=?4 AND m.created_at<?5
                 ORDER BY m.id ASC LIMIT 31",
            )?;
            stmt.query_map(
                params![project, BOT, daily::THREAD, week_start, week_end],
                |row| row.get::<_, String>(0),
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?
        } else {
            Vec::new()
        };

        let mut stmt = db.prepare(
            "SELECT period, title, author FROM vessel_weekly_reports
             WHERE project_id=?1 AND kind='manual'
               AND (period=?2 OR (length(period)=10 AND period>=?3 AND period<?4))
             ORDER BY period DESC, updated_at DESC, id DESC LIMIT 200",
        )?;
        let manual_rows = stmt
            .query_map(params![project, period, week_start_date, week_end_date], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        (merges, reviews, idle, daily_texts, manual_rows)
    };

    let mut summary = WeekSummary {
        news,
        ..WeekSummary::default()
    };
    let mut busy: BTreeSet<String> = reviews.iter().map(|(_, work, _)| work.clone()).collect();
    for (card, work) in merges {
        let Some(title) = shown(app, project, &card, &[card.details.to_member.as_str()]) else {
            continue;
        };
        if tasks.as_ref().is_some_and(|tasks| tasks.merged(project, &work)) {
            summary.merged.push((title, card.details.to_member));
            busy.insert(work);
        }
    }
    for (card, _, reviewers) in reviews {
        let names: Vec<&str> = reviewers.iter().map(String::as_str).collect();
        let Some(title) = shown(app, project, &card, &names) else {
            continue;
        };
        summary.reviews.push((title, reviewers));
    }
    for (card, last) in idle {
        if last >= now - DAY || busy.contains(&card.details.work_id) {
            continue;
        }
        let Some(title) = shown(app, project, &card, &[card.details.to_member.as_str()]) else {
            continue;
        };
        summary.stale.push((title, card.details.to_member, last));
    }
    for text in daily_texts {
        if app.safe(Some(project), &text).is_ok() {
            summary.daily_count += 1;
            if summary.daily_highlights.len() < MAX_WEEKLY_DAILY {
                summary.daily_highlights.push(summarize_daily_post(&text));
            }
        }
    }
    for (row_period, title, author) in manual_rows {
        if period_to_iso_week(&row_period).as_deref() == Some(period)
            && app.safe(Some(project), &title).is_ok()
            && app.safe(Some(project), &author).is_ok()
        {
            summary.manual_reports.push((title_of(&title), author));
        }
    }
    Ok(summary)
}

enum RollupStep {
    Done(RollupOutcome, Vec<u8>),
    NeedsQuota(usize),
}

#[cfg(test)]
static TEST_TX_ENTER_HOOKS: LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, Box<dyn FnOnce() + Send>>>,
> = LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

#[cfg(test)]
fn fire_test_tx_enter_hook(headers: &HeaderMap) {
    if let Some(key) = headers.get("x-test-tx-hook").and_then(|v| v.to_str().ok())
        && let Some(hook) = TEST_TX_ENTER_HOOKS
            .lock()
            .ok()
            .and_then(|mut map| map.remove(key))
    {
        hook();
    }
}

struct WeeklyCommitAuth<'a> {
    headers: &'a HeaderMap,
    expected_member: &'a str,
    action: &'a str,
    target: &'a str,
    privacy_inputs: &'a [&'a str],
}

enum CommitAuthTxError {
    Api(ApiError),
    GuardBlocked(GuardDecision),
    PrivacyBlocked,
}

fn verify_weekly_commit_auth_in_tx(
    app: &App,
    tx: &rusqlite::Transaction<'_>,
    foreign: &[String],
    project: &str,
    auth: &WeeklyCommitAuth<'_>,
) -> std::result::Result<(GuardDecision, bool), CommitAuthTxError> {
    if !app.component_enabled(ComponentId::Weekly) {
        return Err(CommitAuthTxError::Api(Error::NotFound.into()));
    }
    let caller = app
        .project(auth.headers, project, Permission::Write)
        .map_err(|e| CommitAuthTxError::Api(e.into()))?;
    if !matches!(&caller, Identity::Member(m) if m == auth.expected_member) {
        return Err(CommitAuthTxError::Api(Error::Forbidden.into()));
    }
    if auth
        .privacy_inputs
        .iter()
        .any(|text| app.0.privacy.check(text, foreign).is_err())
    {
        return Err(CommitAuthTxError::PrivacyBlocked);
    }
    let confirmed = guard::confirmed_header(&caller, auth.headers);
    let decision = guard::evaluate_guard_in_tx(
        tx,
        &ActionContext {
            ts: now_sql(),
            actor: auth.expected_member,
            project_id: project,
            work_id: None,
            surface: Surface::Pod,
            action: auth.action,
            target: auth.target,
            is_write_or_egress: true,
            is_read: false,
            is_authorized_project: true,
            confirmed,
        },
    )
    .map_err(|e| CommitAuthTxError::Api(e.into()))?;
    if decision.verdict == Verdict::Block || (decision.verdict == Verdict::Confirm && !confirmed) {
        return Err(CommitAuthTxError::GuardBlocked(decision));
    }
    Ok((decision, confirmed))
}

fn handle_commit_auth_tx_error(
    app: &App,
    project: &str,
    auth: &WeeklyCommitAuth<'_>,
    err: CommitAuthTxError,
) -> ApiError {
    match err {
        CommitAuthTxError::Api(api_err) => api_err,
        CommitAuthTxError::GuardBlocked(decision) => {
            let _ = app.record_guard_decision(
                project,
                auth.expected_member,
                None,
                Surface::Pod,
                auth.action,
                auth.target,
                &decision,
                None,
            );
            ApiError::Guard(decision)
        }
        CommitAuthTxError::PrivacyBlocked => {
            guard::record_denied_probe(
                app,
                project,
                auth.expected_member,
                None,
                Surface::Pod,
                auth.action,
                auth.target,
                &["sensitive_probe"],
                "privacy_rejected",
            );
            Error::Forbidden.into()
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn rollup_project(
    app: &App,
    project: &str,
    actor: &str,
    period: &str,
    week_start: i64,
    week_end: i64,
    now: i64,
    offset: i64,
    post_chat: bool,
    overwrite_existing: bool,
    can_write: bool,
) -> Result<RollupOutcome> {
    match rollup_project_step(
        app,
        project,
        actor,
        period,
        week_start,
        week_end,
        now,
        offset,
        post_chat,
        overwrite_existing,
        can_write,
        usize::MAX,
        None,
        None,
    )
    .map_err(|err| match err {
        ApiError::Core(e) => e,
        ApiError::Guard(_) => Error::Forbidden,
        ApiError::Egress(_) => Error::Unavailable,
    })? {
        RollupStep::Done(outcome, _) => Ok(outcome),
        RollupStep::NeedsQuota(_) => Err(Error::Unavailable),
    }
}

fn egress_payload_safe(
    checker: Option<&crate::EgressSafetyChecker>,
    bytes: &[u8],
) -> Result<()> {
    crate::egress_json_response_safe(checker, bytes)
}

fn recheck_weekly_write(
    app: &App,
    headers: &HeaderMap,
    project: &str,
    expected_member: &str,
    action: &str,
    target: &str,
) -> std::result::Result<(guard::GuardDecision, bool), ApiError> {
    if !app.component_enabled(ComponentId::Weekly) {
        return Err(Error::NotFound.into());
    }
    let caller = app.project(headers, project, Permission::Write)?;
    if !matches!(&caller, Identity::Member(m) if m == expected_member) {
        return Err(Error::Forbidden.into());
    }
    check_weekly_guard(app, &caller, headers, project, expected_member, action, target)
}

fn rollup_response_bytes(outcome: &RollupOutcome) -> Result<Vec<u8>> {
    serde_json::to_vec(&json!({
        "ok": true,
        "created": outcome.created,
        "period": outcome.period,
        "item": outcome.item,
        "empty": outcome.empty,
    }))
    .map_err(|_| Error::Storage)
}

#[allow(clippy::too_many_arguments)]
fn rollup_project_step(
    app: &App,
    project: &str,
    actor: &str,
    period: &str,
    week_start: i64,
    week_end: i64,
    now: i64,
    offset: i64,
    post_chat: bool,
    overwrite_existing: bool,
    can_write: bool,
    max_large_bytes_allowed: usize,
    egress_checker: Option<&crate::EgressSafetyChecker>,
    commit_auth: Option<&WeeklyCommitAuth<'_>>,
) -> std::result::Result<RollupStep, ApiError> {
    let auto_id = format!("auto-{period}");
    if !overwrite_existing {
        let db = app.0.database.lock()?;
        let existing = db
            .query_row(
                "SELECT id,kind,period,title,body,author,attachments,created_at,updated_at,updated_by
                 FROM vessel_weekly_reports WHERE project_id=?1 AND id=?2",
                params![project, auto_id],
                native_row,
            )
            .optional()
            .map_err(Error::from)?;
        if let Some(row) = existing {
            drop(db);
            let outcome = RollupOutcome {
                created: false,
                period: period.to_owned(),
                item: Some(to_weekly_item(app, project, row, can_write, None)?),
                empty: false,
            };
            let payload = rollup_response_bytes(&outcome)?;
            if payload.len() >= LARGE_WRITE_RESPONSE_THRESHOLD
                && payload.len() > max_large_bytes_allowed
            {
                return Ok(RollupStep::NeedsQuota(payload.len()));
            }
            egress_payload_safe(egress_checker, &payload)?;
            return Ok(RollupStep::Done(outcome, payload));
        }
    }

    let summary = gather_week(app, project, period, week_start, week_end, now)?;
    #[cfg(test)]
    {
        let hook = app
            .0
            .rollup_after_gather_hook
            .lock()
            .ok()
            .and_then(|mut g| g.take());
        if let Some(cb) = hook {
            cb();
        }
    }
    let Some(body) = compose_weekly(&summary, period, offset) else {
        let outcome = RollupOutcome {
            created: false,
            period: period.to_owned(),
            item: None,
            empty: true,
        };
        let payload = rollup_response_bytes(&outcome)?;
        if let Some(auth) = commit_auth {
            #[cfg(test)]
            fire_test_tx_enter_hook(auth.headers);
            let auth_res: std::result::Result<(), CommitAuthTxError> = {
                let mut db = app.0.database.lock()?;
                let tx = db
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(Error::from)?;
                let foreign = app.other_project_labels(Some(project))?;
                match verify_weekly_commit_auth_in_tx(app, &tx, &foreign, project, auth) {
                    Err(err) => Err(err),
                    Ok((dec, conf)) => {
                        egress_payload_safe(egress_checker, &payload)?;
                        audit_weekly_allowed_in_tx(
                            app,
                            &tx,
                            project,
                            auth.expected_member,
                            auth.action,
                            period,
                            &dec,
                            conf,
                        )?;
                        tx.commit().map_err(Error::from)?;
                        Ok(())
                    }
                }
            };
            if let Err(err) = auth_res {
                return Err(handle_commit_auth_tx_error(app, project, auth, err));
            }
        } else {
            egress_payload_safe(egress_checker, &payload)?;
        }
        return Ok(RollupStep::Done(outcome, payload));
    };
    let body = truncate_utf8(&body, MAX_BODY_BYTES);
    let title = format!("自动周报汇总 · {period}");
    let body =
        narrow_rollup_body_to_budget(&auto_id, period, &title, body, BOT, "[]", i64::MIN, actor)?;
    checked_text(app, project, &body, MAX_BODY_BYTES)?;
    checked_text(app, project, &title, MAX_TITLE_CHARS * 4)?;

    let chat_text = truncate_utf8(&body, MAX_CHAT_POST);
    if post_chat && app.component_enabled(ComponentId::Chat) {
        checked_text(app, project, &chat_text, MAX_CHAT_POST)?;
    }

    let foreign = app.other_project_labels(Some(project))?;
    let mut sent_chat = false;
    enum TxOutcome {
        Done(RollupOutcome, Vec<u8>),
        NeedsQuota(usize),
        AuthErr(CommitAuthTxError),
    }
    let tx_outcome = {
        let mut db = app.0.database.lock()?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(Error::from)?;
        let prior_meta: Option<(String, String, i64)> = tx
            .query_row(
                "SELECT author, attachments, created_at
                 FROM vessel_weekly_reports WHERE project_id=?1 AND id=?2",
                params![project, auto_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(Error::from)?;
        let prior_exists = prior_meta.is_some();
        if prior_exists && !overwrite_existing {
            let row = tx
                .query_row(
                    "SELECT id,kind,period,title,body,author,attachments,created_at,updated_at,updated_by
                     FROM vessel_weekly_reports WHERE project_id=?1 AND id=?2",
                    params![project, auto_id],
                    native_row,
                )
                .map_err(Error::from)?;
            let outcome = RollupOutcome {
                created: false,
                period: period.to_owned(),
                item: Some(to_weekly_item_with(app, &foreign, row, can_write, None)),
                empty: false,
            };
            let payload = rollup_response_bytes(&outcome)?;
            if payload.len() >= LARGE_WRITE_RESPONSE_THRESHOLD
                && payload.len() > max_large_bytes_allowed
            {
                TxOutcome::NeedsQuota(payload.len())
            } else {
                egress_payload_safe(egress_checker, &payload)?;
                tx.commit().map_err(Error::from)?;
                TxOutcome::Done(outcome, payload)
            }
        } else {
            // Re-verify write permission, Weekly component state, privacy, and risk guard INSIDE
            // the IMMEDIATE write transaction right at the commit boundary (for BOTH pass 0 after
            // blocking-pool queueing/gather_week AND quota-retry passes) so revocations or new
            // guard blocks during gather_week NEVER commit weekly reports or chat messages.
            let auth_check: std::result::Result<Option<(GuardDecision, bool)>, CommitAuthTxError> =
                if let Some(auth) = commit_auth {
                    verify_weekly_commit_auth_in_tx(app, &tx, &foreign, project, auth).map(Some)
                } else {
                    Ok(None)
                };
            match auth_check {
                Err(err) => TxOutcome::AuthErr(err),
                Ok(verified_dec) => {
                    let ts = now_sql();
                    // Overwriting an existing auto report preserves its attachments/author/created_at,
                    // so re-narrow `body` against the actual preserved metadata if needed.
                    let tx_body = if let Some((ref eff_author, ref eff_atts, eff_created)) =
                        prior_meta
                    {
                        let narrowed = narrow_rollup_body_to_budget(
                            &auto_id,
                            period,
                            &title,
                            body.clone(),
                            eff_author,
                            eff_atts,
                            eff_created,
                            actor,
                        )?;
                        if narrowed != body {
                            if narrowed.trim().is_empty() || narrowed.len() > MAX_BODY_BYTES {
                                return Err(Error::Invalid.into());
                            }
                            if app.0.privacy.check(&narrowed, &foreign).is_err() {
                                return Err(Error::Forbidden.into());
                            }
                        }
                        narrowed
                    } else {
                        body.clone()
                    };
                    let tx_chat_text = if tx_body == body {
                        chat_text.clone()
                    } else {
                        truncate_utf8(&tx_body, MAX_CHAT_POST)
                    };
                    tx.execute(
                        "INSERT INTO vessel_weekly_reports(
                             project_id, id, kind, period, title, body, author, attachments, request_id, created_at, updated_at, updated_by
                         ) VALUES (?1, ?2, 'auto', ?3, ?4, ?5, ?6, '[]', NULL, ?7, ?7, ?8)
                         ON CONFLICT(project_id, id) DO UPDATE SET
                             title=excluded.title,
                             body=excluded.body,
                             updated_at=excluded.updated_at,
                             updated_by=excluded.updated_by",
                        params![project, auto_id, period, title, tx_body, BOT, ts, actor],
                    )
                    .map_err(Error::from)?;
                    let row = tx
                        .query_row(
                            "SELECT id,kind,period,title,body,author,attachments,created_at,updated_at,updated_by
                             FROM vessel_weekly_reports WHERE project_id=?1 AND id=?2",
                            params![project, auto_id],
                            native_row,
                        )
                        .map_err(Error::from)?;
                    if upper_bound_native_item_json_bytes(&row)? > MAX_NATIVE_WEEKLY_ITEM_JSON_BYTES
                    {
                        return Err(Error::Invalid.into());
                    }
                    let chat_enabled = post_chat && app.component_enabled(ComponentId::Chat);
                    if chat_enabled {
                        if tx_body != body {
                            if tx_chat_text.trim().is_empty() || tx_chat_text.len() > MAX_CHAT_POST
                            {
                                return Err(Error::Invalid.into());
                            }
                            if app.0.privacy.check(&tx_chat_text, &foreign).is_err() {
                                return Err(Error::Forbidden.into());
                            }
                        }
                        let thread: i64 = match tx
                            .query_row(
                                "SELECT id FROM chat_threads WHERE project_id=?1 AND created_by=?2 AND request_id=?3",
                                params![project, BOT, WEEKLY_THREAD_REQ],
                                |r| r.get(0),
                            )
                            .optional()
                            .map_err(Error::from)?
                        {
                            Some(id) => id,
                            None => tx
                                .query_row(
                                    "INSERT INTO chat_threads(project_id,id,title,created_by,request_id,created_at)
                                     SELECT ?1,coalesce(max(id),0)+1,?2,?3,?4,?5 FROM chat_threads WHERE project_id=?1 RETURNING id",
                                    params![project, WEEKLY_THREAD_TITLE, BOT, WEEKLY_THREAD_REQ, ts],
                                    |r| r.get(0),
                                )
                                .map_err(Error::from)?,
                        };
                        let msg_req = format!("weekly-{period}");
                        let already_posted = tx
                            .query_row(
                                "SELECT 1 FROM chat_messages WHERE project_id=?1 AND thread_id=?2 AND author=?3 AND request_id=?4",
                                params![project, thread, BOT, msg_req],
                                |_| Ok(()),
                            )
                            .optional()
                            .map_err(Error::from)?
                            .is_some();
                        if !already_posted {
                            append(&tx, project, thread, "bot", BOT, &tx_chat_text, Some(&msg_req))?;
                            tell_project(app, &tx, project, LinkKind::ChatUpdated, &thread.to_string())?;
                            sent_chat = true;
                        }
                    }
                    let outcome = RollupOutcome {
                        created: !prior_exists,
                        period: period.to_owned(),
                        item: Some(to_weekly_item_with(app, &foreign, row, can_write, None)),
                        empty: false,
                    };
                    let payload = rollup_response_bytes(&outcome)?;
                    if payload.len() >= LARGE_WRITE_RESPONSE_THRESHOLD
                        && payload.len() > max_large_bytes_allowed
                    {
                        // Drop uncommitted tx (zero DB write, zero chat post, zero audit) before reserving quota!
                        TxOutcome::NeedsQuota(payload.len())
                    } else {
                        egress_payload_safe(egress_checker, &payload)?;
                        if let Some(auth) = commit_auth
                            && let Some((ref dec, conf)) = verified_dec
                        {
                            audit_weekly_allowed_in_tx(
                                app,
                                &tx,
                                project,
                                auth.expected_member,
                                auth.action,
                                period,
                                dec,
                                conf,
                            )?;
                        }
                        tx.commit().map_err(Error::from)?;
                        TxOutcome::Done(outcome, payload)
                    }
                }
            }
        }
    };
    match tx_outcome {
        TxOutcome::Done(outcome, payload) => {
            if sent_chat {
                app.0.link_changed.send_replace(());
            }
            Ok(RollupStep::Done(outcome, payload))
        }
        TxOutcome::NeedsQuota(needed) => Ok(RollupStep::NeedsQuota(needed)),
        TxOutcome::AuthErr(err) => match commit_auth {
            Some(auth) => Err(handle_commit_auth_tx_error(app, project, auth, err)),
            None => Err(match err {
                CommitAuthTxError::Api(api_err) => api_err,
                CommitAuthTxError::GuardBlocked(decision) => ApiError::Guard(decision),
                CommitAuthTxError::PrivacyBlocked => Error::Forbidden.into(),
            }),
        },
    }
}

/// 后台定时轮：为每个公开项目汇总上周周报（跳过已生成的周与空周）。
pub(crate) fn run_weekly_rollups(app: &App, now: i64, offset: i64) -> Result<usize> {
    if !app.component_enabled(ComponentId::Weekly) {
        return Ok(0);
    }
    let (period, week_start, week_end) = resolve_target_week(None, true, now, offset)?;
    let mut created_count = 0;
    let mut failed = None;
    for project in app.0.access.projects() {
        match rollup_project(
            app,
            &project,
            BOT,
            &period,
            week_start,
            week_end,
            now,
            offset,
            true,
            false,
            false,
        ) {
            Ok(outcome) => {
                if outcome.created {
                    created_count += 1;
                }
            }
            Err(err) => {
                failed.get_or_insert(err);
            }
        }
    }
    failed.map_or(Ok(created_count), Err)
}

impl App {
    /// 启动每周一 09:00 自动周报汇总任务：每 10 分钟检查一次，组件关闭时直接跳过。
    pub fn start_weekly_rollups(&self) -> bool {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return false;
        };
        let app = self.clone();
        runtime.spawn(async move {
            let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + EVERY, EVERY);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut done: Option<String> = None;
            let mut failing: Option<String> = None;
            loop {
                ticker.tick().await;
                if !app.component_enabled(ComponentId::Weekly) {
                    continue;
                }
                let now = now_sql();
                let offset = local_offset(now);
                let Some(period) = weekly_due(now, offset, done.as_deref()) else {
                    continue;
                };
                let worker = app.clone();
                let outcome = match tokio::task::spawn_blocking(move || {
                    run_weekly_rollups(&worker, now, offset)
                })
                .await
                {
                    Ok(Ok(_)) => None,
                    Ok(Err(err)) => Some(format!("{err:?}")),
                    Err(_) => Some("中途出错".to_owned()),
                };
                if outcome.is_none() {
                    done = Some(period);
                }
                if outcome != failing {
                    match &outcome {
                        Some(why) => eprintln!("每周一报没发完（{why}），10 分钟后再试"),
                        None => eprintln!("每周一报已自动汇总完成"),
                    }
                    failing = outcome;
                }
            }
        });
        true
    }
}

async fn list_weekly(
    State(app): State<App>,
    Path(project): Path<String>,
    headers: HeaderMap,
    hold: Option<axum::Extension<crate::LargeResponseHold>>,
) -> Result<Json<WeeklyResponse>> {
    let caller = app.project(&headers, &project, Permission::Read)?;
    let can_write = matches!(
        &caller,
        Identity::Member(member) if app.0.access.permits(member, &project, Permission::Write)
    );
    let caller_member = caller.member().map(str::to_owned);
    let response = tokio::task::spawn_blocking(move || -> Result<WeeklyResponse> {
        let _hold = hold;
        let foreign = app.other_project_labels(Some(&project))?;
        let (native_rows, legacy_rows, workflow_rows) = {
            let db = app.0.database.lock()?;
            let mut stmt = db.prepare(
                "SELECT id,kind,period,title,body,author,attachments,created_at,updated_at,updated_by
                 FROM vessel_weekly_reports
                 WHERE project_id=?1
                 ORDER BY period DESC, updated_at DESC, id DESC
                 LIMIT ?2",
            )?;
            let native = stmt
                .query_map(params![project, MAX_LIST], native_row)?
                .collect::<rusqlite::Result<Vec<_>>>()?;

            let legacy = if let Some(source_project) = legacy_source_key(&project)
                && view_exists(&db, "vessel_weekly")?
            {
                let mut stmt = db.prepare(
                    "SELECT COALESCE(source,''), COALESCE(CAST(source_id AS TEXT),''),
                            COALESCE(title,''), COALESCE(period,''), COALESCE(author,''), COALESCE(body,'')
                     FROM vessel_weekly
                     WHERE project_id IN (?1, ?2)
                     ORDER BY period DESC, source_id DESC
                     LIMIT ?3",
                )?;
                stmt.query_map(params![source_project, project, MAX_LIST], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?
            } else {
                Vec::new()
            };

            let workflows = if view_exists(&db, "vessel_workflow_registry")? {
                let mut stmt = db.prepare(
                    "SELECT COALESCE(CAST(id AS TEXT),''), COALESCE(title,''), COALESCE(category,''),
                            COALESCE(tags,''), COALESCE(body,'')
                     FROM vessel_workflow_registry
                     ORDER BY id
                     LIMIT ?1",
                )?;
                stmt.query_map(params![MAX_LIST], |row| {
                    Ok(WorkflowItem {
                        id: row.get(0)?,
                        title: row.get(1)?,
                        category: row.get(2)?,
                        tags: row.get(3)?,
                        body: row.get(4)?,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?
            } else {
                Vec::new()
            };

            (native, legacy, workflows)
        };

        let mut items = Vec::with_capacity(native_rows.len() + legacy_rows.len());
        for row in native_rows {
            items.push(to_weekly_item_with(
                &app,
                &foreign,
                row,
                can_write,
                caller_member.as_deref(),
            ));
        }
        for (raw_source, raw_source_id, title, period, author, body) in legacy_rows {
            let mapped_source = match raw_source.as_str() {
                "entry" => "legacy_entry",
                "report" => "legacy_report",
                _ => continue,
            };
            let id = format!("legacy-{raw_source}-{raw_source_id}");
            if app.0.privacy.check(&id, &foreign).is_err() {
                continue;
            }
            let author = sanitize_field_with(&app, &foreign, author);
            items.push(WeeklyItem {
                id,
                source: mapped_source.to_owned(),
                period: sanitize_field_with(&app, &foreign, period),
                title: sanitize_field_with(&app, &foreign, title),
                body: sanitize_field_with(&app, &foreign, body),
                updated_by: author.clone(),
                author,
                attachments: Vec::new(),
                created_at: 0,
                updated_at: 0,
                editable: false,
            });
        }

        let workflows = workflow_rows
            .into_iter()
            .filter(|wf| {
                app.0
                    .privacy
                    .check(
                        &format!("{}\n{}\n{}\n{}\n{}", wf.id, wf.title, wf.category, wf.tags, wf.body),
                        &foreign,
                    )
                    .is_ok()
            })
            .collect();

        Ok(WeeklyResponse {
            project_id: project,
            can_write,
            items,
            workflows,
        })
    })
    .await
    .map_err(|_| Error::Unavailable)??;
    Ok(Json(response))
}

const LARGE_WRITE_RESPONSE_THRESHOLD: usize = 64 * 1024;

fn json_bytes_response(
    status: StatusCode,
    bytes: Vec<u8>,
    hold: Option<crate::LargeResponseHold>,
) -> Response {
    crate::json_bytes_response(status, bytes, hold)
}

async fn create_weekly(
    State(app): State<App>,
    Path(project): Path<String>,
    headers: HeaderMap,
    reserver: Option<axum::Extension<crate::LargeResponseReserver>>,
    checker: Option<axum::Extension<crate::EgressSafetyChecker>>,
    Json(payload): Json<Value>,
) -> std::result::Result<Response, ApiError> {
    write_intent(&headers)?;
    if !app.component_enabled(ComponentId::Weekly) {
        return Err(Error::NotFound.into());
    }
    let caller = app.project(&headers, &project, Permission::Write)?;
    let Identity::Member(author) = &caller else {
        return Err(Error::Forbidden.into());
    };
    let author = author.clone();
    let input: CreateWeekly = decode(payload)?;
    if input.attachments.len() > MAX_ATTACHMENTS {
        return Err(Error::Invalid.into());
    }
    let mut privacy_inputs: Vec<&str> = Vec::with_capacity(4 + input.attachments.len() * 2);
    privacy_inputs.push(&input.period);
    privacy_inputs.push(&input.title);
    privacy_inputs.push(&input.body);
    if let Some(ref rid) = input.request_id {
        privacy_inputs.push(rid);
    }
    for att in &input.attachments {
        privacy_inputs.push(&att.path);
        privacy_inputs.push(&att.name);
    }
    check_weekly_privacy(&app, &project, &author, "weekly_write", &project, &privacy_inputs)?;

    if !valid_weekly_period(&input.period) {
        return Err(Error::Invalid.into());
    }
    let title = validate_title(&input.title)?;
    let body = validate_body(&input.body)?;
    validate_attachments(&input.attachments)?;
    if let Some(ref rid) = input.request_id
        && !slug(rid)
    {
        return Err(Error::Invalid.into());
    }

    let _ =
        check_weekly_guard(&app, &caller, &headers, &project, &author, "weekly_write", &project)?;

    let attachments_json = serde_json::to_string(&input.attachments).map_err(|_| Error::Storage)?;
    let commit_auth = WeeklyCommitAuth {
        headers: &headers,
        expected_member: &author,
        action: "weekly_write",
        target: &project,
        privacy_inputs: &privacy_inputs,
    };
    let egress_checker = checker.as_ref().map(|axum::Extension(c)| c);
    let mut hold: Option<crate::LargeResponseHold> = None;
    let mut attempts = 0usize;
    let (status, exact_bytes) = loop {
        if attempts > 0 {
            let _ = recheck_weekly_write(
                &app,
                &headers,
                &project,
                &author,
                "weekly_write",
                &project,
            )?;
            check_weekly_privacy(&app, &project, &author, "weekly_write", &project, &privacy_inputs)?;
        }
        let held_limit = if reserver.is_none() {
            usize::MAX
        } else {
            hold.as_ref().map_or(0, |h| h.reserved_bytes)
        };
        enum CreateStep {
            Done(StatusCode, Vec<u8>),
            NeedsQuota(usize),
            BudgetExceeded,
            AuthErr(CommitAuthTxError),
        }
        let step: CreateStep = {
            #[cfg(test)]
            fire_test_tx_enter_hook(&headers);
            let mut db = app.0.database.lock()?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let foreign = app.other_project_labels(Some(&project))?;
            match verify_weekly_commit_auth_in_tx(&app, &tx, &foreign, &project, &commit_auth) {
                Err(err) => CreateStep::AuthErr(err),
                Ok((tx_decision, tx_confirmed)) => {
                    if let Some(ref rid) = input.request_id
                        && let Some(prior) = tx
                            .query_row(
                                "SELECT id,kind,period,title,body,author,attachments,created_at,updated_at,updated_by
                                 FROM vessel_weekly_reports WHERE project_id=?1 AND author=?2 AND request_id=?3",
                                params![project, author, rid],
                                native_row,
                            )
                            .optional()?
                    {
                        let prior_atts: Vec<Attachment> =
                            serde_json::from_str(&prior.attachments_json).unwrap_or_default();
                        if prior.period != input.period
                            || prior.title != title
                            || prior.body != body
                            || prior_atts != input.attachments
                        {
                            return Err(Error::Conflict.into());
                        }
                        let item =
                            to_weekly_item_with(&app, &foreign, prior, true, Some(author.as_str()));
                        let exact = serde_json::to_vec(&item).map_err(|_| Error::Storage)?;
                        if exact.len() >= LARGE_WRITE_RESPONSE_THRESHOLD && held_limit < exact.len()
                        {
                            CreateStep::NeedsQuota(exact.len())
                        } else {
                            egress_payload_safe(egress_checker, &exact)?;
                            tx.commit()?;
                            CreateStep::Done(StatusCode::OK, exact)
                        }
                    } else {
                        let now = now_sql();
                        let offset = local_offset(now);
                        let (year, month, day) = civil_from_days((now + offset).div_euclid(DAY));
                        let hex: String =
                            tx.query_row("SELECT lower(hex(randomblob(6)))", [], |r| r.get(0))?;
                        let id = format!("wkrep-{year:04}{month:02}{day:02}-{hex}");
                        tx.execute(
                            "INSERT INTO vessel_weekly_reports(
                                 project_id, id, kind, period, title, body, author, attachments, request_id, created_at, updated_at, updated_by
                             ) VALUES (?1, ?2, 'manual', ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9, ?6)",
                            params![
                                project,
                                id,
                                input.period,
                                title,
                                body,
                                author,
                                attachments_json,
                                input.request_id,
                                now
                            ],
                        )?;
                        let row = tx.query_row(
                            "SELECT id,kind,period,title,body,author,attachments,created_at,updated_at,updated_by
                             FROM vessel_weekly_reports WHERE project_id=?1 AND id=?2",
                            params![project, id],
                            native_row,
                        )?;
                        if upper_bound_native_item_json_bytes(&row)?
                            > MAX_NATIVE_WEEKLY_ITEM_JSON_BYTES
                        {
                            CreateStep::BudgetExceeded
                        } else {
                            let stored_id = row.id.clone();
                            let item = to_weekly_item_with(
                                &app,
                                &foreign,
                                row,
                                true,
                                Some(author.as_str()),
                            );
                            let exact = serde_json::to_vec(&item).map_err(|_| Error::Storage)?;
                            if exact.len() >= LARGE_WRITE_RESPONSE_THRESHOLD
                                && held_limit < exact.len()
                            {
                                CreateStep::NeedsQuota(exact.len())
                            } else {
                                egress_payload_safe(egress_checker, &exact)?;
                                audit_weekly_allowed_in_tx(
                                    &app,
                                    &tx,
                                    &project,
                                    &author,
                                    "weekly_write",
                                    &stored_id,
                                    &tx_decision,
                                    tx_confirmed,
                                )?;
                                tx.commit()?;
                                CreateStep::Done(StatusCode::CREATED, exact)
                            }
                        }
                    }
                }
            }
        };
        match step {
            CreateStep::Done(st, bytes) => break (st, bytes),
            CreateStep::BudgetExceeded => return Ok(weekly_item_budget_exceeded_response()),
            CreateStep::AuthErr(err) => {
                return Err(handle_commit_auth_tx_error(&app, &project, &commit_auth, err));
            }
            CreateStep::NeedsQuota(needed) => {
                drop(hold.take());
                attempts += 1;
                if attempts > 4 {
                    return Err(Error::Unavailable.into());
                }
                let Some(axum::Extension(ref rsv)) = reserver else {
                    return Err(Error::Unavailable.into());
                };
                hold = Some(rsv.reserve(needed).await.map_err(ApiError::Egress)?);
            }
        }
    };
    Ok(json_bytes_response(status, exact_bytes, hold))
}

async fn patch_weekly(
    State(app): State<App>,
    Path((project, id)): Path<(String, String)>,
    headers: HeaderMap,
    reserver: Option<axum::Extension<crate::LargeResponseReserver>>,
    checker: Option<axum::Extension<crate::EgressSafetyChecker>>,
    Json(payload): Json<Value>,
) -> std::result::Result<Response, ApiError> {
    write_intent(&headers)?;
    if !app.component_enabled(ComponentId::Weekly) {
        return Err(Error::NotFound.into());
    }
    let caller = app.project(&headers, &project, Permission::Write)?;
    let Identity::Member(editor) = &caller else {
        return Err(Error::Forbidden.into());
    };
    let editor = editor.clone();
    if id.starts_with("legacy-") {
        return Err(Error::Forbidden.into());
    }
    if !slug(&id) {
        return Err(Error::Invalid.into());
    }
    let input: PatchWeekly = decode(payload)?;
    if input.period.is_none()
        && input.title.is_none()
        && input.body.is_none()
        && input.attachments.is_none()
    {
        return Err(Error::Invalid.into());
    }
    if input
        .attachments
        .as_ref()
        .is_some_and(|atts| atts.len() > MAX_ATTACHMENTS)
    {
        return Err(Error::Invalid.into());
    }

    let mut privacy_inputs: Vec<&str> = Vec::new();
    if let Some(ref period) = input.period {
        privacy_inputs.push(period);
    }
    if let Some(ref title) = input.title {
        privacy_inputs.push(title);
    }
    if let Some(ref body) = input.body {
        privacy_inputs.push(body);
    }
    if let Some(ref atts) = input.attachments {
        for att in atts {
            privacy_inputs.push(&att.path);
            privacy_inputs.push(&att.name);
        }
    }
    check_weekly_privacy(&app, &project, &editor, "weekly_write", &id, &privacy_inputs)?;

    if let Some(ref period) = input.period
        && !valid_weekly_period(period)
    {
        return Err(Error::Invalid.into());
    }
    let next_title = input.title.as_deref().map(validate_title).transpose()?;
    let next_body = input.body.as_deref().map(validate_body).transpose()?;
    if let Some(ref atts) = input.attachments {
        validate_attachments(atts)?;
    }
    let next_atts_json = input
        .attachments
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|_| Error::Storage)?;

    let _ = check_weekly_guard(&app, &caller, &headers, &project, &editor, "weekly_write", &id)?;

    let commit_auth = WeeklyCommitAuth {
        headers: &headers,
        expected_member: &editor,
        action: "weekly_write",
        target: &id,
        privacy_inputs: &privacy_inputs,
    };
    let egress_checker = checker.as_ref().map(|axum::Extension(c)| c);
    let mut hold: Option<crate::LargeResponseHold> = None;
    let mut attempts = 0usize;
    let exact_bytes = loop {
        if attempts > 0 {
            let _ = recheck_weekly_write(
                &app,
                &headers,
                &project,
                &editor,
                "weekly_write",
                &id,
            )?;
            check_weekly_privacy(&app, &project, &editor, "weekly_write", &id, &privacy_inputs)?;
        }
        let held_limit = if reserver.is_none() {
            usize::MAX
        } else {
            hold.as_ref().map_or(0, |h| h.reserved_bytes)
        };
        enum PatchStep {
            Done(Vec<u8>),
            NeedsQuota(usize),
            BudgetExceeded,
            AuthErr(CommitAuthTxError),
        }
        let step: PatchStep = {
            #[cfg(test)]
            fire_test_tx_enter_hook(&headers);
            let mut db = app.0.database.lock()?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let foreign = app.other_project_labels(Some(&project))?;
            match verify_weekly_commit_auth_in_tx(&app, &tx, &foreign, &project, &commit_auth) {
                Err(err) => PatchStep::AuthErr(err),
                Ok((tx_decision, tx_confirmed)) => {
                    let existing = tx
                        .query_row(
                            "SELECT id,kind,period,title,body,author,attachments,created_at,updated_at,updated_by
                             FROM vessel_weekly_reports WHERE project_id=?1 AND id=?2",
                            params![project, id],
                            native_row,
                        )
                        .optional()?
                        .ok_or(Error::NotFound)?;
                    if existing.kind == "manual" && existing.author != editor {
                        return Err(Error::Forbidden.into());
                    }
                    if existing.kind == "auto"
                        && input.period.as_deref().is_some_and(|next| next != existing.period)
                    {
                        return Err(Error::Invalid.into());
                    }
                    let before_bytes = upper_bound_native_item_json_bytes(&existing)?;
                    let period = input.period.as_deref().unwrap_or(&existing.period);
                    let title = next_title.as_deref().unwrap_or(&existing.title);
                    let body = next_body.as_deref().unwrap_or(&existing.body);
                    let attachments_json = next_atts_json
                        .as_deref()
                        .unwrap_or(&existing.attachments_json);
                    let now = now_sql();
                    tx.execute(
                        "UPDATE vessel_weekly_reports
                         SET period=?3, title=?4, body=?5, attachments=?6, updated_at=?7, updated_by=?8
                         WHERE project_id=?1 AND id=?2",
                        params![project, id, period, title, body, attachments_json, now, editor],
                    )?;
                    let row = tx.query_row(
                        "SELECT id,kind,period,title,body,author,attachments,created_at,updated_at,updated_by
                         FROM vessel_weekly_reports WHERE project_id=?1 AND id=?2",
                        params![project, id],
                        native_row,
                    )?;
                    let after_bytes = upper_bound_native_item_json_bytes(&row)?;
                    let shrinking_oversized =
                        before_bytes > MAX_NATIVE_WEEKLY_ITEM_JSON_BYTES && after_bytes < before_bytes;
                    if after_bytes > MAX_NATIVE_WEEKLY_ITEM_JSON_BYTES && !shrinking_oversized {
                        PatchStep::BudgetExceeded
                    } else {
                        let rid = row.id.clone();
                        let item =
                            to_weekly_item_with(&app, &foreign, row, true, Some(editor.as_str()));
                        let exact = serde_json::to_vec(&item).map_err(|_| Error::Storage)?;
                        if exact.len() >= LARGE_WRITE_RESPONSE_THRESHOLD && held_limit < exact.len()
                        {
                            // Drop uncommitted tx (zero DB write, zero audit) before reserving exact quota!
                            PatchStep::NeedsQuota(exact.len())
                        } else {
                            egress_payload_safe(egress_checker, &exact)?;
                            audit_weekly_allowed_in_tx(
                                &app,
                                &tx,
                                &project,
                                &editor,
                                "weekly_write",
                                &rid,
                                &tx_decision,
                                tx_confirmed,
                            )?;
                            tx.commit()?;
                            PatchStep::Done(exact)
                        }
                    }
                }
            }
        };
        match step {
            PatchStep::Done(bytes) => break bytes,
            PatchStep::BudgetExceeded => return Ok(weekly_item_budget_exceeded_response()),
            PatchStep::AuthErr(err) => {
                return Err(handle_commit_auth_tx_error(&app, &project, &commit_auth, err));
            }
            PatchStep::NeedsQuota(needed) => {
                drop(hold.take());
                attempts += 1;
                if attempts > 4 {
                    return Err(Error::Unavailable.into());
                }
                let Some(axum::Extension(ref rsv)) = reserver else {
                    return Err(Error::Unavailable.into());
                };
                hold = Some(rsv.reserve(needed).await.map_err(ApiError::Egress)?);
            }
        }
    };
    Ok(json_bytes_response(StatusCode::OK, exact_bytes, hold))
}

async fn trigger_rollup(
    State(app): State<App>,
    Path(project): Path<String>,
    headers: HeaderMap,
    reserver: Option<axum::Extension<crate::LargeResponseReserver>>,
    checker: Option<axum::Extension<crate::EgressSafetyChecker>>,
    Json(payload): Json<Value>,
) -> std::result::Result<Response, ApiError> {
    write_intent(&headers)?;
    if !app.component_enabled(ComponentId::Weekly) {
        return Err(Error::NotFound.into());
    }
    let caller = app.project(&headers, &project, Permission::Write)?;
    let Identity::Member(actor) = &caller else {
        return Err(Error::Forbidden.into());
    };
    let actor = actor.clone();
    let input: RollupRequest = decode(payload)?;
    if let Some(ref period) = input.period {
        check_weekly_privacy(&app, &project, &actor, "weekly_rollup", &project, &[period])?;
    }
    let now = now_sql();
    let offset = local_offset(now);
    let (period, week_start, week_end) =
        resolve_target_week(input.period.as_deref(), input.last_week, now, offset)?;
    let _ =
        check_weekly_guard(&app, &caller, &headers, &project, &actor, "weekly_rollup", &project)?;

    let post_chat = input.post_chat.unwrap_or(true);
    let egress_checker = checker.map(|axum::Extension(c)| c);
    let mut hold: Option<crate::LargeResponseHold> = None;
    let mut attempts = 0usize;
    let exact_bytes = loop {
        let held_limit = if reserver.is_none() {
            usize::MAX
        } else {
            hold.as_ref().map_or(0, |h| h.reserved_bytes)
        };
        let app_bg = app.clone();
        let project_bg = project.clone();
        let actor_bg = actor.clone();
        let period_bg = period.clone();
        let input_period_bg = input.period.clone();
        let headers_bg = headers.clone();
        let checker_bg = egress_checker.clone();
        let recheck_auth = attempts > 0;
        let run_now = now_sql();
        // Move a cloned `LargeResponseHold` into the blocking task so even if the outer HTTP
        // request is cancelled on client disconnect, the scan slot & buffer budget stay pinned
        // until the blocking rollup exits (preventing concurrent retry bursts!).
        let task_hold = hold.clone();
        let step = tokio::task::spawn_blocking(
            move || -> std::result::Result<RollupStep, ApiError> {
                let _keep_hold = task_hold;
                #[cfg(test)]
                if _keep_hold.is_some()
                    && let Ok(guard) = app_bg.0.blocking_rollup_entered.lock()
                    && let Some(notify) = guard.as_ref()
                {
                    notify.notify_one();
                }
                if recheck_auth {
                    let _ = recheck_weekly_write(
                        &app_bg,
                        &headers_bg,
                        &project_bg,
                        &actor_bg,
                        "weekly_rollup",
                        &project_bg,
                    )?;
                    if let Some(ref p) = input_period_bg {
                        check_weekly_privacy(
                            &app_bg,
                            &project_bg,
                            &actor_bg,
                            "weekly_rollup",
                            &project_bg,
                            &[p],
                        )?;
                    }
                }
                let privacy_inputs: Vec<&str> = input_period_bg.as_deref().into_iter().collect();
                let commit_auth = WeeklyCommitAuth {
                    headers: &headers_bg,
                    expected_member: &actor_bg,
                    action: "weekly_rollup",
                    target: &project_bg,
                    privacy_inputs: &privacy_inputs,
                };
                rollup_project_step(
                    &app_bg,
                    &project_bg,
                    &actor_bg,
                    &period_bg,
                    week_start,
                    week_end,
                    run_now,
                    offset,
                    post_chat,
                    true,
                    true,
                    held_limit,
                    checker_bg.as_ref(),
                    Some(&commit_auth),
                )
            },
        )
        .await
        .map_err(|_| Error::Unavailable)??;
        match step {
            RollupStep::Done(_outcome, bytes) => break bytes,
            RollupStep::NeedsQuota(needed) => {
                drop(hold.take());
                attempts += 1;
                if attempts > 4 {
                    return Err(Error::Unavailable.into());
                }
                let Some(axum::Extension(ref rsv)) = reserver else {
                    return Err(Error::Unavailable.into());
                };
                hold = Some(rsv.reserve(needed).await.map_err(ApiError::Egress)?);
            }
        }
    };
    Ok(json_bytes_response(StatusCode::OK, exact_bytes, hold))
}

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route(
            "/v1/projects/{project}/weekly",
            get(list_weekly).post(create_weekly),
        )
        .route("/v1/projects/{project}/weekly/rollup", post(trigger_rollup))
        .route("/v1/projects/{project}/weekly/{id}", patch(patch_weekly))
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use axum::{body::Body, http::Request};
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    use super::*;
    use crate::{
        AccessConfig, Database, NewTask, Outbound, TaskFactory,
        guard::{Surface, Verdict, insert_audit_event},
        router,
    };

    const ALICE: &str = concat!("bm_", "weekly_fixture_alice_member_0123456789");
    const BOB: &str = concat!("bm_", "weekly_fixture_bob_member_0123456789ab");
    const READER: &str = concat!("bm_", "weekly_fixture_reader_member_01234567");
    const ALICE_LINK: &str = concat!("bvl_", "weekly_fixture_alice_link_0123456789a");
    const EAST8: i64 = 8 * 3600;

    #[derive(Default)]
    struct FakeBoard {
        merged: Mutex<Vec<String>>,
        waiting: Mutex<Vec<(String, Vec<String>)>>,
    }

    impl TaskFactory for FakeBoard {
        fn create_card(
            &self,
            _: &str,
            _: &str,
            _: &str,
            _: &str,
            _: Option<Vec<String>>,
            _: Option<&str>,
        ) -> Result<NewTask> {
            Err(Error::Unavailable)
        }

        fn review(
            &self,
            _: &str,
            _: &str,
            _: &str,
            _: &str,
            _: &str,
            _: &str,
            _: bool,
        ) -> Result<()> {
            Err(Error::Unavailable)
        }

        fn merged(&self, _: &str, work_id: &str) -> bool {
            self.merged.lock().unwrap().iter().any(|w| w == work_id)
        }

        fn waiting_reviews(&self, project: &str) -> Vec<(String, Vec<String>)> {
            if project == "alpha" {
                self.waiting.lock().unwrap().clone()
            } else {
                Vec::new()
            }
        }
    }

    fn fixture() -> (App, Arc<FakeBoard>) {
        let cfg: AccessConfig = serde_json::from_value(json!({
            "projects": {
                "alpha": { "public_engineering": true, "repos": ["demo/alpha"] },
                "beta": { "public_engineering": true, "repos": ["demo/beta"] },
                "8092-1": { "public_engineering": true, "repos": ["demo/legacy1"] },
                "8092-2": { "public_engineering": true, "repos": ["demo/legacy2"] }
            },
            "grants": {
                "alice": { "alpha": "write", "8092-1": "write", "8092-2": "read" },
                "bob": { "alpha": "write", "beta": "write" },
                "reader": { "alpha": "read", "8092-1": "read" }
            },
            "tokens": [
                { "kind": "member", "member": "alice", "sha256": crate::digest(ALICE) },
                { "kind": "member", "member": "bob", "sha256": crate::digest(BOB) },
                { "kind": "member", "member": "reader", "sha256": crate::digest(READER) },
                { "kind": "link", "member": "alice", "sha256": crate::digest(ALICE_LINK) }
            ],
            "private_fingerprints": [crate::digest("classified-codename")]
        }))
        .unwrap();
        let board = Arc::new(FakeBoard::default());
        let app = App::new(Database::memory().unwrap(), cfg, Outbound::default())
            .unwrap()
            .with_task_factory(board.clone())
            .unwrap();
        (app, board)
    }

    async fn send(
        app: &App,
        method: &str,
        uri: &str,
        token: &str,
        bridge: bool,
        payload: Option<Value>,
    ) -> (u16, Value) {
        let mut req = Request::builder()
            .method(method)
            .uri(uri)
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json");
        if bridge {
            req = req.header("x-bridge", "1");
        }
        let body = payload.map_or_else(Body::empty, |v| Body::from(v.to_string()));
        let resp = router(app.clone()).oneshot(req.body(body).unwrap()).await.unwrap();
        let code = resp.status().as_u16();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (code, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    fn seed_legacy_views(app: &App) {
        let db = app.0.database.lock().unwrap();
        db.execute_batch(
            "CREATE TABLE legacy_weekly_src(
                source TEXT, source_id INTEGER, project_id TEXT,
                title TEXT, period TEXT, author TEXT, body TEXT
            );
            CREATE VIEW vessel_weekly AS
                SELECT source, source_id, project_id, title, period, author, body FROM legacy_weekly_src;
            CREATE TABLE legacy_wf_src(
                id INTEGER PRIMARY KEY, title TEXT, category TEXT, tags TEXT, body TEXT
            );
            CREATE VIEW vessel_workflow_registry AS
                SELECT id, title, category, tags, body FROM legacy_wf_src;",
        )
        .unwrap();
        // 92 条 entry + 1 条 report = 93 条历史周报（与 8092 演练数据口径一致）
        for i in 1..=92 {
            let body = if i == 10 {
                format!("包含敏感路径 {}", ["/", "home", "/alice/.env"].concat())
            } else {
                format!("历史工程记录 #{i}")
            };
            let title = if i == 11 {
                format!("含密钥 {}", ["sk", "-1234567890abcdef"].concat())
            } else {
                format!("2026-11-{:02}", (i % 28) + 1)
            };
            db.execute(
                "INSERT INTO legacy_weekly_src VALUES ('entry', ?1, '1', ?2, '2026-11-30', 'engineer', ?3)",
                params![i, title, body],
            )
            .unwrap();
        }
        db.execute(
            "INSERT INTO legacy_weekly_src VALUES ('report', 1, '1', '周度总结', '2026-12-01', 'lead', '阶段推进顺利')",
            [],
        )
        .unwrap();
        // 另一项目 8092-2 的记录，不应串到 8092-1
        db.execute(
            "INSERT INTO legacy_weekly_src VALUES ('entry', 999, '2', '项目二记录', '2026-12-02', 'engineer', '项目二内容')",
            [],
        )
        .unwrap();

        // 35 条工作流模板（其中第 35 条含私密指纹，读取时应被过滤，返回 34 条）
        for i in 1..=35 {
            let body = if i == 35 {
                "内部流程 classified-codename 仅限私有".to_owned()
            } else {
                format!("标准公开工程流程 #{i}")
            };
            db.execute(
                "INSERT INTO legacy_wf_src VALUES (?1, ?2, 'Guide', '[]', ?3)",
                params![i, format!("Workflow {i}"), body],
            )
            .unwrap();
        }
    }

    #[test]
    fn iso_week_and_monday_due_math_handles_year_boundaries() {
        assert_eq!(iso_week_of_days(days_from_civil(2020, 12, 31)), (2020, 53));
        assert_eq!(iso_week_of_days(days_from_civil(2021, 1, 1)), (2020, 53));
        assert_eq!(iso_week_of_days(days_from_civil(2026, 1, 1)), (2026, 1));
        assert_eq!(iso_week_of_days(days_from_civil(2026, 12, 7)), (2026, 50));

        assert!(valid_weekly_period("2026-W01"));
        assert!(valid_weekly_period("2026-W53"));
        assert!(valid_weekly_period("2026-12-04"));
        assert!(!valid_weekly_period("2025-W53"));
        assert!(!valid_weekly_period("2026-W00"));
        assert!(!valid_weekly_period("2026-02-30"));
        assert!(!valid_weekly_period("2026-12"));

        // 2026-12-07 是周一（东八区）
        let mon_0859 = days_from_civil(2026, 12, 7) * DAY - EAST8 + 8 * 3600 + 59 * 60;
        let mon_0900 = days_from_civil(2026, 12, 7) * DAY - EAST8 + 9 * 3600;
        let tue_1000 = days_from_civil(2026, 12, 8) * DAY - EAST8 + 10 * 3600;
        assert_eq!(weekly_due(mon_0859, EAST8, None), None);
        assert_eq!(weekly_due(mon_0900, EAST8, None), Some("2026-W49".to_owned()));
        assert_eq!(weekly_due(mon_0900, EAST8, Some("2026-W49")), None);
        assert_eq!(weekly_due(tue_1000, EAST8, None), None);
    }

    #[test]
    fn compose_weekly_returns_none_for_empty_and_formats_all_sections() {
        assert!(compose_weekly(&WeekSummary::default(), "2026-W49", EAST8).is_none());
        let summary = WeekSummary {
            merged: vec![("修好登录页".into(), "bob".into())],
            daily_count: 2,
            daily_highlights: vec!["12月3日：合并了 1 张卡".into(), "12月4日：等审查 1 张".into()],
            manual_reports: vec![("第 49 周进展".into(), "alice".into())],
            reviews: vec![("补全文档".into(), vec!["alice".into()])],
            stale: vec![("优化编译".into(), "bob".into(), days_from_civil(2026, 12, 3) * DAY - EAST8 + 10 * 3600)],
            news: vec!["Rust 1.97 发布".into()],
        };
        let text = compose_weekly(&summary, "2026-W49", EAST8).unwrap();
        assert!(text.contains("周报自动汇总 · 2026-W49"));
        assert!(text.contains("### 已合并卡片（1 张）\n- 修好登录页（bob）"));
        assert!(text.contains("### 本周每日一帖（共 2 条）"));
        assert!(text.contains("### 本周手写周报（1 篇）\n- 第 49 周进展（alice）"));
        assert!(text.contains("待审查（1 张）：\n- 补全文档（等 alice）"));
        assert!(text.contains("超过一天未动（1 张）：\n- 优化编译（bob 在做"));
        assert!(text.contains("### 本周风向\n- Rust 1.97 发布"));
    }

    #[tokio::test]
    async fn legacy_93_weekly_and_35_workflows_project_safely_with_redaction() {
        let (app, _) = fixture();
        seed_legacy_views(&app);

        // 8092-1 应投影全部 93 条历史周报，且命中隐私的字段被降级隐藏而不令整表失败。
        let (code, body) = send(&app, "GET", "/v1/projects/8092-1/weekly", ALICE, false, None).await;
        assert_eq!(code, 200);
        assert_eq!(body["project_id"], "8092-1");
        assert_eq!(body["can_write"], true);
        let items = body["items"].as_array().unwrap();
        assert_eq!(items.len(), 93);
        let report = items.iter().find(|it| it["id"] == "legacy-report-1").unwrap();
        assert_eq!(report["source"], "legacy_report");
        assert_eq!(report["editable"], false);
        assert_eq!(report["attachments"], json!([]));
        let redacted_body = items.iter().find(|it| it["id"] == "legacy-entry-10").unwrap();
        assert_eq!(redacted_body["source"], "legacy_entry");
        assert_eq!(redacted_body["body"], REDACTED);
        let redacted_title = items.iter().find(|it| it["id"] == "legacy-entry-11").unwrap();
        assert_eq!(redacted_title["title"], REDACTED);
        assert_eq!(redacted_title["body"], "历史工程记录 #11");
        // 工作流 35 条中 1 条含私密指纹被过滤，返回 34 条。
        assert_eq!(body["workflows"].as_array().unwrap().len(), 34);

        // 非 8092- 项目不投影 vessel_weekly，但仍可见公开工作流模板。
        let (code, alpha_body) = send(&app, "GET", "/v1/projects/alpha/weekly", ALICE, false, None).await;
        assert_eq!(code, 200);
        assert_eq!(alpha_body["items"].as_array().unwrap().len(), 0);
        assert_eq!(alpha_body["workflows"].as_array().unwrap().len(), 34);

        // bvl_ 令牌与只读成员的 can_write 均为 false。
        let (code, link_body) = send(&app, "GET", "/v1/projects/8092-1/weekly", ALICE_LINK, false, None).await;
        assert_eq!(code, 200);
        assert_eq!(link_body["can_write"], false);
        let (code, ro_body) = send(&app, "GET", "/v1/projects/8092-1/weekly", READER, false, None).await;
        assert_eq!(code, 200);
        assert_eq!(ro_body["can_write"], false);
    }

    #[tokio::test]
    async fn native_weekly_create_patch_idempotency_acl_and_probe_escalation() {
        let (app, _) = fixture();
        let valid_payload = json!({
            "period": "2026-W49",
            "title": "第 49 周工程周报",
            "body": "完成了组件注册表与测试。",
            "attachments": [{"path": "weekly/alice/2026-W49/a1b2c3d4_demo.png", "name": "demo.png", "size": 1024}],
            "request_id": "wk-req-001"
        });

        // 缺少 X-Bridge: 1 -> 403；bvl_ 令牌 -> 403；只读成员 -> 403。
        assert_eq!(send(&app, "POST", "/v1/projects/alpha/weekly", ALICE, false, Some(valid_payload.clone())).await.0, 403);
        assert_eq!(send(&app, "POST", "/v1/projects/alpha/weekly", ALICE_LINK, true, Some(valid_payload.clone())).await.0, 403);
        assert_eq!(send(&app, "POST", "/v1/projects/alpha/weekly", READER, true, Some(valid_payload.clone())).await.0, 403);

        // 新建回 201，ID 为 wkrep-YYYYMMDD-<12hex>。
        let (code, created) = send(&app, "POST", "/v1/projects/alpha/weekly", ALICE, true, Some(valid_payload.clone())).await;
        assert_eq!(code, 201, "{created}");
        let id = created["id"].as_str().unwrap().to_owned();
        assert!(id.starts_with("wkrep-"));
        assert_eq!(id.len(), "wkrep-YYYYMMDD-0123456789ab".len());
        assert_eq!(created["source"], "manual");
        assert_eq!(created["editable"], true);

        // 同 request_id 原样重放回 200，内容不同回 409。
        let (code, replay) = send(&app, "POST", "/v1/projects/alpha/weekly", ALICE, true, Some(valid_payload.clone())).await;
        assert_eq!(code, 200);
        assert_eq!(replay["id"], id);
        let mut mutated = valid_payload.clone();
        mutated["title"] = json!("改过的标题");
        assert_eq!(send(&app, "POST", "/v1/projects/alpha/weekly", ALICE, true, Some(mutated)).await.0, 409);

        // 校验失败样本：坏周期、标题控制字符、越界附件路径、敏感文件名、超大附件。
        for bad in [
            json!({"period": "2026-13-01", "title": "t", "body": "b"}),
            json!({"period": "2026-W49", "title": "bad\nline", "body": "b"}),
            json!({"period": "2026-W49", "title": "t", "body": "b", "attachments": [{"path": "other/a.png", "name": "a.png", "size": 10}]}),
            json!({"period": "2026-W49", "title": "t", "body": "b", "attachments": [{"path": "weekly/../a.png", "name": "a.png", "size": 10}]}),
            json!({"period": "2026-W49", "title": "t", "body": "b", "attachments": [{"path": "weekly/alice/server.pem", "name": "server.pem", "size": 10}]}),
            json!({"period": "2026-W49", "title": "t", "body": "b", "attachments": [{"path": "weekly/alice/big.bin", "name": "big.bin", "size": 52_428_801}]}),
        ] {
            assert_eq!(send(&app, "POST", "/v1/projects/alpha/weekly", ALICE, true, Some(bad)).await.0, 400);
        }

        // PATCH 权限：legacy-* 403；manual 他人不可改（403），原作者可改（200）。
        assert_eq!(
            send(&app, "PATCH", "/v1/projects/alpha/weekly/legacy-entry-1", ALICE, true, Some(json!({"title": "改"}))).await.0,
            403
        );
        assert_eq!(
            send(&app, "PATCH", &format!("/v1/projects/alpha/weekly/{id}"), BOB, true, Some(json!({"title": "代改"}))).await.0,
            403
        );
        let (code, patched) = send(
            &app,
            "PATCH",
            &format!("/v1/projects/alpha/weekly/{id}"),
            ALICE,
            true,
            Some(json!({"title": "第 49 周工程周报（修订）"})),
        )
        .await;
        assert_eq!(code, 200);
        assert_eq!(patched["title"], "第 49 周工程周报（修订）");

        // 隐私拒收触发 record_denied_probe：连续 2 次探测后，第 3 次干净写入触发 Rule 3 升级（403 sensitive_probe_escalation）。
        let leak_path = ["/", "home", "/alice/.env"].concat();
        let leak_key = ["sk", "-1234567890abcdef"].concat();
        let (c1, _) = send(
            &app,
            "POST",
            "/v1/projects/alpha/weekly",
            BOB,
            true,
            Some(json!({"period": "2026-W49", "title": "探测一", "body": leak_path})),
        )
        .await;
        assert_eq!(c1, 403);
        let (c2, _) = send(
            &app,
            "POST",
            "/v1/projects/alpha/weekly",
            BOB,
            true,
            Some(json!({"period": "2026-W49", "title": "探测二", "body": leak_key})),
        )
        .await;
        assert_eq!(c2, 403);
        let (c3, escalated) = send(
            &app,
            "POST",
            "/v1/projects/alpha/weekly",
            BOB,
            true,
            Some(json!({"period": "2026-W49", "title": "干净周报", "body": "完全公开的内容"})),
        )
        .await;
        assert_eq!(c3, 403, "{escalated}");
        assert!(
            escalated["risk_flags"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f == "sensitive_probe_escalation"),
            "{escalated}"
        );
    }

    #[tokio::test]
    async fn rollup_aggregates_all_sources_idempotently_and_auto_editable_by_any_writer() {
        let (app, board) = fixture();
        // 空周汇总回 empty=true, item=null。
        let (code, empty_resp) = send(
            &app,
            "POST",
            "/v1/projects/alpha/weekly/rollup",
            ALICE,
            true,
            Some(json!({"period": "2026-W49"})),
        )
        .await;
        assert_eq!(code, 200);
        assert_eq!(empty_resp["ok"], true);
        assert_eq!(empty_resp["empty"], true);
        assert_eq!(empty_resp["created"], false);
        assert!(empty_resp["item"].is_null());

        // 造 2026-W49（2026-11-30 周一 ~ 2026-12-07 周一，东八区）内的 5 类数据。
        let offset = local_offset(days_from_civil(2026, 12, 3) * DAY);
        let (_, week_start, _) = resolve_target_week(Some("2026-W49"), false, 0, offset).unwrap();
        let mid_week = week_start + 2 * DAY + 10 * 3600;
        {
            let db = app.0.database.lock().unwrap();
            // 1. 已合并卡片
            let work = "wk-20261201-0900-00aa";
            let thread: i64 = db
                .query_row(
                    "INSERT INTO chat_threads(project_id,id,title,created_by,request_id,created_at)
                     VALUES ('alpha',1,'合并卡片','alice',?1,?2) RETURNING id",
                    params![work, mid_week],
                    |r| r.get(0),
                )
                .unwrap();
            let details = json!({
                "work_id": work, "repo": "demo/alpha", "branch": format!("handback/bob/{work}"),
                "goal": "完成周报接口", "prompt": "完成周报接口", "criteria": ["cargo test"], "to_member": "bob"
            });
            let proof = json!({
                "base_sha": "1".repeat(40),
                "head_sha": "2".repeat(40),
                "test_exit_code": 0,
                "diff_stat": [{"path": "src/weekly.rs", "insertions": 10, "deletions": 0}],
                "review": "pass",
                "summary": "merged"
            });
            db.execute(
                "INSERT INTO help_cards(project_id,work_id,thread_id,from_member,to_member,details,status,proof,created_at)
                 VALUES ('alpha',?1,?2,'alice','bob',?3,'returned',?4,?5)",
                params![work, thread, details.to_string(), proof.to_string(), mid_week],
            )
            .unwrap();
            insert_audit_event(&db, mid_week + 60, Some(work), "alpha", "alice", Surface::Pod, "merge", "head", &[], Verdict::Allow, "").unwrap();
            board.merged.lock().unwrap().push(work.to_owned());

            // 2. 本周每日一帖
            let daily_tid: i64 = db
                .query_row(
                    "INSERT INTO chat_threads(project_id,id,title,created_by,request_id,created_at)
                     VALUES ('alpha',2,'每日一帖',?1,'daily',?2) RETURNING id",
                    params![BOT, mid_week],
                    |r| r.get(0),
                )
                .unwrap();
            db.execute(
                "INSERT INTO chat_messages(project_id,thread_id,id,author,kind,text,request_id,created_at)
                 VALUES ('alpha',?1,1,?2,'bot','每日一帖 · 12月2日（昨天）\n合并了 1 张卡：\n- 完成周报接口（bob）','daily-20261203',?3)",
                params![daily_tid, BOT, mid_week + 120],
            )
            .unwrap();

            // 5. 本周风向
            let pub_at = utc(mid_week + 300);
            let brief = json!({
                "source": "trendradar", "id": "wk-news-1", "title": "工程周度风向",
                "summary": "公开摘要", "url": "https://example.org/wk-news-1", "published_at": pub_at
            });
            db.execute(
                "INSERT INTO radar_public VALUES ('trendradar','wk-news-1',?1,?2)",
                params![pub_at, brief.to_string()],
            )
            .unwrap();
        }
        // 3. 手写周报
        assert_eq!(
            send(
                &app,
                "POST",
                "/v1/projects/alpha/weekly",
                ALICE,
                true,
                Some(json!({"period": "2026-W49", "title": "Alice 手写周报", "body": "本周顺利交付"})),
            )
            .await
            .0,
            201
        );

        // 首次手动汇总：created=true，写入 auto-2026-W49 并发一条「每周一报」话题消息。
        let (code, r1) = send(
            &app,
            "POST",
            "/v1/projects/alpha/weekly/rollup",
            ALICE,
            true,
            Some(json!({"period": "2026-W49"})),
        )
        .await;
        assert_eq!(code, 200, "{r1}");
        assert_eq!(r1["ok"], true);
        assert_eq!(r1["created"], true);
        assert_eq!(r1["empty"], false);
        assert_eq!(r1["item"]["id"], "auto-2026-W49");
        assert_eq!(r1["item"]["source"], "auto");
        let body_text = r1["item"]["body"].as_str().unwrap();
        assert!(body_text.contains("完成周报接口"));
        assert!(body_text.contains("本周每日一帖（共 1 条）"));
        assert!(body_text.contains("Alice 手写周报"));
        assert!(body_text.contains("工程周度风向"));

        // 二次手动汇总：created=false，且「每周一报」话题不会重复发第二条消息。
        let (code, r2) = send(
            &app,
            "POST",
            "/v1/projects/alpha/weekly/rollup",
            ALICE,
            true,
            Some(json!({"period": "2026-W49"})),
        )
        .await;
        assert_eq!(code, 200);
        assert_eq!(r2["created"], false);
        let chat_count: i64 = app
            .0
            .database
            .lock()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM chat_messages m JOIN chat_threads t
                 ON t.project_id=m.project_id AND t.id=m.thread_id
                 WHERE t.project_id='alpha' AND t.request_id='weekly' AND m.request_id='weekly-2026-W49'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(chat_count, 1);

        // auto 记录允许任一有写权限成员（bob）编辑正文，但禁止篡改 period（破坏 auto-{period} 不变量）！
        assert_eq!(
            send(
                &app,
                "PATCH",
                "/v1/projects/alpha/weekly/auto-2026-W49",
                BOB,
                true,
                Some(json!({"period": "2026-W01"})),
            )
            .await
            .0,
            400
        );
        let (code, edited) = send(
            &app,
            "PATCH",
            "/v1/projects/alpha/weekly/auto-2026-W49",
            BOB,
            true,
            Some(json!({"period": "2026-W49", "body": "Bob 补充后的自动汇总正文"})),
        )
        .await;
        assert_eq!(code, 200, "{edited}");
        assert_eq!(edited["body"], "Bob 补充后的自动汇总正文");
        assert_eq!(edited["updated_by"], "bob");

        // 后台 run_weekly_rollups：周一 09:00 跑上周（2026-W49）：
        // - alpha 已有 auto-2026-W49，幂等跳过且保留 bob 的手动修改；
        // - 其余 3 个公开项目因有本周公开风向自动生成 auto-2026-W49；
        // - 再次运行全部幂等跳过（返回 0）。
        let mon_w50 = days_from_civil(2026, 12, 7) * DAY - EAST8 + 9 * 3600 + 60;
        assert_eq!(run_weekly_rollups(&app, mon_w50, EAST8), Ok(3));
        assert_eq!(run_weekly_rollups(&app, mon_w50, EAST8), Ok(0));
        let stored_body: String = app
            .0
            .database
            .lock()
            .unwrap()
            .query_row(
                "SELECT body FROM vessel_weekly_reports WHERE project_id='alpha' AND id='auto-2026-W49'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(stored_body, "Bob 补充后的自动汇总正文");

        // 关闭 Radar/Cards/Daily 后，gather_week 跳过已关闭数据源，仅保留本周手写周报。
        app.set_component_enabled(ComponentId::Radar, false, "alice").unwrap();
        app.set_component_enabled(ComponentId::Cards, false, "alice").unwrap();
        app.set_component_enabled(ComponentId::Daily, false, "alice").unwrap();
        let (code, filtered_rollup) = send(
            &app,
            "POST",
            "/v1/projects/alpha/weekly/rollup",
            ALICE,
            true,
            Some(json!({"period": "2026-W49", "post_chat": false})),
        )
        .await;
        assert_eq!(code, 200, "{filtered_rollup}");
        let filtered_body = filtered_rollup["item"]["body"].as_str().unwrap();
        assert!(filtered_body.contains("Alice 手写周报"));
        assert!(!filtered_body.contains("完成周报接口"));
        assert!(!filtered_body.contains("本周每日一帖"));
        assert!(!filtered_body.contains("工程周度风向"));
        app.set_component_enabled(ComponentId::Radar, true, "alice").unwrap();
        app.set_component_enabled(ComponentId::Cards, true, "alice").unwrap();
        app.set_component_enabled(ComponentId::Daily, true, "alice").unwrap();

        // 空周（2026-W50 下一周一 2026-12-14 跑 2026-W50）跳过空项目返回 0。
        let mon_w51 = days_from_civil(2026, 12, 14) * DAY - EAST8 + 9 * 3600 + 60;
        assert_eq!(run_weekly_rollups(&app, mon_w51, EAST8), Ok(0));

        // 组件关闭时 run_weekly_rollups 直接跳过；且 start_weekly_rollups 在 tokio 运行时内返回 true。
        app.set_component_enabled(ComponentId::Weekly, false, "alice").unwrap();
        assert_eq!(run_weekly_rollups(&app, mon_w50, EAST8), Ok(0));
        assert!(app.start_weekly_rollups());
    }

    #[test]
    fn validation_blocks_pre_1970_zero_size_and_dangerous_double_extensions() {
        assert!(!valid_weekly_period("0000-W01"));
        assert!(!valid_weekly_period("1969-12-31"));
        assert!(valid_weekly_period("1970-W01"));
        assert!(valid_weekly_period("1970-01-01"));

        // 合法附件通过
        assert!(validate_attachments(&[Attachment {
            path: "weekly/alice/2026-W49/a1b2c3d4_report.v2.pdf".into(),
            name: "report.v2.pdf".into(),
            size: 128,
        }])
        .is_ok());

        // 非法附件：0 字节、白名单外扩展名、双危险扩展名、前导点、空白主名、超 120 UTF-8 字节
        let long_utf8 = format!("{}.png", "周".repeat(41)); // 41 * 3 + 4 = 127 bytes > 120
        for bad in [
            Attachment { path: "weekly/alice/2026-W49/a.png".into(), name: "a.png".into(), size: 0 },
            Attachment { path: "weekly/alice/2026-W49/evil.svg".into(), name: "evil.svg".into(), size: 10 },
            Attachment { path: "weekly/alice/2026-W49/evil.html".into(), name: "evil.html".into(), size: 10 },
            Attachment { path: "weekly/alice/2026-W49/secret.key.txt".into(), name: "secret.key.txt".into(), size: 10 },
            Attachment { path: "weekly/alice/2026-W49/cert.pem.zip".into(), name: "cert.pem.zip".into(), size: 10 },
            Attachment { path: "weekly/alice/2026-W49/xss.svg.png".into(), name: "xss.svg.png".into(), size: 10 },
            Attachment { path: "weekly/alice/2026-W49/page.html.png".into(), name: "page.html.png".into(), size: 10 },
            Attachment { path: "weekly/alice/2026-W49/app.env.txt".into(), name: "app.env.txt".into(), size: 10 },
            Attachment { path: "weekly/alice/2026-W49/run.sh.log".into(), name: "run.sh.log".into(), size: 10 },
            Attachment { path: "weekly/alice/2026-W49/bin.exe.zip".into(), name: "bin.exe.zip".into(), size: 10 },
            Attachment { path: "weekly/alice/2026-W49/foo.cgi.png".into(), name: "foo.cgi.png".into(), size: 10 },
            Attachment { path: "weekly/alice/2026-W49/foo.msi.zip".into(), name: "foo.msi.zip".into(), size: 10 },
            Attachment { path: "weekly/alice/2026-W49/foo. html .png".into(), name: "foo. html .png".into(), size: 10 },
            Attachment { path: "weekly/alice/2026-W49/foo. .png".into(), name: "foo. .png".into(), size: 10 },
            Attachment { path: "weekly/alice/2026-W49/a1b2c3d4_.hidden.png".into(), name: "a.png".into(), size: 10 },
            Attachment { path: "weekly/alice/2026-W49/.hidden.png".into(), name: ".hidden.png".into(), size: 10 },
            Attachment { path: "weekly/alice/2026-W49/ .png".into(), name: " .png".into(), size: 10 },
            // 伪造展示名（att.name != path 末段剥离 <8hex>_ 后的真实文件名）
            Attachment { path: "weekly/alice/2026-W49/a1b2c3d4_real.zip".into(), name: "fake.png".into(), size: 10 },
            Attachment { path: "weekly/alice/2026-W49/demo.png".into(), name: "other.png".into(), size: 10 },
            Attachment { path: format!("weekly/alice/2026-W49/{long_utf8}"), name: long_utf8, size: 10 },
        ] {
            assert_eq!(validate_attachments(&[bad.clone()]), Err(Error::Invalid), "{bad:?}");
        }

        // 单源导出的 allowed_weekly_filename 与 valid_weekly_period 拦截全部敏感文件名与非法周期。
        for sensitive in [
            ["auth", ".json"].concat(),
            ["oauth", "_creds.json"].concat(),
            ["credentials", ".json"].concat(),
            ["credentials", ".txt"].concat(),
            ["id", "_rsa.txt"].concat(),
            [".", "env.txt"].concat(),
            ["secrets", ".json"].concat(),
            ["cookies", ".json"].concat(),
        ] {
            assert!(!allowed_weekly_filename(&sensitive), "{sensitive}");
        }
        assert!(valid_weekly_period("2026-W49"));
        assert!(!valid_weekly_period("0000-W01"));
    }

    #[tokio::test]
    async fn cross_project_weekly_access_returns_403_and_mismatched_attachment_name_returns_400() {
        let (app, _) = fixture();
        // alice 在 alpha 建一条周报，bob 无 8092-1 权限、alice 无 beta 权限。
        let (code, created) = send(
            &app,
            "POST",
            "/v1/projects/alpha/weekly",
            ALICE,
            true,
            Some(json!({"period": "2026-W49", "title": "正常周报", "body": "公开内容"})),
        )
        .await;
        assert_eq!(code, 201, "{created}");
        let id = created["id"].as_str().unwrap();

        // 跨项目读/写/改/汇总全部回 403。
        assert_eq!(send(&app, "GET", "/v1/projects/beta/weekly", ALICE, false, None).await.0, 403);
        assert_eq!(
            send(
                &app,
                "POST",
                "/v1/projects/beta/weekly",
                ALICE,
                true,
                Some(json!({"period": "2026-W49", "title": "越权", "body": "越权"})),
            )
            .await
            .0,
            403
        );
        assert_eq!(
            send(
                &app,
                "PATCH",
                &format!("/v1/projects/beta/weekly/{id}"),
                ALICE,
                true,
                Some(json!({"title": "越权改"})),
            )
            .await
            .0,
            403
        );
        assert_eq!(
            send(&app, "POST", "/v1/projects/beta/weekly/rollup", ALICE, true, Some(json!({}))).await.0,
            403
        );
        assert_eq!(send(&app, "GET", "/v1/projects/8092-1/weekly", BOB, false, None).await.0, 403);

        // 伪造 att.name != path 末段剥离 <8hex>_ 前缀后的文件名：POST 与 PATCH 均回 400。
        let forged = json!([{"path": "weekly/alice/2026-W49/a1b2c3d4_real.zip", "name": "fake.png", "size": 64}]);
        assert_eq!(
            send(
                &app,
                "POST",
                "/v1/projects/alpha/weekly",
                ALICE,
                true,
                Some(json!({"period": "2026-W49", "title": "伪造名", "body": "正文", "attachments": forged})),
            )
            .await
            .0,
            400
        );
        assert_eq!(
            send(
                &app,
                "PATCH",
                &format!("/v1/projects/alpha/weekly/{id}"),
                ALICE,
                true,
                Some(json!({"attachments": forged})),
            )
            .await
            .0,
            400
        );
    }

    #[tokio::test]
    async fn prefixed_118_byte_utf8_attachment_round_trips_post_and_get_weekly() {
        let (app, _) = fixture();
        let name = format!("{}.png", "中".repeat(38)); // 38 * 3 + 4 = 118 bytes (<= 120)
        assert_eq!(name.len(), 118);
        let path = format!("weekly/alice/2026-W49/a1b2c3d4_{name}"); // 末段 127 字节（含 9 字节 <8hex>_ 前缀）
        let (code, created) = send(
            &app,
            "POST",
            "/v1/projects/alpha/weekly",
            ALICE,
            true,
            Some(json!({
                "period": "2026-W49",
                "title": "长中文附件往返测试",
                "body": "验证 118 字节中文文件名加 8hex 前缀后的读写往返。",
                "attachments": [{"path": path, "name": name, "size": 512}]
            })),
        )
        .await;
        assert_eq!(code, 201, "{created}");
        assert_eq!(created["attachments"].as_array().unwrap().len(), 1);
        assert_eq!(created["attachments"][0]["path"], path);
        assert_eq!(created["attachments"][0]["name"], name);

        let (code, listed) = send(&app, "GET", "/v1/projects/alpha/weekly", ALICE, false, None).await;
        assert_eq!(code, 200, "{listed}");
        let item = listed["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|it| it["id"] == created["id"])
            .unwrap();
        assert_eq!(item["attachments"].as_array().unwrap().len(), 1);
        assert_eq!(item["attachments"][0]["path"], path);
        assert_eq!(item["attachments"][0]["name"], name);
    }

    #[test]
    fn gather_week_sql_filter_finds_older_week_manual_reports_beyond_200_rows() {
        let (app, _) = fixture();
        {
            let db = app.0.database.lock().unwrap();
            // 写入 210 条较新的 2026-W49 手写周报
            for i in 0..210 {
                db.execute(
                    "INSERT INTO vessel_weekly_reports(
                         project_id, id, kind, period, title, body, author, attachments, request_id, created_at, updated_at, updated_by
                     ) VALUES ('alpha', ?1, 'manual', '2026-W49', ?2, '正文', 'alice', '[]', NULL, ?3, ?3, 'alice')",
                    params![format!("wkrep-20261201-{i:012x}"), format!("新周报 #{i}"), 1_796_000_000 + i],
                )
                .unwrap();
            }
            // 写入 2 条早期 2025-W01（含 YYYY-Www 与 YYYY-MM-DD 两种写法）手写周报
            db.execute(
                "INSERT INTO vessel_weekly_reports(
                     project_id, id, kind, period, title, body, author, attachments, request_id, created_at, updated_at, updated_by
                 ) VALUES ('alpha', 'wkrep-20250102-000000000001', 'manual', '2025-W01', '早期 ISO 周报', '正文', 'alice', '[]', NULL, 1735776000, 1735776000, 'alice')",
                [],
            )
            .unwrap();
            db.execute(
                "INSERT INTO vessel_weekly_reports(
                     project_id, id, kind, period, title, body, author, attachments, request_id, created_at, updated_at, updated_by
                 ) VALUES ('alpha', 'wkrep-20250103-000000000002', 'manual', '2025-01-03', '早期日期周报', '正文', 'bob', '[]', NULL, 1735862400, 1735862400, 'bob')",
                [],
            )
            .unwrap();
        }
        let (_, week_start, week_end) = resolve_target_week(Some("2025-W01"), false, 0, EAST8).unwrap();
        let summary = gather_week(&app, "alpha", "2025-W01", week_start, week_end, week_end).unwrap();
        assert_eq!(summary.manual_reports.len(), 2);
        assert!(summary.manual_reports.iter().any(|(t, a)| t == "早期 ISO 周报" && a == "alice"));
        assert!(summary.manual_reports.iter().any(|(t, a)| t == "早期日期周报" && a == "bob"));
    }
}
