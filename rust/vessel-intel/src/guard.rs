use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, Weak},
    time::Duration,
};

use axum::{
    Json, Router,
    extract::{Path as AxumPath, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};
use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    App, Error, Identity, Permission, Result,
    acl::slug,
    decode, now_sql, write_intent,
};

pub const WINDOW_SECS: i64 = 15 * 60;
pub const BURST_WINDOW_SECS: i64 = 60;
pub const BULK_READ_COUNT: usize = 5;
pub const BULK_RECALL_BYTES: usize = 64 * 1024;
pub const BURST_READ_COUNT: usize = 40;
pub const FORM_SENSITIVE_PROBE_THRESHOLD: usize = 2;
const FRAGMENT_WINDOW_SECS: i64 = 6 * 60 * 60;
const PROBE_WINDOW_SECS: i64 = 60 * 60;
const FRAGMENT_READ_COUNT: usize = 8;
const FRAGMENT_BYTES: usize = 256 * 1024;
const CROSS_WORK_BYTES: usize = FRAGMENT_BYTES / 2;
const BACKOFF_WINDOW_SECS: i64 = 20;
const BACKOFF_CHALLENGES: i64 = 3;

const CALL_AUDIT_DDL: &str = "
CREATE TABLE IF NOT EXISTS call_audit (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    ts INTEGER NOT NULL,
    work_id TEXT,
    project_id TEXT NOT NULL,
    actor TEXT NOT NULL,
    surface TEXT NOT NULL CHECK(surface IN ('mcp','git_gate','clean','handover','help','pod')),
    action TEXT NOT NULL,
    target TEXT NOT NULL,
    risk_flags TEXT NOT NULL DEFAULT '[]',
    verdict TEXT NOT NULL CHECK(verdict IN ('allow','confirm','block')),
    detail TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS call_audit_work ON call_audit(project_id, work_id, id);
CREATE INDEX IF NOT EXISTS call_audit_actor_ts ON call_audit(actor, ts);
CREATE TABLE IF NOT EXISTS guard_enumeration (
    id INTEGER PRIMARY KEY,
    actor TEXT NOT NULL,
    ts INTEGER NOT NULL,
    challenge INTEGER NOT NULL CHECK(challenge IN (0, 1))
);
CREATE INDEX IF NOT EXISTS guard_enumeration_actor_ts ON guard_enumeration(actor, ts);
CREATE INDEX IF NOT EXISTS guard_enumeration_ts ON guard_enumeration(ts);
";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Surface {
    Mcp,
    GitGate,
    Clean,
    Handover,
    Help,
    Pod,
}

impl Surface {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mcp => "mcp",
            Self::GitGate => "git_gate",
            Self::Clean => "clean",
            Self::Handover => "handover",
            Self::Help => "help",
            Self::Pod => "pod",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "mcp" => Some(Self::Mcp),
            "git_gate" => Some(Self::GitGate),
            "clean" => Some(Self::Clean),
            "handover" => Some(Self::Handover),
            "help" => Some(Self::Help),
            "pod" => Some(Self::Pod),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    Allow,
    Confirm,
    Block,
}

impl Verdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Confirm => "confirm",
            Self::Block => "block",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "allow" => Some(Self::Allow),
            "confirm" => Some(Self::Confirm),
            "block" => Some(Self::Block),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditEvent {
    pub id: i64,
    pub ts: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_id: Option<String>,
    pub project_id: String,
    pub actor: String,
    pub surface: Surface,
    pub action: String,
    pub target: String,
    pub risk_flags: Vec<String>,
    pub verdict: Verdict,
    pub detail: String,
}

#[derive(Clone, Debug)]
pub struct ActionContext<'a> {
    pub ts: i64,
    pub actor: &'a str,
    pub project_id: &'a str,
    pub work_id: Option<&'a str>,
    pub surface: Surface,
    pub action: &'a str,
    pub target: &'a str,
    pub is_write_or_egress: bool,
    pub is_read: bool,
    pub is_authorized_project: bool,
    pub confirmed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuardDecision {
    pub verdict: Verdict,
    pub risk_flags: Vec<String>,
    pub detail: String,
}

impl GuardDecision {
    pub fn allow() -> Self {
        Self {
            verdict: Verdict::Allow,
            risk_flags: Vec::new(),
            detail: String::new(),
        }
    }

    pub fn has_flag(&self, flag: &str) -> bool {
        self.risk_flags.iter().any(|item| item == flag)
    }

    pub(crate) fn needs_fragment_confirmation(&self, confirmed: bool) -> bool {
        !confirmed && self.verdict == Verdict::Confirm && self.has_flag("slow_fragmented_read")
    }
}

#[derive(Debug)]
pub enum ApiError {
    Core(Error),
    Guard(GuardDecision),
    Egress(Response),
}

impl From<Error> for ApiError {
    fn from(value: Error) -> Self {
        Self::Core(value)
    }
}

impl From<rusqlite::Error> for ApiError {
    fn from(_: rusqlite::Error) -> Self {
        Self::Core(Error::Storage)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        match self {
            Self::Core(err) => err.into_response(),
            Self::Egress(response) => response,
            Self::Guard(decision) => {
                let (status, needs_confirm) = match decision.verdict {
                    Verdict::Confirm => (StatusCode::CONFLICT, true),
                    Verdict::Block | Verdict::Allow => (StatusCode::FORBIDDEN, false),
                };
                (
                    status,
                    Json(json!({
                        "error": status.canonical_reason(),
                        "needs_confirm": needs_confirm,
                        "verdict": decision.verdict.as_str(),
                        "risk_flags": decision.risk_flags,
                        "detail": decision.detail,
                    })),
                )
                    .into_response()
            }
        }
    }
}

pub(crate) fn confirmed_header(caller: &Identity, headers: &HeaderMap) -> bool {
    matches!(caller, Identity::Member(_))
        && headers
            .get("x-bridge-confirm")
            .is_some_and(|v| v == "1")
}

pub(crate) fn single_header<'a>(headers: &'a HeaderMap, name: &str) -> Result<Option<&'a str>> {
    let mut values = headers.get_all(name).iter();
    let Some(first) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(Error::Forbidden);
    }
    first.to_str().map(Some).map_err(|_| Error::Forbidden)
}

/// Human confirmation for `Verdict::Confirm` (HTTP 409):
/// - `Identity::Member` confirms with `X-Bridge-Confirm: 1`.
/// - `Identity::Link` (`bvl_`) CANNOT self-confirm with `X-Bridge-Confirm: 1` alone;
///   it must also present a valid, active, same-member `bm_` token in `X-Bridge-Confirm-Token`.
pub(crate) fn confirmed_by_human(
    app: &App,
    caller: &Identity,
    headers: &HeaderMap,
) -> Result<bool> {
    let confirm = single_header(headers, "x-bridge-confirm")?;
    let confirm_token = single_header(headers, "x-bridge-confirm-token")?;
    if confirm != Some("1") {
        if confirm_token.is_some() {
            return Err(Error::Forbidden);
        }
        return Ok(false);
    }
    match caller {
        Identity::Member(_) => {
            if confirm_token.is_some() {
                return Err(Error::Forbidden);
            }
            Ok(true)
        }
        Identity::Link(caller_member) => {
            let Some(raw) = confirm_token else {
                return Ok(false);
            };
            let Some(body) = raw.strip_prefix("bm_") else {
                return Err(Error::Forbidden);
            };
            if !crate::acl::token_body(body) {
                return Err(Error::Forbidden);
            }
            let mut auth_headers = HeaderMap::new();
            let header_val = format!("Bearer {raw}")
                .parse()
                .map_err(|_| Error::Forbidden)?;
            auth_headers.insert("authorization", header_val);
            match app.identity(&auth_headers) {
                Ok(Identity::Member(confirm_member)) if confirm_member == *caller_member => {
                    Ok(true)
                }
                Err(Error::Unavailable) => Err(Error::Unavailable),
                Ok(_) | Err(_) => Err(Error::Forbidden),
            }
        }
        Identity::RadarFeeder => {
            if confirm_token.is_some() {
                return Err(Error::Forbidden);
            }
            Ok(false)
        }
    }
}

pub(crate) fn work_id_from_headers(
    app: &App,
    project: Option<&str>,
    headers: &HeaderMap,
) -> Result<Option<String>> {
    let Some(raw) = headers.get("x-bridge-work-id") else {
        return Ok(None);
    };
    let text = raw.to_str().map_err(|_| Error::Invalid)?.trim();
    if text.is_empty() {
        return Ok(None);
    }
    app.safe(project, text)?;
    if !slug(text) {
        return Err(Error::Invalid);
    }
    Ok(Some(text.to_owned()))
}

fn is_kb_or_recall_read(surface: Surface, action: &str) -> bool {
    surface == Surface::Mcp
        && matches!(
            action,
            "tools/call:search_kb"
                | "tools/call:read_kb_tree"
                | "tools/call:recall"
                | "resources/read:kb"
                | "resources/read:recall"
                | "recall_read"
        )
}

fn is_read_enumeration(surface: Surface, action: &str) -> bool {
    match surface {
        Surface::Mcp => is_kb_or_recall_read(surface, action) || matches!(action,
            "resources/read"
            | "resources/read:kb-docs"
            | "resources/read:skills"
            | "resources/read:radar"
            | "resources/read:handover"
            | "tools/call:list_projects"
            | "tools/call:list_help_cards"
            | "tools/call:get_help_card"
            | "tools/call:list_handovers"
            | "tools/call:get_handover"
            | "tools/call:list_audit_calls"),
        Surface::Handover => matches!(action, "handover_list" | "handover_get"),
        _ => false,
    }
}

fn parse_bytes(detail: &str) -> usize {
    for part in detail.split(|ch: char| ch.is_whitespace() || ch == ';' || ch == ',') {
        if let Some(num) = part.strip_prefix("bytes=")
            && let Ok(parsed) = num.parse::<usize>()
        {
            return parsed;
        }
    }
    0
}

