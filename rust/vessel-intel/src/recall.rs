use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::HeaderMap,
    routing::get,
};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use crate::{
    App, Error, Permission, Result,
    acl::{digest, slug},
    guard::{self, ActionContext, ApiError, Surface, Verdict},
    now_sql,
};

pub const DEFAULT_SPILL_THRESHOLD: usize = 2048;
pub const MAX_RECALL_LIMIT: usize = 16_384;
pub const MAX_RECALL_BODY: usize = 1_048_576;
const SUMMARY_MAX_CHARS: usize = 280;
const RECALL_MAX_ROWS: i64 = 4_096;
const RECALL_MAX_BYTES: i64 = 64 * 1024 * 1024;
const RECALL_TTL: i64 = 30 * 86_400;
const WORK_LEASE: i64 = 86_400;

#[cfg(test)]
mod properties;

pub(crate) fn migrate(conn: &mut Connection) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let upgraded: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM pragma_table_info('recall_blobs') WHERE name='last_seen')",
        [], |row| row.get(0),
    )?;
    if !upgraded {
        tx.execute_batch("ALTER TABLE recall_blobs ADD COLUMN last_seen INTEGER NOT NULL DEFAULT 0;
            UPDATE recall_blobs SET last_seen=created_at;
            INSERT INTO recall_work SELECT id,work_id,created_at FROM recall_blobs WHERE work_id IS NOT NULL;")?;
    }
    tx.execute_batch("CREATE INDEX IF NOT EXISTS recall_retention ON recall_blobs(last_seen,id,byte_len)")?;
    tx.commit()?;
    Ok(())
}