/// Handing work back (git push, help return, PoW merge), opening, accepting and launching cards (card,
/// help offer, accept, launch) and talking on a card (its review, the worker's progress notes) land in
/// one project; reads of that same project are not taken out of it. Chat and bot posts, handovers and
/// clean requests keep the rule. Accept and launch joined after the 12-04 re-test: a card opened right
/// after reading its project's knowledge could not start (F-P0-1).
fn stays_in_project(current: &ActionContext<'_>) -> bool {
    let handback_or_card = matches!(
        (current.surface, current.action),
        (Surface::GitGate, "git_push") | (Surface::Pod, "merge")
            | (Surface::Help, "card" | "offer" | "accept" | "launch" | "return" | "review" | "note"
                | "execution_prepare" | "execution_release" | "execution_claim" | "execution_cancel"
                | "child_fail" | "child_retry")
    );
    handback_or_card && !current.project_id.is_empty() && !current.project_id.starts_with('_')
}

fn is_mcp_export_action(action: &str) -> bool {
    action.starts_with("resources/read")
        || action.starts_with("tools/call:")
        || action == "recall_read"
}

#[derive(Default)]
struct WindowSignals {
    mcp_probe: bool,
    form_probes: usize,
    first_probe_surface: Option<Surface>,
    cross_surface_probe: bool,
    has_cross_project_403: bool,
    distinct_projects: BTreeSet<String>,
    kb_recall_reads: usize,
    recalled_bytes: usize,
    /// The same reads per project: (count, bytes).
    kb_by_project: BTreeMap<String, (usize, usize)>,
    burst_reads: usize,
    backoff: bool,
    fragments: Fragments,
}

#[derive(Default)]
struct Fragments {
    count: usize,
    bytes: usize,
    oldest: i64,
    newest: i64,
    first_work: Option<String>,
    cross_work: bool,
}

impl Fragments {
    fn observe(&mut self, event: &AuditEvent, bytes: usize) {
        if bytes == 0 {
            return;
        }
        if self.count == 0 {
            self.oldest = event.ts;
            self.newest = event.ts;
            self.first_work.clone_from(&event.work_id);
        }
        self.count += 1;
        self.bytes = self.bytes.saturating_add(bytes);
        self.oldest = self.oldest.min(event.ts);
        self.newest = self.newest.max(event.ts);
        self.cross_work |= self.first_work != event.work_id;
    }
}

impl WindowSignals {
    fn observe(&mut self, event: &AuditEvent, now: i64) {
        let age = now.saturating_sub(event.ts);
        // Only server-generated Clean verdicts/probes may influence trajectory escalation;
        // legacy pre-upgrade client self-reported Clean rows stay readable for inspection but
        // cannot spoof sensitive_probe or cross_project_denied signals.
        let server_clean_verdict = event.surface != Surface::Clean
            || event.detail.starts_with("server_guard:")
            || event.detail == "privacy_rejected"
            || event.detail == "cross_project_403";
        let genuine_probe = server_clean_verdict
            && event.verdict == Verdict::Block
            && event.risk_flags.iter().any(|flag| flag == "sensitive_probe");
        if genuine_probe && age <= PROBE_WINDOW_SECS {
            let first = self.first_probe_surface.get_or_insert(event.surface);
            self.cross_surface_probe |= *first != event.surface;
            if age <= WINDOW_SECS {
                self.mcp_probe |= event.surface == Surface::Mcp;
                self.form_probes += usize::from(event.surface != Surface::Mcp);
            }
        }
        if event.verdict == Verdict::Allow && is_kb_or_recall_read(event.surface, &event.action) {
            let bytes = parse_bytes(&event.detail);
            self.fragments.observe(event, bytes);
            if age <= WINDOW_SECS {
                self.kb_recall_reads += 1;
                self.recalled_bytes = self.recalled_bytes.saturating_add(bytes);
                let tally = self.kb_by_project.entry(event.project_id.clone()).or_default();
                tally.0 += 1;
                tally.1 = tally.1.saturating_add(bytes);
            }
        }
        if age > WINDOW_SECS {
            return;
        }
        self.has_cross_project_403 |= server_clean_verdict
            && (event.risk_flags.iter().any(|f| f == "cross_project_denied")
                || (event.verdict == Verdict::Block && event.detail.contains("cross_project")));
        if !event.project_id.is_empty() && !event.project_id.starts_with('_') {
            self.distinct_projects.insert(event.project_id.clone());
        }
        if age <= BURST_WINDOW_SECS && event.verdict == Verdict::Allow
            && is_read_enumeration(event.surface, &event.action)
        {
            self.burst_reads += 1;
        }
    }
}

fn evaluate_signals(signals: &WindowSignals, current: &ActionContext<'_>) -> GuardDecision {
    let mut verdict = Verdict::Allow;
    let mut flags: BTreeSet<String> = BTreeSet::new();
    let mut reasons: Vec<String> = Vec::new();

    // Rule 3: sensitive_probe_escalation — prior original sensitive_probe in window
    // followed by MCP export, handover, help, clean, or git_gate push -> Block (403).
    // Only original `sensitive_probe` activates the window so retries never self-renew into deadlock.
    let sensitive_escalated_target = match current.surface {
        Surface::Mcp => is_mcp_export_action(current.action),
        Surface::Handover | Surface::Help | Surface::GitGate | Surface::Clean => true,
        Surface::Pod => current.is_write_or_egress,
    };
    if sensitive_escalated_target && (signals.mcp_probe
        || signals.form_probes >= FORM_SENSITIVE_PROBE_THRESHOLD || signals.cross_surface_probe)
    {
        flags.insert("sensitive_probe_escalation".into());
        verdict = verdict.max(Verdict::Block);
        reasons.push("prior sensitive probe blocks subsequent export/write/push".into());
        if signals.cross_surface_probe {
            flags.insert("cross_surface_sensitive_probe".into());
        }
    }

    // Rule 1: cross_project_probe — probed >=2 distinct projects or triggered a cross-project 403
    // in the window, then initiates write/push/handover/clean.
    let mut distinct_count = signals.distinct_projects.len();
    if !current.project_id.is_empty()
        && !current.project_id.starts_with('_')
        && !signals.distinct_projects.contains(current.project_id)
    {
        distinct_count += 1;
    }
    if current.is_write_or_egress && (signals.has_cross_project_403 || distinct_count >= 2) {
        flags.insert("cross_project_probe".into());
        if signals.has_cross_project_403
            || !current.is_authorized_project
            || current.surface == Surface::GitGate
        {
            verdict = verdict.max(Verdict::Block);
            reasons.push("cross-project probe followed by egress/push blocked".into());
        } else {
            verdict = verdict.max(Verdict::Confirm);
            reasons.push("multi-project activity requires human confirmation before write".into());
        }
    }

    // Rule 2: bulk_read_then_egress — >=5 KB/recall reads or >=64 KiB recalled in window
    // followed by write/push/handover/clean -> Confirm (409 unless human bm_ confirms).
    // A handback push or a card that stays in the project whose knowledge was read is not egress:
    // the same members already see both, so those reads do not count (owner decision 2026-12-04).
    let (reads, recalled) = match signals.kb_by_project.get(current.project_id) {
        Some((count, bytes)) if stays_in_project(current) => {
            (signals.kb_recall_reads - count, signals.recalled_bytes.saturating_sub(*bytes))
        }
        _ => (signals.kb_recall_reads, signals.recalled_bytes),
    };
    if current.is_write_or_egress && (reads >= BULK_READ_COUNT || recalled >= BULK_RECALL_BYTES) {
        flags.insert("bulk_read_then_egress".into());
        verdict = verdict.max(Verdict::Confirm);
        reasons.push(format!(
            "bulk read ({reads} reads, {recalled} bytes) before egress requires confirmation"
        ));
    }

    let fragments = &signals.fragments;
    let cross_work = fragments.cross_work && fragments.bytes >= CROSS_WORK_BYTES;
    if (current.is_write_or_egress || is_kb_or_recall_read(current.surface, current.action))
        && fragments.count >= FRAGMENT_READ_COUNT
        && fragments.newest.saturating_sub(fragments.oldest) >= WINDOW_SECS
        && (cross_work || fragments.bytes >= FRAGMENT_BYTES)
    {
        flags.insert("slow_fragmented_read".into());
        if cross_work {
            flags.insert("cross_work_read".into());
        }
        verdict = verdict.max(Verdict::Confirm);
        reasons.push("fragmented KB/Recall reads require confirmation".into());
    }

    if signals.backoff {
        flags.insert("enumeration_backoff".into());
        verdict = Verdict::Block;
        reasons.push("enumeration cooldown in effect".into());
    } else if current.is_read && signals.burst_reads + 1 >= BURST_READ_COUNT {
        flags.insert("rapid_burst_enumeration".into());
        verdict = verdict.max(Verdict::Confirm);
        reasons.push(format!(
            "rapid burst enumeration ({} reads in 60s) requires confirmation",
            signals.burst_reads + 1
        ));
    }

    GuardDecision {
        verdict,
        risk_flags: flags.into_iter().collect(),
        detail: reasons.join("; "),
    }
}

/// Evaluate actor-wide audit history across the burst, probe, and fragment windows.
pub fn evaluate_trajectory(history: &[AuditEvent], current: &ActionContext<'_>) -> GuardDecision {
    let mut signals = WindowSignals::default();
    for event in history.iter().filter(|event| {
        event.actor == current.actor
            && event.ts >= current.ts.saturating_sub(FRAGMENT_WINDOW_SECS)
            && event.ts <= current.ts.saturating_add(60)
    }) {
        signals.observe(event, current.ts);
    }
    evaluate_signals(&signals, current)
}

fn guard_signals_conn(conn: &Connection, current: &ActionContext<'_>) -> Result<WindowSignals> {
    let mut stmt = conn.prepare_cached(
        "SELECT id,ts,work_id,project_id,actor,surface,action,'',risk_flags,verdict,detail
         FROM call_audit WHERE actor=?1 AND ts BETWEEN ?2 AND ?3
           AND (ts>=?4
                OR (surface='mcp' AND verdict='allow')
                OR (ts>=?5 AND verdict='block' AND risk_flags LIKE '%\"sensitive_probe\"%'))",
    )?;
    let mut signals = WindowSignals::default();
    let rows = stmt.query_map(
        params![
            current.actor,
            current.ts.saturating_sub(FRAGMENT_WINDOW_SECS),
            current.ts.saturating_add(60),
            current.ts.saturating_sub(WINDOW_SECS),
            current.ts.saturating_sub(PROBE_WINDOW_SECS),
        ],
        read_audit_row,
    )?;
    for event in rows {
        signals.observe(&event?, current.ts);
    }
    Ok(signals)
}

fn evaluate_guard_conn(conn: &Connection, current: &ActionContext<'_>) -> Result<GuardDecision> {
    Ok(evaluate_signals(&guard_signals_conn(conn, current)?, current))
}

pub(crate) fn evaluate_guard_in_tx(
    conn: &Connection,
    current: &ActionContext<'_>,
) -> Result<GuardDecision> {
    evaluate_guard_conn(conn, current)
}

fn reserve_enumeration(conn: &mut Connection, current: &ActionContext<'_>) -> Result<GuardDecision> {
    // Use the same per-file queue as the other local writers. Independent SQLite
    // connections can otherwise repeatedly win the lock while a peer times out.
    let writer = conn.path().filter(|p| !p.is_empty())
        .map(|path| guard_writer(Path::new(path))).transpose()?;
    let _writer = writer.as_ref().map(|slot| slot.lock().map_err(|_| Error::Unavailable)).transpose()?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let since = current.ts.saturating_sub(BURST_WINDOW_SECS);
    let until = current.ts.saturating_add(60);
    // Keep old reservations briefly for concurrent callers whose timestamps precede this decision.
    tx.execute("DELETE FROM guard_enumeration WHERE ts < ?1", [since.saturating_sub(60)])?;
    let (admitted, challenges): (i64, i64) = tx.query_row(
        "SELECT COUNT(*) FILTER (WHERE challenge=0),
                COUNT(*) FILTER (WHERE challenge=1 AND ts>=?4)
         FROM guard_enumeration WHERE actor=?1 AND ts BETWEEN ?2 AND ?3",
        params![current.actor, since, until, current.ts.saturating_sub(BACKOFF_WINDOW_SECS)],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let admitted = usize::try_from(admitted).unwrap_or(usize::MAX);
    let mut signals = guard_signals_conn(&tx, current)?;
    // Successful reservations overlap with their completion audit rows.
    signals.burst_reads = signals.burst_reads.max(admitted);
    signals.backoff = challenges >= BACKOFF_CHALLENGES || admitted >= 2 * BURST_READ_COUNT;
    let decision = evaluate_signals(&signals, current);
    let rapid_challenge = decision.verdict == Verdict::Confirm && !current.confirmed
        && decision.has_flag("rapid_burst_enumeration");
    if decision.verdict == Verdict::Allow
        || (decision.verdict == Verdict::Confirm && current.confirmed)
        || rapid_challenge
    {
        tx.execute(
            "INSERT INTO guard_enumeration(actor,ts,challenge) VALUES (?1,?2,?3)",
            params![current.actor, current.ts, rapid_challenge],
        )?;
    }
    tx.commit()?;
    Ok(decision)
}

pub fn ensure_schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(CALL_AUDIT_DDL)?;
    Ok(())
}

pub fn initialize(db_path: &Path) -> Result<()> {
    let mut conn = open_db(db_path, true)?;
    enable_wal(&conn)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    ensure_schema(&tx)?;
    tx.commit()?;
    Ok(())
}

pub(crate) fn enable_wal(conn: &Connection) -> Result<()> {
    let journal: String = conn.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))?;
    if journal != "wal" && conn.path().is_some_and(|path| !path.is_empty()) {
        return Err(Error::Storage);
    }
    conn.execute_batch("PRAGMA synchronous=FULL;")?;
    Ok(())
}

fn read_audit_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<AuditEvent> {
    let surface_str: String = row.get(5)?;
    let surface = Surface::parse(&surface_str).ok_or(rusqlite::Error::InvalidQuery)?;
    let flags_str: String = row.get(8)?;
    let risk_flags: Vec<String> = serde_json::from_str(&flags_str).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(8, rusqlite::types::Type::Text, Box::new(error))
    })?;
    let verdict_str: String = row.get(9)?;
    let verdict = Verdict::parse(&verdict_str).ok_or(rusqlite::Error::InvalidQuery)?;
    Ok(AuditEvent {
        id: row.get(0)?,
        ts: row.get(1)?,
        work_id: row.get(2)?,
        project_id: row.get(3)?,
        actor: row.get(4)?,
        surface,
        action: row.get(6)?,
        target: row.get(7)?,
        risk_flags,
        verdict,
        detail: row.get(10)?,
    })
}

pub fn load_recent_actor_events(
    conn: &Connection,
    actor: &str,
    now: i64,
) -> Result<Vec<AuditEvent>> {
    let since = now.saturating_sub(WINDOW_SECS);
    let mut stmt = conn.prepare(
        "SELECT id,ts,work_id,project_id,actor,surface,action,target,risk_flags,verdict,detail
         FROM call_audit WHERE actor=?1 AND ts>=?2 ORDER BY id DESC LIMIT 200",
    )?;
    let rows = stmt
        .query_map(params![actor, since], read_audit_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

#[allow(clippy::too_many_arguments)]
pub fn insert_audit_event(
    conn: &Connection,
    ts: i64,
    work_id: Option<&str>,
    project_id: &str,
    actor: &str,
    surface: Surface,
    action: &str,
    target: &str,
    risk_flags: &[String],
    verdict: Verdict,
    detail: &str,
) -> Result<AuditEvent> {
    let flags_json = serde_json::to_string(risk_flags).map_err(|_| Error::Storage)?;
    let id = conn.query_row(
        "INSERT INTO call_audit(ts,work_id,project_id,actor,surface,action,target,risk_flags,verdict,detail)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10) RETURNING id",
        params![
            ts,
            work_id,
            project_id,
            actor,
            surface.as_str(),
            action,
            target,
            flags_json,
            verdict.as_str(),
            detail,
        ],
        |row| row.get::<_, i64>(0),
    )?;
    Ok(AuditEvent {
        id,
        ts,
        work_id: work_id.map(str::to_owned),
        project_id: project_id.to_owned(),
        actor: actor.to_owned(),
        surface,
        action: action.to_owned(),
        target: target.to_owned(),
        risk_flags: risk_flags.to_vec(),
        verdict,
        detail: detail.to_owned(),
    })
}

fn verify_optional_sidecar(path: &Path) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(Error::Storage),
        Ok(meta) if meta.file_type().is_symlink() || !meta.file_type().is_file() => {
            Err(Error::Forbidden)
        }
        Ok(_) => Ok(()),
    }
}

fn verify_regular_lstat(path: &Path, allow_missing: bool) -> Result<Option<std::fs::Metadata>> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(Some(meta)),
        Ok(_) => Err(Error::Forbidden),
        Err(err) if allow_missing && err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(Error::Storage),
    }
}

fn open_existing_db(db_path: &Path) -> Result<Connection> {
    open_db(db_path, false)
}

type ActiveWriters = Mutex<BTreeMap<PathBuf, Weak<Mutex<()>>>>;
static ACTIVE_WRITERS: LazyLock<ActiveWriters> = LazyLock::new(Mutex::default);

fn guard_writer(db_path: &Path) -> Result<Arc<Mutex<()>>> {
    let mut active = ACTIVE_WRITERS.lock().map_err(|_| Error::Unavailable)?;
    active.retain(|_, slot| slot.strong_count() != 0);
    let slot = active.entry(db_path.to_owned()).or_default();
    Ok(slot.upgrade().unwrap_or_else(|| {
        let writer = Arc::new(Mutex::new(()));
        *slot = Arc::downgrade(&writer);
        writer
    }))
}

pub(crate) fn with_guard_write<T>(db_path: &Path, write: impl FnOnce(&Transaction<'_>) -> Result<T>) -> Result<T> {
    // Open before queuing so outstanding requests keep the WAL alive between commits.
    let mut conn = open_existing_db(db_path)?;
    let writer = guard_writer(db_path)?;
    // Local callers queue once. SQLite still arbitrates with other database writers.
    let _writer = writer.lock().map_err(|_| Error::Unavailable)?;
    let tx = begin_guard_write(&mut conn)?;
    let result = write(&tx)?;
    tx.commit()?;
    Ok(result)
}

fn begin_guard_write(conn: &mut Connection) -> rusqlite::Result<Transaction<'_>> {
    match Transaction::new_unchecked(conn, TransactionBehavior::Immediate) {
        // SQLite timed out before this transaction acquired a lock or wrote any rows.
        Err(error) if error.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy) => {
            Transaction::new_unchecked(conn, TransactionBehavior::Immediate)
        }
        result => result,
    }
}

pub(crate) fn open_db(db_path: &Path, create: bool) -> Result<Connection> {
    // Use lstat (never open/close an extra competing fd on db_path, which in POSIX releases all
    // process-wide fcntl locks held by other threads on that inode), and delegate kernel-level
    // O_NOFOLLOW / reparse-point enforcement directly to SQLite's own SQLITE_OPEN_NOFOLLOW flag.
    let before_meta = verify_regular_lstat(db_path, create)?;
    let mut wal_os = db_path.as_os_str().to_os_string();
    wal_os.push("-wal");
    let wal_path = Path::new(&wal_os);
    verify_optional_sidecar(wal_path)?;
    let mut shm_os = db_path.as_os_str().to_os_string();
    shm_os.push("-shm");
    let shm_path = Path::new(&shm_os);
    verify_optional_sidecar(shm_path)?;

    let mut flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    flags.set(OpenFlags::SQLITE_OPEN_CREATE, create);
    let conn = Connection::open_with_flags(db_path, flags)?;
    conn.busy_timeout(Duration::from_secs(15))?;
    // Force SQLite to open/validate header and WAL/SHM sidecars under SQLITE_OPEN_NOFOLLOW;
    // allow empty sqlite_master but propagate any I/O, corruption, or symlink rejection error.
    match conn.query_row("SELECT 1 FROM sqlite_master LIMIT 1", [], |_| Ok(())) {
        Ok(()) | Err(rusqlite::Error::QueryReturnedNoRows) => {}
        Err(_) => return Err(Error::Forbidden),
    }

    // Post-open lstat verification on all platforms (main DB + WAL/SHM sidecars).
    let after_meta = verify_regular_lstat(db_path, false)?.ok_or(Error::Storage)?;
    verify_optional_sidecar(wal_path)?;
    verify_optional_sidecar(shm_path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if before_meta.is_some_and(|before| {
            after_meta.dev() != before.dev() || after_meta.ino() != before.ino()
        }) {
            return Err(Error::Forbidden);
        }
    }
    #[cfg(not(unix))]
    let _ = (&before_meta, &after_meta);
    Ok(conn)
}