fn make_room(tx: &Transaction<'_>, incoming: i64, now: i64) -> Result<()> {
    let (mut rows, mut bytes, oldest, min_len, max_len): (i64, i64, Option<i64>, Option<i64>, Option<i64>) = tx.query_row(
        "SELECT count(*),coalesce(sum(byte_len),0),min(last_seen),min(byte_len),max(byte_len)
         FROM recall_blobs INDEXED BY recall_retention",
        [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    )?;
    if min_len.is_some_and(|len| len < 0) || max_len.is_some_and(|len| len > MAX_RECALL_BODY as i64) {
        return Err(Error::Storage);
    }
    let expired = now.saturating_sub(RECALL_TTL);
    let fits = |rows, bytes| rows < RECALL_MAX_ROWS && bytes <= RECALL_MAX_BYTES - incoming;
    if fits(rows, bytes) && oldest.is_none_or(|seen| seen > expired) {
        return Ok(());
    }

    // Standalone intelligence databases need not have a kernel task table.
    // The kernel has no terminal task field, so an extant Pod task remains pinned.
    let has_pod: bool = tx.query_row("SELECT EXISTS (SELECT 1 FROM sqlite_schema
        WHERE name='vessel_pod_tasks' AND type='table')", [], |r| r.get(0))?;
    let pod = if has_pod { "UNION ALL SELECT project,work_id FROM vessel_pod_tasks" } else { "" };
    let mut select = tx.prepare_cached(&format!("WITH active_work AS NOT MATERIALIZED (
        SELECT project_id,work_id FROM handover_docs WHERE status<>'finalized'
        UNION ALL SELECT project_id,work_id FROM help_cards WHERE status IN ('offered','accepted')
        {pod}
    ), pinned AS MATERIALIZED (
        SELECT w.id FROM recall_work w JOIN recall_blobs r ON r.id=w.id
        WHERE w.seen_at>?1 OR EXISTS (SELECT 1 FROM active_work a WHERE a.project_id=r.project_id AND a.work_id=w.work_id)
        UNION
        SELECT r.id FROM handover_docs h, json_each(CASE WHEN json_valid(h.recall_ids) THEN h.recall_ids ELSE '[]' END) ref
        JOIN recall_blobs r ON r.id=ref.value AND r.project_id=h.project_id
    ) SELECT r.id,r.byte_len,r.last_seen FROM recall_blobs r
    WHERE r.id NOT IN (SELECT id FROM pinned)
    ORDER BY r.last_seen,r.id"))?;
    let mut candidates = select.query([now.saturating_sub(WORK_LEASE)])?;
    let mut evict = Vec::new();
    while let Some(row) = candidates.next()? {
        if fits(rows, bytes) && row.get::<_, i64>(2)? > expired {
            break;
        }
        evict.push(row.get::<_, String>(0)?);
        rows -= 1;
        bytes -= row.get::<_, i64>(1)?;
    }
    if !fits(rows, bytes) {
        return Err(Error::Unavailable);
    }
    drop(candidates);
    let mut delete = tx.prepare_cached("DELETE FROM recall_blobs WHERE id=?1")?;
    for id in evict {
        delete.execute([id])?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecallKind {
    Kb,
    Handover,
    Diff,
    ToolLog,
}

impl RecallKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Kb => "kb",
            Self::Handover => "handover",
            Self::Diff => "diff",
            Self::ToolLog => "tool_log",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpillResult {
    pub spilled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recall_id: Option<String>,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    pub total_bytes: usize,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecallSlice {
    pub id: String,
    pub project_id: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_id: Option<String>,
    pub summary: String,
    pub content: String,
    pub offset: usize,
    pub limit: usize,
    pub byte_len: usize,
    pub returned_bytes: usize,
    pub truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<usize>,
    pub sha256: String,
    pub created_at: i64,
}

pub(crate) fn valid_recall_id(id: &str) -> bool {
    id.len() == 19
        && id.starts_with("rc-")
        && id[3..]
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn summarize(body: &str) -> String {
    let mut out = String::new();
    let mut prev_space = false;
    let mut count = 0usize;
    let mut truncated = false;
    for ch in body.trim().chars() {
        let normalized = if ch.is_whitespace() { ' ' } else { ch };
        if normalized == ' ' {
            if prev_space {
                continue;
            }
            prev_space = true;
        } else {
            prev_space = false;
        }
        if count >= SUMMARY_MAX_CHARS {
            truncated = true;
            break;
        }
        out.push(normalized);
        count += 1;
    }
    if truncated {
        out.push_str("...");
    }
    out
}

fn safe_summary(app: &App, project: &str, body: &str) -> String {
    let candidate = summarize(body);
    if !candidate.is_empty() && app.safe(Some(project), &candidate).is_ok() {
        candidate
    } else {
        format!("[spilled {} bytes]", body.len())
    }
}

fn make_recall_id(project: &str, kind: RecallKind, body: &str) -> String {
    let hash = digest(&format!("{project}\0{}\0{body}", kind.as_str()));
    format!("rc-{}", &hash[..16])
}

pub fn spill_or_inline(
    app: &App,
    project: &str,
    kind: RecallKind,
    work_id: Option<&str>,
    body: &str,
    threshold: usize,
) -> Result<SpillResult> {
    if !slug(project) || body.len() > MAX_RECALL_BODY {
        return Err(Error::Invalid);
    }
    if let Some(work) = work_id {
        if !slug(work) {
            return Err(Error::Invalid);
        }
        app.safe(Some(project), work)?;
    }
    // Enforce all 6 private classes fail-closed before any persistence or inline egress.
    app.safe(Some(project), body)?;
    let total_bytes = body.len();
    let sha256 = digest(body);
    if total_bytes <= threshold {
        return Ok(SpillResult {
            spilled: false,
            recall_id: None,
            summary: safe_summary(app, project, body),
            text: Some(body.to_owned()),
            total_bytes,
            sha256,
        });
    }
    let recall_id = make_recall_id(project, kind, body);
    let summary = safe_summary(app, project, body);
    let byte_len = i64::try_from(total_bytes).map_err(|_| Error::Invalid)?;
    let mut db = app.0.database.lock()?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let now = now_sql();
    let stored = tx.query_row("SELECT project_id,kind,sha256,byte_len,last_seen FROM recall_blobs WHERE id=?1",
        [&recall_id], |r| Ok((r.get::<_, String>(0)?,r.get::<_, String>(1)?,r.get::<_, String>(2)?,r.get::<_, i64>(3)?,r.get::<_, i64>(4)?)))
        .optional()?;
    if let Some((stored_project, stored_kind, stored_hash, stored_len, seen)) = stored {
        if stored_project != project || stored_kind != kind.as_str() || stored_hash != sha256 || stored_len != byte_len {
            return Err(Error::Conflict);
        }
        if seen < now {
            tx.execute("UPDATE recall_blobs SET last_seen=?1 WHERE id=?2", params![now, recall_id])?;
        }
    } else {
        make_room(&tx, byte_len, now)?;
        tx.execute("INSERT INTO recall_blobs(id,project_id,kind,work_id,summary,body,byte_len,sha256,created_at,last_seen)
            VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?9)",
            params![recall_id,project,kind.as_str(),work_id,summary,body,byte_len,sha256,now])?;
    }
    if let Some(work) = work_id {
        tx.execute("INSERT INTO recall_work VALUES (?1,?2,?3)
            ON CONFLICT(id,work_id) DO UPDATE SET seen_at=excluded.seen_at WHERE seen_at<excluded.seen_at",
            params![recall_id, work, now])?;
    }
    tx.commit()?;
    Ok(SpillResult {
        spilled: true,
        recall_id: Some(recall_id),
        summary,
        text: None,
        total_bytes,
        sha256,
    })
}

pub(crate) fn slice_utf8(body: &str, offset: usize, limit: usize) -> (usize, &str, Option<usize>) {
    let mut start = offset.min(body.len());
    while start < body.len() && !body.is_char_boundary(start) {
        start += 1;
    }
    let mut end = start.saturating_add(limit).min(body.len());
    while end > start && !body.is_char_boundary(end) {
        end -= 1;
    }
    if end == start && start < body.len() {
        let mut next = start + 1;
        while next < body.len() && !body.is_char_boundary(next) {
            next += 1;
        }
        end = next;
    }
    let next_offset = (end < body.len()).then_some(end);
    (start, &body[start..end], next_offset)
}

impl App {
    pub fn read_recall(
        &self,
        project: &str,
        id: &str,
        offset: usize,
        limit: usize,
    ) -> Result<RecallSlice> {
        if !slug(project) || limit == 0 {
            return Err(Error::Invalid);
        }
        self.safe(Some(project), id)?;
        if !valid_recall_id(id) {
            return Err(Error::Invalid);
        }
        let effective_limit = limit.min(MAX_RECALL_LIMIT);
        let row = self
            .0
            .database
            .lock()?
            .query_row(
                "SELECT id,project_id,kind,work_id,summary,body,byte_len,sha256,created_at
                 FROM recall_blobs WHERE id=?1 AND project_id=?2",
                params![id, project],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, i64>(6)?,
                        row.get::<_, String>(7)?,
                        row.get::<_, i64>(8)?,
                    ))
                },
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        let (id, project_id, kind, work_id, summary, body, byte_len, sha256, created_at) = row;
        if usize::try_from(byte_len).ok() != Some(body.len()) || digest(&body) != sha256 {
            return Err(Error::Storage);
        }
        self.safe(Some(project), &body)?;
        self.safe(Some(project), &summary)?;
        if let Some(work) = work_id.as_deref() {
            self.safe(Some(project), work)?;
        }
        let (actual_offset, chunk, next_offset) = slice_utf8(&body, offset, effective_limit);
        Ok(RecallSlice {
            id,
            project_id,
            kind,
            work_id,
            summary,
            content: chunk.to_owned(),
            offset: actual_offset,
            limit: effective_limit,
            byte_len: body.len(),
            returned_bytes: chunk.len(),
            truncated: next_offset.is_some(),
            next_offset,
            sha256,
            created_at,
        })
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RecallQuery {
    #[serde(default)]
    offset: usize,
    limit: Option<usize>,
}

async fn get_recall(
    State(app): State<App>,
    Path((project, id)): Path<(String, String)>,
    Query(query): Query<RecallQuery>,
    headers: HeaderMap,
) -> std::result::Result<Json<RecallSlice>, ApiError> {
    let caller = app.identity(&headers)?;
    let member = caller.member().ok_or(Error::Forbidden)?;
    let confirmed = guard::confirmed_header(&caller, &headers);
    if !app.0.access.authorized(&caller, &project, Permission::Read) {
        let work_id = guard::work_id_from_headers(&app, None, &headers).ok().flatten();
        guard::record_denied_probe(
            &app,
            &project,
            member,
            work_id.as_deref(),
            Surface::Mcp,
            "recall_read",
            &id,
            &["cross_project_denied", "cross_project_probe"],
            "cross_project_403",
        );
        return Err(Error::Forbidden.into());
    }
    let work_id = guard::work_id_from_headers(&app, Some(&project), &headers)?;
    let decision = app.evaluate_guard(&ActionContext {
        ts: now_sql(),
        actor: member,
        project_id: &project,
        work_id: work_id.as_deref(),
        surface: Surface::Mcp,
        action: "recall_read",
        target: &id,
        is_write_or_egress: false,
        is_read: true,
        is_authorized_project: true,
        confirmed,
    })?;
    if decision.verdict == Verdict::Block || (decision.verdict == Verdict::Confirm && !confirmed) {
        let _ = app.record_guard_decision(
            &project,
            member,
            work_id.as_deref(),
            Surface::Mcp,
            "recall_read",
            &id,
            &decision,
            None,
        );
        return Err(ApiError::Guard(decision));
    }
    let limit = query.limit.unwrap_or(MAX_RECALL_LIMIT);
    match app.read_recall(&project, &id, query.offset, limit) {
        Ok(slice) => {
            let mut flags = decision.risk_flags;
            if decision.verdict == Verdict::Confirm && confirmed {
                flags.push("confirmed_by_human".into());
            }
            app.record_audit_raw(
                &project,
                member,
                work_id.as_deref().or(slice.work_id.as_deref()),
                Surface::Mcp,
                "recall_read",
                &id,
                &flags,
                Verdict::Allow,
                &format!("bytes={}", slice.returned_bytes),
            )?;
            Ok(Json(slice))
        }
        Err(Error::Forbidden) => {
            guard::record_denied_probe(
                &app,
                &project,
                member,
                work_id.as_deref(),
                Surface::Mcp,
                "recall_read",
                &id,
                &["sensitive_probe"],
                "privacy_rejected",
            );
            Err(Error::Forbidden.into())
        }
        Err(err) => Err(err.into()),
    }
}

pub(crate) fn routes() -> Router<App> {
    Router::new().route("/v1/projects/{project}/recall/{id}", get(get_recall))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AccessConfig, Database, Outbound};
    use serde_json::json;

    fn test_app_with(db: Database) -> App {
        let cfg: AccessConfig = serde_json::from_value(json!({
            "projects": {
                "alpha": {"public_engineering": true, "repos": ["demo/alpha"]},
                "beta": {"public_engineering": true, "repos": ["demo/beta"]}
            },
            "grants": {"alice": {"alpha": "write"}, "bob": {"beta": "write"}},
            "tokens": [],
            "private_fingerprints": [digest("restricted-fixture")]
        }))
        .unwrap();
        App::new(db, cfg, Outbound::default()).unwrap()
    }

    pub(super) fn test_app() -> App {
        test_app_with(Database::memory().unwrap())
    }

    #[test]
    fn spill_inline_threshold_idempotency_and_privacy_zero_persist() {
        let app = test_app();
        let small = "Short engineering summary.";
        let inline = spill_or_inline(&app, "alpha", RecallKind::Kb, None, small, 64).unwrap();
        assert!(!inline.spilled);
        assert!(inline.recall_id.is_none());
        assert_eq!(inline.text.as_deref(), Some(small));

        let big = "Module boundary note. ".repeat(120);
        assert!(big.len() > DEFAULT_SPILL_THRESHOLD);
        let first = spill_or_inline(
            &app,
            "alpha",
            RecallKind::Kb,
            Some("wk-20261202-1200-ab12"),
            &big,
            DEFAULT_SPILL_THRESHOLD,
        )
        .unwrap();
        let second = spill_or_inline(
            &app,
            "alpha",
            RecallKind::Kb,
            Some("wk-20261202-1200-ab12"),
            &big,
            DEFAULT_SPILL_THRESHOLD,
        )
        .unwrap();
        assert!(first.spilled);
        assert_eq!(first.recall_id, second.recall_id);
        let id = first.recall_id.as_deref().unwrap();
        assert!(valid_recall_id(id));
        assert_eq!(first.total_bytes, big.len());
        assert_eq!(first.sha256, digest(&big));

        // Same content in beta gets distinct id and cannot be read across projects.
        let beta_spill = spill_or_inline(&app, "beta", RecallKind::Kb, None, &big, DEFAULT_SPILL_THRESHOLD).unwrap();
        assert_ne!(beta_spill.recall_id, first.recall_id);
        assert_eq!(app.read_recall("beta", id, 0, 1024).unwrap_err(), Error::NotFound);

        // Read with pagination.
        let page1 = app.read_recall("alpha", id, 0, 500).unwrap();
        assert_eq!(page1.offset, 0);
        assert_eq!(page1.returned_bytes, 500);
        assert!(page1.truncated);
        let page2 = app.read_recall("alpha", id, page1.next_offset.unwrap(), 16_384).unwrap();
        assert_eq!(format!("{}{}", page1.content, page2.content), big);

        // All 6 private classes must fail closed with ZERO rows persisted.
        let before: i64 = app
            .0
            .database
            .lock()
            .unwrap()
            .query_row("SELECT count(*) FROM recall_blobs", [], |r| r.get(0))
            .unwrap();
        let pad = " padding".repeat(300);
        for secret in [
            format!("/home/alex/secret.txt{pad}"),
            format!("Authorization: Bearer sk-secret0123456789{pad}"),
            format!("restricted-fixture{pad}"),
            format!("personal_session transcript{pad}"),
            format!("private logs{pad}"),
            format!("demo/beta{pad}"),
        ] {
            assert_eq!(
                spill_or_inline(&app, "alpha", RecallKind::ToolLog, None, &secret, DEFAULT_SPILL_THRESHOLD)
                    .unwrap_err(),
                Error::Forbidden
            );
        }
        let after: i64 = app
            .0
            .database
            .lock()
            .unwrap()
            .query_row("SELECT count(*) FROM recall_blobs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(before, after);
    }

    #[test]
    fn utf8_slicing_never_panics_on_multibyte_boundaries() {
        let app = test_app();
        let body = "舰桥交接与缓存稳态说明。".repeat(200);
        let spilled = spill_or_inline(&app, "alpha", RecallKind::Handover, None, &body, 64).unwrap();
        let id = spilled.recall_id.unwrap();
        let mut rebuilt = String::new();
        let mut offset = 0usize;
        loop {
            let slice = app.read_recall("alpha", &id, offset, 17).unwrap();
            rebuilt.push_str(&slice.content);
            match slice.next_offset {
                Some(next) => offset = next,
                None => break,
            }
        }
        assert_eq!(rebuilt, body);
    }

    #[test]
    fn lazy_gc_expires_idle_blobs_but_keeps_work_and_shared_references() {
        let app = test_app();
        let store = |work_id, text: &str| {
            spill_or_inline(&app, "alpha", RecallKind::Kb, work_id, &text.repeat(40), 4)
                .unwrap().recall_id.unwrap()
        };
        let stale = store(None, "stale blob ");
        let linked = store(Some("completed-work"), "shared blob ");
        assert_eq!(linked, store(Some("open-work"), "shared blob "));
        let referenced = store(None, "referenced by handover ");
        let old = now_sql() - 60 * 86_400;
        {
            let db = app.0.database.lock().unwrap();
            db.execute("UPDATE recall_blobs SET created_at=?1,last_seen=?1", [old]).unwrap();
            db.execute("UPDATE recall_work SET seen_at=?1", [old]).unwrap();
            db.execute("INSERT INTO handover_docs(project_id,work_id,title,author,source_markdown,recall_ids,status,created_at,updated_at)
                VALUES ('alpha','open-work','Fixture','alice','content',?1,'draft',?2,?2)",
                params![json!([referenced]).to_string(), old]).unwrap();
        }
        let fresh = store(None, "fresh blob ");
        assert_eq!(app.read_recall("alpha", &stale, 0, 50), Err(Error::NotFound));
        for id in [&linked, &referenced, &fresh] {
            assert_eq!(app.read_recall("alpha", id, 0, 50).unwrap().id, *id);
        }
    }

    #[test]
    fn older_database_retains_live_pod_work_and_does_not_evict_it_to_admit_new_blobs() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE recall_blobs (
                id TEXT PRIMARY KEY, project_id TEXT NOT NULL, kind TEXT NOT NULL, work_id TEXT, summary TEXT NOT NULL,
                body TEXT NOT NULL, byte_len INTEGER NOT NULL, sha256 TEXT NOT NULL, created_at INTEGER NOT NULL
            );
            CREATE TABLE vessel_pod_tasks(project TEXT, work_id TEXT, document TEXT, PRIMARY KEY(project,work_id));
            INSERT INTO vessel_pod_tasks VALUES ('alpha','active-pod','{}');").unwrap();
        conn.execute("WITH RECURSIVE seq(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM seq WHERE n<?1)
            INSERT INTO recall_blobs SELECT printf('seed-%04d',n),'alpha','kb','active-pod','fixture','data',4,'fixture',?2 FROM seq",
            params![RECALL_MAX_ROWS, now_sql() - RECALL_TTL - 1]).unwrap();
        let app = test_app_with(Database::init(conn).unwrap());
        let stored = |body| spill_or_inline(&app, "alpha", RecallKind::Kb, None, body, 0);
        assert_eq!(stored("new safe blob"), Err(Error::Unavailable));
        {
            let db = app.0.database.lock().unwrap();
            let refs: i64 = db.query_row("SELECT count(*) FROM recall_work", [], |r| r.get(0)).unwrap();
            assert_eq!(refs, RECALL_MAX_ROWS);
            db.execute("DELETE FROM recall_work WHERE id='seed-0001'", []).unwrap();
        }
        assert!(stored("fresh safe blob").unwrap().spilled);
        let db = app.0.database.lock().unwrap();
        let (rows, first, last): (i64, bool, bool) = db.query_row(
            "SELECT count(*), EXISTS(SELECT 1 FROM recall_blobs WHERE id='seed-0001'),
                EXISTS(SELECT 1 FROM recall_blobs WHERE id='seed-4096') FROM recall_blobs",
            [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        ).unwrap();
        assert_eq!((rows, first, last), (RECALL_MAX_ROWS, false, true));
    }

    #[test]
    #[ignore = "writes past the full 64 MiB logical quota; run explicitly"]
    fn recall_capacity_long_run() {
        use std::{fs, path::PathBuf, time::Instant};
        let root = std::env::temp_dir().join(format!("vessel-recall-load-{}-{}", std::process::id(), now_sql()));
        fs::create_dir(&root).unwrap();
        struct Fixture(PathBuf);
        impl Drop for Fixture { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }
        let _fixture = Fixture(root.clone());
        let path = root.join("state.db");
        let app = test_app_with(Database::open(&path).unwrap());
        let retained = spill_or_inline(&app, "alpha", RecallKind::ToolLog, Some("open-work"), "Retain this prefix.", 0).unwrap();
        let filler = "Verified module progress. ".repeat(4_100);
        let start = Instant::now();
        std::thread::scope(|threads| {
            for worker in 0..4 {
                let (app, filler) = (&app, &filler);
                threads.spawn(move || {
                    for n in 0..192 {
                        let body = format!("Group {worker} result {n}. {filler}");
                        let got = spill_or_inline(app, "alpha", RecallKind::ToolLog, None, &body, 0).unwrap();
                        assert_eq!(got.total_bytes, body.len());
                        assert!(got.recall_id.is_some());
                    }
                });
            }
        });
        let elapsed = start.elapsed();
        let secret = format!("private logs fixture-never-on-disk {filler}");
        assert_eq!(spill_or_inline(&app, "alpha", RecallKind::ToolLog, None, &secret, 0), Err(Error::Forbidden));
        let recovered = app.read_recall("alpha", retained.recall_id.as_deref().unwrap(), 0, 100).unwrap();
        assert_eq!(recovered.content, "Retain this prefix.");
        let (rows, bytes): (i64, i64) = app.0.database.lock().unwrap().query_row(
            "SELECT count(*),sum(byte_len) FROM recall_blobs", [], |r| Ok((r.get(0)?, r.get(1)?)),
        ).unwrap();
        assert!(rows < 769 && bytes <= RECALL_MAX_BYTES && bytes > RECALL_MAX_BYTES - 150_000);
        for file in [path, root.join("state.db-wal")] {
            if file.is_file() {
                assert!(!fs::read(file).unwrap().windows(b"fixture-never-on-disk".len())
                    .any(|window| window == b"fixture-never-on-disk"));
            }
        }
        eprintln!("Recall 768 concurrent writes in {elapsed:?}; retained {rows} rows and {bytes} logical bytes");
    }
}