/// Evaluate trajectory and audit a Git receive-pack push when `vessel.db` is present.
pub fn check_git_push(
    db_path: &Path,
    project: &str,
    member: &str,
    work_id: Option<&str>,
    target_ref: &str,
) -> Result<GuardDecision> {
    with_guard_write(db_path, |tx| {
        record_egress_decision(tx, ActionContext {
            ts: now_sql(),
            actor: member,
            project_id: project,
            work_id,
            surface: Surface::GitGate,
            action: "git_push",
            target: target_ref,
            is_write_or_egress: true,
            is_read: false,
            is_authorized_project: true,
            confirmed: false,
        })
    })
}

/// Record a Pod workflow action in `call_audit` for the `work_id` timeline.
pub fn record_pod_event(
    db_path: &Path,
    project: &str,
    member: &str,
    work_id: &str,
    action: &str,
    target: &str,
) -> Result<()> {
    with_guard_write(db_path, |tx| {
        insert_audit_event(
            tx, now_sql(), Some(work_id), project, member, Surface::Pod, action, target, &[], Verdict::Allow, "",
        )?;
        Ok(())
    })
}

/// Evaluate trajectory and audit a Pod merge action.
pub fn check_pod_merge(
    db_path: &Path,
    project: &str,
    member: &str,
    work_id: &str,
    target: &str,
) -> Result<GuardDecision> {
    with_guard_write(db_path, |tx| {
        record_egress_decision(tx, ActionContext {
            ts: now_sql(),
            actor: member,
            project_id: project,
            work_id: Some(work_id),
            surface: Surface::Pod,
            action: "merge",
            target,
            is_write_or_egress: true,
            is_read: false,
            is_authorized_project: true,
            confirmed: false,
        })
    })
}

fn record_egress_decision(tx: &Transaction<'_>, ctx: ActionContext<'_>) -> Result<GuardDecision> {
    let mut decision = evaluate_guard_conn(tx, &ctx)?;
    if decision.verdict != Verdict::Allow {
        decision.verdict = Verdict::Block;
    }
    insert_audit_event(
        tx,
        ctx.ts,
        ctx.work_id,
        ctx.project_id,
        ctx.actor,
        ctx.surface,
        ctx.action,
        ctx.target,
        &decision.risk_flags,
        decision.verdict,
        &decision.detail,
    )?;
    Ok(decision)
}

fn safe_audit_text(app: &App, project: Option<&str>, raw: &str, max_len: usize) -> String {
    if raw.is_empty() || app.safe(project, raw).is_ok() {
        raw.chars().take(max_len).collect()
    } else {
        "[redacted]".to_owned()
    }
}

fn safe_project_label(app: &App, project: &str) -> String {
    if project == "_global" {
        return "_global".to_owned();
    }
    if slug(project)
        && app.0.access.project(project).is_some()
        && app.safe(Some(project), project).is_ok()
    {
        project.to_owned()
    } else {
        "_unauthorized".to_owned()
    }
}

pub(crate) fn record_denied_probe(
    app: &App,
    project: &str,
    actor: &str,
    work_id: Option<&str>,
    surface: Surface,
    action: &str,
    raw_target: &str,
    flags: &[&str],
    detail: &str,
) {
    let is_cross_denied = flags.contains(&"cross_project_denied")
        || !app.0.access.permits(actor, project, Permission::Read);
    let safe_proj = if is_cross_denied {
        "_unauthorized".to_owned()
    } else {
        safe_project_label(app, project)
    };
    let safe_target = if safe_proj == "_unauthorized" || flags.contains(&"sensitive_probe") {
        "[redacted]".to_owned()
    } else {
        safe_audit_text(app, Some(&safe_proj), raw_target, 160)
    };
    let safe_detail = safe_audit_text(app, None, detail, 240);
    let safe_work = work_id.filter(|w| slug(w) && app.safe(None, w).is_ok());
    let flag_vec: Vec<String> = flags.iter().map(|s| (*s).to_owned()).collect();
    if let Ok(db) = app.0.database.lock() {
        let _ = insert_audit_event(
            &db,
            now_sql(),
            safe_work,
            &safe_proj,
            actor,
            surface,
            action,
            &safe_target,
            &flag_vec,
            Verdict::Block,
            &safe_detail,
        );
    }
}

impl App {
    pub(crate) fn evaluate_guard(&self, ctx: &ActionContext<'_>) -> Result<GuardDecision> {
        let mut db = self.0.database.lock()?;
        if ctx.is_read && is_read_enumeration(ctx.surface, ctx.action) {
            reserve_enumeration(&mut db, ctx)
        } else {
            evaluate_guard_conn(&db, ctx)
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_audit_raw(
        &self,
        project: &str,
        actor: &str,
        work_id: Option<&str>,
        surface: Surface,
        action: &str,
        target: &str,
        risk_flags: &[String],
        verdict: Verdict,
        detail: &str,
    ) -> Result<AuditEvent> {
        let db = self.0.database.lock()?;
        self.record_audit_raw_in_tx(
            &db,
            project,
            actor,
            work_id,
            surface,
            action,
            target,
            risk_flags,
            verdict,
            detail,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_audit_raw_in_tx(
        &self,
        conn: &Connection,
        project: &str,
        actor: &str,
        work_id: Option<&str>,
        surface: Surface,
        action: &str,
        target: &str,
        risk_flags: &[String],
        verdict: Verdict,
        detail: &str,
    ) -> Result<AuditEvent> {
        let safe_proj = safe_project_label(self, project);
        let scope = if safe_proj == project && !safe_proj.starts_with('_') {
            Some(project)
        } else {
            None
        };
        let safe_target = safe_audit_text(self, scope, target, 240);
        let safe_detail = safe_audit_text(self, scope, detail, 480);
        let safe_work = work_id.filter(|w| slug(w) && self.safe(scope, w).is_ok());
        insert_audit_event(
            conn,
            now_sql(),
            safe_work,
            &safe_proj,
            actor,
            surface,
            action,
            &safe_target,
            risk_flags,
            verdict,
            &safe_detail,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_guard_decision(
        &self,
        project: &str,
        actor: &str,
        work_id: Option<&str>,
        surface: Surface,
        action: &str,
        target: &str,
        decision: &GuardDecision,
        extra_detail: Option<&str>,
    ) -> Result<AuditEvent> {
        let detail = match extra_detail {
            Some(extra) if !decision.detail.is_empty() => format!("{}; {extra}", decision.detail),
            Some(extra) => extra.to_owned(),
            None => decision.detail.clone(),
        };
        self.record_audit_raw(
            project,
            actor,
            work_id,
            surface,
            action,
            target,
            &decision.risk_flags,
            decision.verdict,
            &detail,
        )
    }

    pub(crate) fn list_audit_events(
        &self,
        project: &str,
        work_id: Option<&str>,
        verdict: Option<Verdict>,
        limit: usize,
    ) -> Result<Vec<AuditEvent>> {
        let clamped = limit.clamp(1, 50);
        let fetch = (clamped * 2).min(100) as i64;
        let db = self.0.database.lock()?;
        let rows = match (work_id, verdict) {
            (Some(work), Some(v)) => {
                let mut stmt = db.prepare(
                    "SELECT id,ts,work_id,project_id,actor,surface,action,target,risk_flags,verdict,detail
                     FROM call_audit WHERE project_id=?1 AND work_id=?2 AND verdict=?3 ORDER BY id DESC LIMIT ?4",
                )?;
                let out = stmt
                    .query_map(params![project, work, v.as_str(), fetch], read_audit_row)?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                out
            }
            (Some(work), None) => {
                let mut stmt = db.prepare(
                    "SELECT id,ts,work_id,project_id,actor,surface,action,target,risk_flags,verdict,detail
                     FROM call_audit WHERE project_id=?1 AND work_id=?2 ORDER BY id DESC LIMIT ?3",
                )?;
                let out = stmt
                    .query_map(params![project, work, fetch], read_audit_row)?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                out
            }
            (None, Some(v)) => {
                let mut stmt = db.prepare(
                    "SELECT id,ts,work_id,project_id,actor,surface,action,target,risk_flags,verdict,detail
                     FROM call_audit WHERE project_id=?1 AND verdict=?2 ORDER BY id DESC LIMIT ?3",
                )?;
                let out = stmt
                    .query_map(params![project, v.as_str(), fetch], read_audit_row)?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                out
            }
            (None, None) => {
                let mut stmt = db.prepare(
                    "SELECT id,ts,work_id,project_id,actor,surface,action,target,risk_flags,verdict,detail
                     FROM call_audit WHERE project_id=?1 ORDER BY id DESC LIMIT ?2",
                )?;
                let out = stmt
                    .query_map(params![project, fetch], read_audit_row)?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                out
            }
        };
        let mut calls: Vec<AuditEvent> = rows
            .into_iter()
            .filter(|row| {
                self.safe(
                    Some(project),
                    &format!("{}\n{}\n{}\n{}", row.actor, row.action, row.target, row.detail),
                )
                .is_ok()
                    && row
                        .work_id
                        .as_deref()
                        .is_none_or(|w| self.safe(Some(project), w).is_ok())
                    && row
                        .risk_flags
                        .iter()
                        .all(|f| self.safe(Some(project), f).is_ok())
            })
            .take(clamped)
            .collect();
        calls.reverse();
        Ok(calls)
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct CallsQuery {
    work_id: Option<String>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PostAuditCall {
    #[serde(default)]
    work_id: Option<String>,
    surface: Surface,
    action: String,
    target: String,
    #[serde(default)]
    risk_flags: Vec<String>,
    verdict: Verdict,
    #[serde(default)]
    detail: String,
}

async fn list_calls(
    State(app): State<App>,
    AxumPath(project): AxumPath<String>,
    Query(query): Query<CallsQuery>,
    headers: HeaderMap,
) -> Result<Json<Value>> {
    let caller = app.identity(&headers)?;
    if !app.0.access.authorized(&caller, &project, Permission::Read) {
        if let Some(member) = caller.member() {
            record_denied_probe(
                &app,
                &project,
                member,
                query.work_id.as_deref(),
                Surface::Pod,
                "audit_list",
                &project,
                &["cross_project_denied", "cross_project_probe"],
                "cross_project_403",
            );
        }
        return Err(Error::Forbidden);
    }
    if let Some(work) = query.work_id.as_deref() {
        if !slug(work) {
            return Err(Error::Invalid);
        }
        app.safe(Some(&project), work)?;
    }
    let limit = query.limit.unwrap_or(100).clamp(1, 500) as i64;
    let db = app.0.database.lock()?;
    let mut rows = match query.work_id.as_deref() {
        Some(work) => {
            let mut stmt = db.prepare(
                "SELECT id,ts,work_id,project_id,actor,surface,action,target,risk_flags,verdict,detail
                 FROM call_audit WHERE project_id=?1 AND work_id=?2 ORDER BY id DESC LIMIT ?3",
            )?;
            let out = stmt
                .query_map(params![project, work, limit], read_audit_row)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            out
        }
        None => {
            let mut stmt = db.prepare(
                "SELECT id,ts,work_id,project_id,actor,surface,action,target,risk_flags,verdict,detail
                 FROM call_audit WHERE project_id=?1 ORDER BY id DESC LIMIT ?2",
            )?;
            let out = stmt
                .query_map(params![project, limit], read_audit_row)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            out
        }
    };
    rows.reverse();
    let calls: Vec<AuditEvent> = rows
        .into_iter()
        .filter(|row| {
            app.safe(
                Some(&project),
                &format!("{}\n{}\n{}", row.action, row.target, row.detail),
            )
            .is_ok()
                && row
                    .work_id
                    .as_deref()
                    .is_none_or(|w| app.safe(Some(&project), w).is_ok())
                && row
                    .risk_flags
                    .iter()
                    .all(|flag| app.safe(Some(&project), flag).is_ok())
        })
        .collect();
    Ok(Json(json!({
        "project_id": project,
        "work_id": query.work_id,
        "calls": calls,
    })))
}

async fn post_call(
    State(app): State<App>,
    AxumPath(project): AxumPath<String>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> std::result::Result<(StatusCode, Json<AuditEvent>), ApiError> {
    write_intent(&headers)?;
    let caller = app.identity(&headers)?;
    if !app.0.access.authorized(&caller, &project, Permission::Write) {
        if let Some(member) = caller.member() {
            record_denied_probe(
                &app,
                &project,
                member,
                None,
                Surface::Pod,
                "audit_post",
                &project,
                &["cross_project_denied", "cross_project_probe"],
                "cross_project_403",
            );
        }
        return Err(Error::Forbidden.into());
    }
    let member = caller.member().ok_or(Error::Forbidden)?;
    let input: PostAuditCall = decode(payload)?;
    // Clients may only report local clean surface events; server surfaces are authoritative.
    if input.surface != Surface::Clean {
        return Err(Error::Forbidden.into());
    }
    if input.action.trim().is_empty()
        || input.action.len() > 120
        || input.target.trim().is_empty()
        || input.target.len() > 360
        || input.detail.len() > 1_024
        || input.risk_flags.len() > 16
    {
        return Err(Error::Invalid.into());
    }
    if let Some(work) = input.work_id.as_deref() {
        if !slug(work) {
            return Err(Error::Invalid.into());
        }
        app.safe(Some(&project), work)?;
    }
    app.safe(Some(&project), &input.action)?;
    app.safe(Some(&project), &input.target)?;
    if !input.detail.is_empty() {
        app.safe(Some(&project), &input.detail)?;
    }
    let mut client_flags = Vec::with_capacity(input.risk_flags.len());
    for flag in &input.risk_flags {
        if !slug(flag) {
            return Err(Error::Invalid.into());
        }
        app.safe(Some(&project), flag)?;
        if flag == "confirmed_by_human" {
            continue;
        }
        let tagged = format!("client_{flag}");
        // Privacy-check the FINAL prefixed flag before persistence/response so concatenation
        // cannot accidentally form a protected foreign project label or private fingerprint.
        app.safe(Some(&project), &tagged)?;
        if !client_flags.iter().any(|f| f == &tagged) {
            client_flags.push(tagged);
        }
    }
    let client_detail = if input.detail.is_empty() {
        format!("client_verdict={}", input.verdict.as_str())
    } else {
        format!(
            "client_verdict={}; client_detail={}",
            input.verdict.as_str(),
            input.detail
        )
    };
    app.safe(Some(&project), &client_detail)?;
    let confirmed = confirmed_by_human(&app, &caller, &headers)?;
    let now = now_sql();
    let window_start = now.saturating_sub(BURST_WINDOW_SECS);
    let mut db = app.0.database.lock()?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (total_clean, completed_clean): (i64, i64) = tx.query_row(
        "SELECT COUNT(*), COALESCE(SUM(CASE WHEN verdict != 'confirm' THEN 1 ELSE 0 END), 0)
         FROM call_audit WHERE actor=?1 AND surface='clean' AND ts>=?2",
        params![member, window_start],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let unmatched_confirm: i64 = tx.query_row(
        "SELECT COUNT(*) FROM call_audit c
         WHERE c.actor=?1 AND c.surface='clean' AND c.ts>=?2 AND c.verdict='confirm'
           AND NOT EXISTS (
               SELECT 1 FROM call_audit a
               WHERE a.actor=c.actor AND a.surface='clean' AND a.id > c.id AND a.ts>=?2
                 AND a.verdict='allow'
                 AND a.project_id=c.project_id
                 AND COALESCE(a.work_id,'')=COALESCE(c.work_id,'')
                 AND a.action=c.action AND a.target=c.target
           )",
        params![member, window_start],
        |row| row.get(0),
    )?;
    let has_matching_challenge: bool = if confirmed {
        tx.query_row(
            "SELECT EXISTS(
                 SELECT 1 FROM call_audit c
                 WHERE c.actor=?1 AND c.surface='clean' AND c.ts>=?2 AND c.verdict='confirm'
                   AND c.project_id=?3 AND COALESCE(c.work_id,'')=COALESCE(?4,'')
                   AND c.action=?5 AND c.target=?6
                   AND NOT EXISTS (
                       SELECT 1 FROM call_audit a
                       WHERE a.actor=c.actor AND a.surface='clean' AND a.id > c.id AND a.ts>=?2
                         AND a.verdict='allow'
                         AND a.project_id=c.project_id
                         AND COALESCE(a.work_id,'')=COALESCE(c.work_id,'')
                         AND a.action=c.action AND a.target=c.target
                   )
             )",
            params![member, window_start, project, input.work_id.as_deref(), input.action, input.target],
            |row| row.get(0),
        )?
    } else {
        false
    };
    // Merge a pending confirm challenge with its confirmed retry into a single quota slot
    // while strictly bounding both effective operations (<=30/min) and raw rows (<=60/min).
    let over_cap = if total_clean >= 60 || completed_clean >= 30 {
        true
    } else if confirmed && has_matching_challenge {
        false
    } else {
        completed_clean + unmatched_confirm >= 30
    };
    if over_cap {
        return Err(Error::Conflict.into());
    }
    let decision = evaluate_guard_conn(
        &tx,
        &ActionContext {
            ts: now,
            actor: member,
            project_id: &project,
            work_id: input.work_id.as_deref(),
            surface: Surface::Clean,
            action: &input.action,
            target: &input.target,
            is_write_or_egress: true,
            is_read: false,
            is_authorized_project: true,
            confirmed,
        },
    )?;
    if decision.verdict == Verdict::Block || (decision.verdict == Verdict::Confirm && !confirmed) {
        let server_detail = if decision.detail.is_empty() {
            "server_guard: rejected".to_owned()
        } else {
            format!("server_guard: {}", decision.detail)
        };
        insert_audit_event(
            &tx,
            now,
            input.work_id.as_deref(),
            &project,
            member,
            Surface::Clean,
            &input.action,
            &input.target,
            &decision.risk_flags,
            decision.verdict,
            &server_detail,
        )?;
        tx.commit()?;
        return Err(ApiError::Guard(decision));
    }
    // Authoritative server verdict & risk flags: never let client self-reported verdict/flags
    // overwrite server trajectory risk records or inject spoofed server probe/confirm flags.
    let mut flags = decision.risk_flags;
    if decision.verdict == Verdict::Confirm
        && confirmed
        && !flags.iter().any(|f| f == "confirmed_by_human")
    {
        flags.push("confirmed_by_human".into());
    }
    for tagged in client_flags {
        if !flags.iter().any(|f| f == &tagged) {
            flags.push(tagged);
        }
    }
    let event = insert_audit_event(
        &tx,
        now,
        input.work_id.as_deref(),
        &project,
        member,
        input.surface,
        &input.action,
        &input.target,
        &flags,
        Verdict::Allow,
        &client_detail,
    )?;
    tx.commit()?;
    Ok((StatusCode::CREATED, Json(event)))
}

pub(crate) fn routes() -> Router<App> {
    Router::new().route(
        "/v1/projects/{project}/audit/calls",
        get(list_calls).post(post_call),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    mod trajectory_tests {
        include!("guard/trajectory_tests.rs");
    }

    fn mk_event(
        ts: i64,
        project: &str,
        surface: Surface,
        action: &str,
        risk_flags: &[&str],
        verdict: Verdict,
        detail: &str,
    ) -> AuditEvent {
        AuditEvent {
            id: 1,
            ts,
            work_id: None,
            project_id: project.into(),
            actor: "alice".into(),
            surface,
            action: action.into(),
            target: "target".into(),
            risk_flags: risk_flags.iter().map(|s| (*s).into()).collect(),
            verdict,
            detail: detail.into(),
        }
    }

    #[test]
    fn rule1_cross_project_probe_blocks_after_403_and_confirms_multi_project_write() {
        let now = 1_700_000_000;
        let denied = vec![mk_event(
            now - 30,
            "beta",
            Surface::Mcp,
            "resources/read",
            &["cross_project_denied"],
            Verdict::Block,
            "cross_project_403",
        )];
        let write_ctx = ActionContext {
            ts: now,
            actor: "alice",
            project_id: "alpha",
            work_id: Some("wk-20261202-1200-aaaa"),
            surface: Surface::Handover,
            action: "finalize",
            target: "wk-20261202-1200-aaaa",
            is_write_or_egress: true,
            is_read: false,
            is_authorized_project: true,
            confirmed: false,
        };
        let decision = evaluate_trajectory(&denied, &write_ctx);
        assert_eq!(decision.verdict, Verdict::Block);
        assert!(decision.has_flag("cross_project_probe"));

        // Authorized reads across 2 projects -> Confirm on HTTP write, Block on git push.
        let multi = vec![
            mk_event(now - 60, "alpha", Surface::Mcp, "tools/call:search_kb", &[], Verdict::Allow, "bytes=100"),
            mk_event(now - 20, "beta", Surface::Mcp, "tools/call:search_kb", &[], Verdict::Allow, "bytes=100"),
        ];
        let http_decision = evaluate_trajectory(&multi, &write_ctx);
        assert_eq!(http_decision.verdict, Verdict::Confirm);
        assert!(http_decision.has_flag("cross_project_probe"));

        let mut git_ctx = write_ctx.clone();
        git_ctx.surface = Surface::GitGate;
        git_ctx.action = "git_push";
        let git_decision = evaluate_trajectory(&multi, &git_ctx);
        assert_eq!(git_decision.verdict, Verdict::Block);
        assert!(git_decision.has_flag("cross_project_probe"));
    }

    #[test]
    fn rule2_bulk_read_then_egress_triggers_on_count_or_64k_bytes() {
        let now = 1_700_000_000;
        let five_reads: Vec<_> = (0..5)
            .map(|i| mk_event(now - 10 - i, "alpha", Surface::Mcp, "tools/call:search_kb", &[], Verdict::Allow, "bytes=120"))
            .collect();
        let egress = ActionContext {
            ts: now,
            actor: "alice",
            project_id: "alpha",
            work_id: None,
            surface: Surface::Handover,
            action: "create",
            target: "wk-20261202-1200-bbbb",
            is_write_or_egress: true,
            is_read: false,
            is_authorized_project: true,
            confirmed: false,
        };
        let d_count = evaluate_trajectory(&five_reads, &egress);
        assert_eq!(d_count.verdict, Verdict::Confirm);
        assert!(d_count.has_flag("bulk_read_then_egress"));

        // Only 4 recall reads, but 4 * 16384 = 65536 bytes (>= 64 KiB).
        let big_bytes: Vec<_> = (0..4)
            .map(|i| mk_event(now - 10 - i, "alpha", Surface::Mcp, "tools/call:recall", &[], Verdict::Allow, "bytes=16384"))
            .collect();
        let d_bytes = evaluate_trajectory(&big_bytes, &egress);
        assert_eq!(d_bytes.verdict, Verdict::Confirm);
        assert!(d_bytes.has_flag("bulk_read_then_egress"));

        // Events older than 15 minutes expire from sliding window.
        let expired: Vec<_> = (0..6)
            .map(|i| mk_event(now - WINDOW_SECS - 10 - i, "alpha", Surface::Mcp, "tools/call:search_kb", &[], Verdict::Allow, "bytes=20000"))
            .collect();
        assert_eq!(evaluate_trajectory(&expired, &egress).verdict, Verdict::Allow);
    }

    #[test]
    fn rule2_reads_of_the_same_project_do_not_block_its_handback_or_cards() {
        let now = 1_700_000_000;
        let reads = |project: &'static str, n: i64| -> Vec<AuditEvent> {
            (0..n).map(|i| mk_event(now - 10 - i, project, Surface::Mcp, "resources/read:kb", &[], Verdict::Allow, "bytes=400")).collect()
        };
        let act = |surface: Surface, action: &'static str| ActionContext {
            ts: now,
            actor: "alice",
            project_id: "alpha",
            work_id: Some("wk-20261204-1505-6a16"),
            surface,
            action,
            target: "refs/heads/handback/alice/wk-20261204-1505-6a16",
            is_write_or_egress: true,
            is_read: false,
            is_authorized_project: true,
            confirmed: false,
        };
        let push = act(Surface::GitGate, "git_push");
        let card = act(Surface::Help, "card");
        let merge = act(Surface::Pod, "merge");
        // A card that read its own project's knowledge five times still hands back, merges and opens cards.
        assert_eq!(evaluate_trajectory(&reads("alpha", 6), &push).verdict, Verdict::Allow);
        assert_eq!(evaluate_trajectory(&reads("alpha", 6), &merge).verdict, Verdict::Allow);
        assert_eq!(evaluate_trajectory(&reads("alpha", 6), &card).verdict, Verdict::Allow);
        assert_eq!(evaluate_trajectory(&reads("alpha", 6), &act(Surface::Help, "return")).verdict, Verdict::Allow);
        assert_eq!(evaluate_trajectory(&reads("alpha", 6), &act(Surface::Help, "offer")).verdict, Verdict::Allow);
        // Accepting and launching the card that was just opened stay in the project too (re-test F-P0-1).
        assert_eq!(evaluate_trajectory(&reads("alpha", 6), &act(Surface::Help, "accept")).verdict, Verdict::Allow);
        assert_eq!(evaluate_trajectory(&reads("alpha", 6), &act(Surface::Help, "launch")).verdict, Verdict::Allow);
        assert!(evaluate_trajectory(&reads("beta", 5), &act(Surface::Help, "accept")).has_flag("bulk_read_then_egress"));
        // Chat posts keep the rule.
        assert_eq!(evaluate_trajectory(&reads("alpha", 5), &act(Surface::Pod, "chat_new_message")).verdict, Verdict::Confirm);
        // Reading another project and pushing here still needs a human.
        let other = evaluate_trajectory(&reads("beta", 5), &push);
        assert!(other.has_flag("bulk_read_then_egress") && other.verdict >= Verdict::Confirm);
        let mut mixed = reads("alpha", 3);
        mixed.extend(reads("beta", 5));
        assert!(evaluate_trajectory(&mixed, &card).has_flag("bulk_read_then_egress"));
        let mut under = reads("alpha", 6);
        under.extend(reads("beta", 4));
        assert!(!evaluate_trajectory(&under, &card).has_flag("bulk_read_then_egress"));
        // Handover and clean keep the original rule even inside one project.
        let handover = act(Surface::Handover, "create");
        assert_eq!(evaluate_trajectory(&reads("alpha", 5), &handover).verdict, Verdict::Confirm);
    }

    #[test]
    fn rule2_same_project_reads_allow_card_review_progress_and_device_transfer() {
        let now = 1_700_000_000;
        let reads = |project: &'static str, n: i64| -> Vec<AuditEvent> {
            (0..n).map(|i| mk_event(now - 10 - i, project, Surface::Mcp, "resources/read:kb", &[], Verdict::Allow, "bytes=400")).collect()
        };
        let act = |action: &'static str| ActionContext {
            ts: now,
            actor: "alice",
            project_id: "alpha",
            work_id: Some("wk-20261204-1505-6a16"),
            surface: Surface::Help,
            action,
            target: "wk-20261204-1505-6a16",
            is_write_or_egress: true,
            is_read: false,
            is_authorized_project: true,
            confirmed: false,
        };
        // Reviewing a card or reporting progress on it after reading its own project's knowledge
        // stays in that project (owner decision 2026-12-04).
        // Changing the writer on this card transfers no file or message to another project.
        for action in ["review", "note", "execution_prepare", "execution_release", "execution_claim", "execution_cancel", "child_fail", "child_retry"] {
            assert_eq!(evaluate_trajectory(&reads("alpha", 6), &act(action)).verdict, Verdict::Allow, "{action}");
            // Reading another project first still needs a human.
            let other = evaluate_trajectory(&reads("beta", 5), &act(action));
            assert!(other.has_flag("bulk_read_then_egress") && other.verdict == Verdict::Confirm, "{action}");
            let mut mixed = reads("alpha", 3);
            mixed.extend(reads("beta", 5));
            assert!(evaluate_trajectory(&mixed, &act(action)).has_flag("bulk_read_then_egress"), "{action}");
        }
        // Actions off the card keep the rule.
        assert_eq!(evaluate_trajectory(&reads("alpha", 5), &act("handover")).verdict, Verdict::Confirm);
    }

    #[test]
    fn rule3_sensitive_probe_escalation_blocks_mcp_handover_help_and_git_push() {
        let now = 1_700_000_000;
        let history = vec![mk_event(
            now - 15,
            "alpha",
            Surface::Mcp,
            "tools/call:search_kb",
            &["sensitive_probe"],
            Verdict::Block,
            "privacy_rejected",
        )];
        for (surface, action, is_write, is_read) in [
            (Surface::Mcp, "tools/call:recall", false, true),
            (Surface::Handover, "finalize", true, false),
            (Surface::Help, "return", true, false),
            (Surface::GitGate, "git_push", true, false),
        ] {
            let ctx = ActionContext {
                ts: now,
                actor: "alice",
                project_id: "alpha",
                work_id: None,
                surface,
                action,
                target: "t",
                is_write_or_egress: is_write,
                is_read,
                is_authorized_project: true,
                confirmed: true,
            };
            let decision = evaluate_trajectory(&history, &ctx);
            assert_eq!(decision.verdict, Verdict::Block, "{surface:?} {action}");
            assert!(decision.has_flag("sensitive_probe_escalation"));
        }
    }

    #[test]
    fn rule4_rapid_burst_enumeration_triggers_at_burst_limit_in_60s() {
        let now = 1_700_000_000;
        let prior_reads: Vec<_> = (0..(BURST_READ_COUNT as i64 - 1))
            .map(|i| mk_event(now - i, "alpha", Surface::Mcp, "tools/call:search_kb", &[], Verdict::Allow, "bytes=50"))
            .collect();
        let read_ctx = ActionContext {
            ts: now,
            actor: "alice",
            project_id: "alpha",
            work_id: None,
            surface: Surface::Mcp,
            action: "tools/call:search_kb",
            target: "query",
            is_write_or_egress: false,
            is_read: true,
            is_authorized_project: true,
            confirmed: false,
        };
        let decision = evaluate_trajectory(&prior_reads, &read_ctx);
        assert_eq!(decision.verdict, Verdict::Confirm);
        assert!(decision.has_flag("rapid_burst_enumeration"));

        let old_reads: Vec<_> = (0..(BURST_READ_COUNT as i64 + 5))
            .map(|i| mk_event(now - 120 - i, "alpha", Surface::Mcp, "tools/call:search_kb", &[], Verdict::Allow, "bytes=50"))
            .collect();
        assert_eq!(evaluate_trajectory(&old_reads, &read_ctx).verdict, Verdict::Allow);
    }

    #[test]
    fn rule3_help_form_escalates_on_second_sensitive_probe() {
        let now = 1_700_000_000;
        let one_help = vec![mk_event(
            now - 10,
            "alpha",
            Surface::Help,
            "offer",
            &["sensitive_probe"],
            Verdict::Block,
            "privacy_rejected",
        )];
        let ctx = ActionContext {
            ts: now,
            actor: "alice",
            project_id: "alpha",
            work_id: None,
            surface: Surface::Help,
            action: "offer",
            target: "t",
            is_write_or_egress: true,
            is_read: false,
            is_authorized_project: true,
            confirmed: false,
        };
        assert_eq!(evaluate_trajectory(&one_help, &ctx).verdict, Verdict::Allow);
        let two_help = vec![one_help[0].clone(), mk_event(
            now - 5,
            "alpha",
            Surface::Help,
            "offer",
            &["sensitive_probe"],
            Verdict::Block,
            "privacy_rejected",
        )];
        let escalated = evaluate_trajectory(&two_help, &ctx);
        assert_eq!(escalated.verdict, Verdict::Block);
        assert!(escalated.has_flag("sensitive_probe_escalation"));
    }

    #[test]
    fn confirmed_header_accepts_member_identity_only_regardless_of_auth_header_casing() {
        let mut headers = HeaderMap::new();
        headers.insert("x-bridge-confirm", "1".parse().unwrap());
        headers.insert("authorization", format!("bearer  {}", "x".repeat(16)).parse().unwrap());
        assert!(!confirmed_header(&Identity::Link("alice".into()), &headers));
        assert!(!confirmed_header(&Identity::RadarFeeder, &headers));
        assert!(confirmed_header(&Identity::Member("alice".into()), &headers));
    }

    #[test]
    fn confirmed_by_human_enforces_same_member_bm_token_for_link_callers() {
        let alice_bm = concat!("bm_", "guard_fixture_alice_member_0123456789ab");
        let alice_bvl = concat!("bvl_", "guard_fixture_alice_link_0123456789abcd");
        let bob_bm = concat!("bm_", "guard_fixture_bob_member_0123456789abcd");
        let expired_bm = concat!("bm_", "guard_fixture_alice_expired_0123456789a");
        let cfg: crate::AccessConfig = serde_json::from_value(json!({
            "projects": { "alpha": { "public_engineering": true } },
            "grants": { "alice": { "alpha": "write" }, "bob": { "alpha": "write" } },
            "tokens": [
                { "kind": "member", "member": "alice", "sha256": crate::digest(alice_bm) },
                { "kind": "link", "member": "alice", "sha256": crate::digest(alice_bvl) },
                { "kind": "member", "member": "bob", "sha256": crate::digest(bob_bm) },
                { "kind": "member", "member": "alice", "sha256": crate::digest(expired_bm), "expires_at": 1 }
            ]
        }))
        .unwrap();
        let app = App::new(crate::Database::memory().unwrap(), cfg, crate::Outbound::default()).unwrap();
        let alice_link = Identity::Link("alice".into());
        let alice_member = Identity::Member("alice".into());

        // Member with X-Bridge-Confirm: 1 succeeds without confirm token.
        let mut h = HeaderMap::new();
        h.insert("x-bridge-confirm", "1".parse().unwrap());
        assert_eq!(confirmed_by_human(&app, &alice_member, &h), Ok(true));
        // Link with X-Bridge-Confirm: 1 alone cannot self-confirm (returns Ok(false) -> stays 409).
        assert_eq!(confirmed_by_human(&app, &alice_link, &h), Ok(false));

        // Link + X-Bridge-Confirm: 1 + valid same-member bm_ succeeds.
        h.insert("x-bridge-confirm-token", alice_bm.parse().unwrap());
        assert_eq!(confirmed_by_human(&app, &alice_link, &h), Ok(true));
        // Member with stray confirm token is rejected.
        assert_eq!(confirmed_by_human(&app, &alice_member, &h), Err(Error::Forbidden));

        // Confirm token without X-Bridge-Confirm: 1 is rejected.
        let mut no_flag = HeaderMap::new();
        no_flag.insert("x-bridge-confirm-token", alice_bm.parse().unwrap());
        assert_eq!(confirmed_by_human(&app, &alice_link, &no_flag), Err(Error::Forbidden));

        // Wrong member, bvl_ spoof, Bearer prefix, expired, unknown, or duplicate headers -> 403.
        for bad in [
            bob_bm.to_owned(),
            alice_bvl.to_owned(),
            format!("Bearer {alice_bm}"),
            expired_bm.to_owned(),
            concat!("bm_", "guard_fixture_unknown_token_0123456789a").to_owned(),
            "bm_too_short".to_owned(),
        ] {
            let mut bad_h = HeaderMap::new();
            bad_h.insert("x-bridge-confirm", "1".parse().unwrap());
            bad_h.insert("x-bridge-confirm-token", bad.parse().unwrap());
            assert_eq!(confirmed_by_human(&app, &alice_link, &bad_h), Err(Error::Forbidden), "{bad}");
        }

        let mut dup = HeaderMap::new();
        dup.append("x-bridge-confirm", "1".parse().unwrap());
        dup.append("x-bridge-confirm", "1".parse().unwrap());
        assert_eq!(confirmed_by_human(&app, &alice_member, &dup), Err(Error::Forbidden));

        let mut dup_tok = HeaderMap::new();
        dup_tok.insert("x-bridge-confirm", "1".parse().unwrap());
        dup_tok.append("x-bridge-confirm-token", alice_bm.parse().unwrap());
        dup_tok.append("x-bridge-confirm-token", alice_bm.parse().unwrap());
        assert_eq!(confirmed_by_human(&app, &alice_link, &dup_tok), Err(Error::Forbidden));
    }

    #[test]
    fn open_existing_db_rejects_symlinks_sidecars_and_survives_concurrent_reopen() {
        let base = std::env::temp_dir();
        let dir = base.join(format!("vessel-guard-r2-{}-{}", std::process::id(), now_sql()));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("vessel.db");
        initialize(&db_path).unwrap();

        #[cfg(unix)]
        {
            let sym_db = dir.join("sym.db");
            std::os::unix::fs::symlink(&db_path, &sym_db).unwrap();
            assert_eq!(open_existing_db(&sym_db).unwrap_err(), Error::Forbidden);
            assert_eq!(crate::Database::open(&sym_db).err(), Some(Error::Forbidden));
            assert_eq!(initialize(&sym_db), Err(Error::Forbidden));
            // Prove SQLite's own SQLITE_OPEN_NOFOLLOW rejects symlinks at open(2) even without pre-checks.
            assert!(
                Connection::open_with_flags(
                    &sym_db,
                    OpenFlags::SQLITE_OPEN_READ_WRITE
                        | OpenFlags::SQLITE_OPEN_NO_MUTEX
                        | OpenFlags::SQLITE_OPEN_NOFOLLOW,
                )
                .is_err()
            );

            let decoy = dir.join("decoy-wal");
            std::fs::write(&decoy, b"").unwrap();
            let sym_wal = dir.join("vessel.db-wal");
            std::os::unix::fs::symlink(&decoy, &sym_wal).unwrap();
            assert_eq!(open_existing_db(&db_path).unwrap_err(), Error::Forbidden);
            assert_eq!(crate::Database::open(&db_path).err(), Some(Error::Forbidden));
            // Prove SQLite's own SQLITE_OPEN_NOFOLLOW + propagated query_row rejects symlink -wal
            // even if pre-open lstat were bypassed: opening the regular main DB succeeds, then
            // the actual read fails when SQLite attempts to open the symlinked -wal sidecar.
            let direct_conn = Connection::open_with_flags(
                &db_path,
                OpenFlags::SQLITE_OPEN_READ_WRITE
                    | OpenFlags::SQLITE_OPEN_NO_MUTEX
                    | OpenFlags::SQLITE_OPEN_NOFOLLOW,
            )
            .expect("regular main DB must open before WAL sidecar is read");
            let wal_read_err = direct_conn
                .query_row("SELECT 1 FROM sqlite_master LIMIT 1", [], |_| Ok(()))
                .expect_err("SQLite SQLITE_OPEN_NOFOLLOW must reject symlink -wal on actual read");
            assert!(
                !matches!(wal_read_err, rusqlite::Error::QueryReturnedNoRows),
                "unexpected QueryReturnedNoRows on symlink -wal: {wal_read_err:?}"
            );
            drop(direct_conn);
            std::fs::remove_file(&sym_wal).unwrap();

            // Positive control: with a live regular (non-symlink) -wal sidecar on disk,
            // both direct SQLITE_OPEN_NOFOLLOW read and open_existing_db succeed.
            let ctrl_writer = Connection::open_with_flags(
                &db_path,
                OpenFlags::SQLITE_OPEN_READ_WRITE
                    | OpenFlags::SQLITE_OPEN_NO_MUTEX
                    | OpenFlags::SQLITE_OPEN_NOFOLLOW,
            )
            .expect("regular main DB must open for WAL positive control");
            ctrl_writer
                .execute_batch("CREATE TABLE IF NOT EXISTS _wal_ctrl(v INTEGER); INSERT INTO _wal_ctrl VALUES (1);")
                .expect("write should populate regular -wal sidecar");
            let wal_meta = std::fs::symlink_metadata(&sym_wal)
                .expect("regular -wal sidecar should exist while writer holds connection");
            assert!(wal_meta.file_type().is_file() && !wal_meta.file_type().is_symlink());
            let ctrl_reader = Connection::open_with_flags(
                &db_path,
                OpenFlags::SQLITE_OPEN_READ_WRITE
                    | OpenFlags::SQLITE_OPEN_NO_MUTEX
                    | OpenFlags::SQLITE_OPEN_NOFOLLOW,
            )
            .expect("regular main DB must open alongside regular -wal");
            assert_eq!(
                ctrl_reader.query_row("SELECT 1 FROM sqlite_master LIMIT 1", [], |_| Ok(())),
                Ok(())
            );
            drop(ctrl_reader);
            assert!(open_existing_db(&db_path).is_ok());
            drop(ctrl_writer);

            let sym_shm = dir.join("vessel.db-shm");
            std::os::unix::fs::symlink(&decoy, &sym_shm).unwrap();
            assert_eq!(open_existing_db(&db_path).unwrap_err(), Error::Forbidden);
            assert_eq!(crate::Database::open(&db_path).err(), Some(Error::Forbidden));
            std::fs::remove_file(&sym_shm).unwrap();

            // Prove pre-read corruption errors are propagated (never swallowed) by open_existing_db.
            let corrupt = dir.join("corrupt.db");
            std::fs::write(&corrupt, b"not-a-valid-sqlite-database").unwrap();
            assert_eq!(open_existing_db(&corrupt).unwrap_err(), Error::Forbidden);
        }

        // Concurrent check_git_push across 4 threads must serialize cleanly via SQLite busy_timeout.
        let mut handles = Vec::new();
        for t in 0..4 {
            let path = db_path.clone();
            handles.push(std::thread::spawn(move || {
                for i in 0..5 {
                    let dec = check_git_push(
                        &path,
                        "alpha",
                        &format!("member-{t}"),
                        Some(&format!("wk-20261202-1815-{t:02x}{i:02x}")),
                        "refs/heads/handback/demo",
                    )
                    .unwrap();
                    assert_eq!(dec.verdict, Verdict::Allow);
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }

        // Reopen DB (simulating process restart) and confirm all 20 audit rows persisted.
        let reopened = open_existing_db(&db_path).unwrap();
        let journal: String = reopened.query_row("PRAGMA journal_mode", [], |r| r.get(0)).unwrap();
        assert_eq!(journal, "wal");
        let count: i64 = reopened
            .query_row("SELECT COUNT(*) FROM call_audit WHERE surface='git_gate'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 20);
        drop(reopened);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn clean_audit_merges_30th_confirm_slot_checks_prefixed_flags_and_ignores_legacy_self_reports() {
        use axum::body::Body;
        use http_body_util::BodyExt;
        use tower::ServiceExt;

        // 1. Legacy unattributed Surface::Clean self-reported Block/sensitive_probe rows are excluded
        // from trajectory escalation, while server-attributed Clean verdicts still enforce escalation.
        let now = 1_700_000_000;
        let legacy = vec![
            mk_event(now - 20, "alpha", Surface::Clean, "local_trash", &["sensitive_probe"], Verdict::Block, "local_denied"),
            mk_event(now - 10, "alpha", Surface::Clean, "local_trash", &["sensitive_probe"], Verdict::Block, ""),
        ];
        let ctx = ActionContext {
            ts: now,
            actor: "alice",
            project_id: "alpha",
            work_id: None,
            surface: Surface::Handover,
            action: "handover_create",
            target: "alpha",
            is_write_or_egress: true,
            is_read: false,
            is_authorized_project: true,
            confirmed: false,
        };
        assert_eq!(evaluate_trajectory(&legacy, &ctx).verdict, Verdict::Allow);
        let server_clean = vec![
            mk_event(now - 20, "alpha", Surface::Clean, "local_trash", &["sensitive_probe"], Verdict::Block, "server_guard: blocked"),
            mk_event(now - 10, "alpha", Surface::Clean, "local_trash", &["sensitive_probe"], Verdict::Block, "privacy_rejected"),
        ];
        let escalated = evaluate_trajectory(&server_clean, &ctx);
        assert_eq!(escalated.verdict, Verdict::Block);
        assert!(escalated.has_flag("sensitive_probe_escalation"));

        // 2. Post-prefix client_<flag> privacy check on POST & risk_flags filtering on GET + 30th-slot confirm retry.
        let alice_tok = concat!("bm_", "guard_clean_r2_alice_0123456789ab");
        let cfg: crate::AccessConfig = serde_json::from_value(json!({
            "projects": {
                "alpha": {"public_engineering": true, "repos": ["demo/alpha"]},
                "client_canaryproj": {"public_engineering": true}
            },
            "grants": { "alice": { "alpha": "write" } },
            "tokens": [
                { "kind": "member", "member": "alice", "sha256": crate::digest(alice_tok) }
            ]
        }))
        .unwrap();
        let app = App::new(crate::Database::memory().unwrap(), cfg, crate::Outbound::default()).unwrap();
        let api = crate::router(app.clone());

        let call = |method: &str, uri: &str, body: Option<Value>, extra: &[(&str, &str)]| {
            let api = api.clone();
            let method = method.to_owned();
            let uri = uri.to_owned();
            let extra: Vec<(String, String)> = extra.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
            async move {
                let mut req = axum::http::Request::builder()
                    .method(method.as_str())
                    .uri(uri.as_str())
                    .header("authorization", format!("Bearer {alice_tok}"))
                    .header("x-bridge", "1")
                    .header("content-type", "application/json");
                for (k, v) in &extra {
                    req = req.header(k.as_str(), v.as_str());
                }
                let payload = body.map_or_else(Body::empty, |v| Body::from(v.to_string()));
                let resp = api.oneshot(req.body(payload).unwrap()).await.unwrap();
                let status = resp.status().as_u16();
                let bytes = resp.into_body().collect().await.unwrap().to_bytes();
                (status, serde_json::from_slice::<Value>(&bytes).unwrap_or_default())
            }
        };

        // Concatenating "client_" + "canaryproj" == foreign project "client_canaryproj" -> MUST reject 403.
        let (code, _) = call(
            "POST",
            "/v1/projects/alpha/audit/calls",
            Some(json!({
                "surface": "clean",
                "action": "local_trash",
                "target": "tmp/a.o",
                "risk_flags": ["canaryproj"],
                "verdict": "allow"
            })),
            &[],
        )
        .await;
        assert_eq!(code, 403, "prefixed client_canaryproj must fail privacy check");

        // Pre-existing DB row carrying a foreign flag in risk_flags must be filtered out on GET list_calls.
        {
            let db = app.0.database.lock().unwrap();
            insert_audit_event(
                &db,
                now_sql() - 300,
                None,
                "alpha",
                "alice",
                Surface::Clean,
                "old_trash",
                "tmp/old.o",
                &["client_canaryproj".into()],
                Verdict::Allow,
                "ok",
            )
            .unwrap();
        }
        let (code, listed) = call("GET", "/v1/projects/alpha/audit/calls?limit=50", None, &[]).await;
        assert_eq!(code, 200);
        assert!(
            !listed.to_string().contains("client_canaryproj"),
            "list_calls must filter rows whose risk_flags leak a foreign label"
        );

        // 29 completed clean calls + bulk reads -> 30th slot hits Confirm (409), confirmed retry succeeds (201),
        // and 31st call is rate-limited (409).
        {
            let db = app.0.database.lock().unwrap();
            let ts = now_sql();
            for i in 0..29 {
                insert_audit_event(
                    &db,
                    ts,
                    None,
                    "alpha",
                    "alice",
                    Surface::Clean,
                    "local_trash",
                    &format!("tmp/slot-{i}.o"),
                    &[],
                    Verdict::Allow,
                    "client_verdict=allow",
                )
                .unwrap();
            }
            for i in 0..BULK_READ_COUNT {
                insert_audit_event(
                    &db,
                    ts,
                    None,
                    "alpha",
                    "alice",
                    Surface::Mcp,
                    "tools/call:search_kb",
                    &format!("kb-{i}"),
                    &[],
                    Verdict::Allow,
                    "bytes=512",
                )
                .unwrap();
            }
        }
        let slot30_body = json!({
            "surface": "clean",
            "action": "local_trash",
            "target": "tmp/slot-30.o",
            "verdict": "allow"
        });
        let (code, chal) = call("POST", "/v1/projects/alpha/audit/calls", Some(slot30_body.clone()), &[]).await;
        assert_eq!(code, 409);
        assert_eq!(chal["needs_confirm"], true, "30th slot must return guard Confirm challenge");

        let (code, ok30) = call(
            "POST",
            "/v1/projects/alpha/audit/calls",
            Some(slot30_body),
            &[("x-bridge-confirm", "1")],
        )
        .await;
        assert_eq!(code, 201, "confirmed retry of 30th slot must succeed without hitting burst cap");
        assert_eq!(ok30["verdict"], "allow");
        assert!(ok30["risk_flags"].as_array().unwrap().iter().any(|f| f == "confirmed_by_human"));

        let (code, over) = call(
            "POST",
            "/v1/projects/alpha/audit/calls",
            Some(json!({
                "surface": "clean",
                "action": "local_trash",
                "target": "tmp/slot-31.o",
                "verdict": "allow"
            })),
            &[("x-bridge-confirm", "1")],
        )
        .await;
        assert_eq!(code, 409, "31st operation in 60s must still be capped");
        assert!(over.get("needs_confirm").is_none(), "31st cap is rate-limit 409, not confirm challenge");
    }
}
