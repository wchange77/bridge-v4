use std::collections::BTreeMap;

use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    App, Error, Identity, Permission, Result,
    acl::{digest, slug},
    chat::tell_project,
    decode,
    guard::{self, ActionContext, ApiError, Surface, Verdict},
    link::LinkKind,
    now_sql,
    recall::{self, DEFAULT_SPILL_THRESHOLD, RecallKind},
    write_intent,
};

pub(crate) const MAX_SOURCE_MARKDOWN: usize = 64 * 1024;
pub(crate) const MAX_COMMENT_TEXT: usize = 2_048;
pub(crate) const MAX_INSERT_TEXT: usize = 4_096;
const MAX_ANNOTATIONS: usize = 256;
pub(crate) const MAX_RECALL_IDS: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReviewOp {
    Strike,
    Comment,
    Insert,
}

impl ReviewOp {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Strike => "strike",
            Self::Comment => "comment",
            Self::Insert => "insert",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "strike" => Some(Self::Strike),
            "comment" => Some(Self::Comment),
            "insert" => Some(Self::Insert),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Decision {
    Pending,
    Accepted,
    Rejected,
}

impl Decision {
    fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Accepted => "accepted",
            Self::Rejected => "rejected",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "pending" => Some(Self::Pending),
            "accepted" => Some(Self::Accepted),
            "rejected" => Some(Self::Rejected),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandoverStatus {
    Draft,
    InReview,
    Finalized,
}

impl HandoverStatus {
    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "draft" => Some(Self::Draft),
            "in_review" => Some(Self::InReview),
            "finalized" => Some(Self::Finalized),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoverAnnotation {
    pub id: String,
    pub op: ReviewOp,
    pub line_start: usize,
    pub line_end: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    pub author: String,
    pub decision: Decision,
    pub created_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoverDoc {
    pub project_id: String,
    pub work_id: String,
    pub title: String,
    pub author: String,
    pub source_markdown: String,
    pub recall_ids: Vec<String>,
    pub status: HandoverStatus,
    pub annotations: Vec<HandoverAnnotation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub final_markdown: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub final_sha256: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoverSummary {
    pub project_id: String,
    pub work_id: String,
    pub title: String,
    pub author: String,
    pub status: HandoverStatus,
    pub annotation_count: usize,
    pub pending_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub final_sha256: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Apply accepted strikes and inserts to `source`, strip all comments/pending/rejected marks,
/// reject overlapping accepted strikes, and return `(final_markdown, sha256_hex)`.
pub fn finalize_markdown(
    source: &str,
    annotations: &[HandoverAnnotation],
) -> Result<(String, String)> {
    let lines: Vec<&str> = source.lines().collect();
    let total_lines = lines.len();

    let mut accepted_strikes: Vec<(usize, usize)> = Vec::new();
    let mut inserts: BTreeMap<usize, Vec<&str>> = BTreeMap::new();

    let mut accepted: Vec<_> = annotations.iter().filter(|ann| ann.decision == Decision::Accepted).collect();
    accepted.sort_by_key(|ann| (ann.created_at, ann.id.as_str()));
    for ann in accepted {
        match ann.op {
            ReviewOp::Comment => {
                // Comments are always stripped from the finalized output.
            }
            ReviewOp::Strike => {
                if ann.line_start == 0
                    || ann.line_end < ann.line_start
                    || ann.line_end > total_lines
                {
                    return Err(Error::Invalid);
                }
                accepted_strikes.push((ann.line_start, ann.line_end));
            }
            ReviewOp::Insert => {
                if ann.line_start > total_lines || ann.line_end != ann.line_start {
                    return Err(Error::Invalid);
                }
                let text = ann.text.as_deref().ok_or(Error::Invalid)?;
                if text.is_empty() {
                    return Err(Error::Invalid);
                }
                inserts.entry(ann.line_start).or_default().push(text);
            }
        }
    }

    accepted_strikes.sort_unstable();
    for pair in accepted_strikes.windows(2) {
        if pair[0].1 >= pair[1].0 {
            return Err(Error::Conflict);
        }
    }

    let mut struck = vec![false; total_lines];
    for (start, end) in accepted_strikes {
        for flag in &mut struck[(start - 1)..end] {
            *flag = true;
        }
    }

    let mut out: Vec<String> = Vec::with_capacity(total_lines + inserts.len());
    if let Some(top_inserts) = inserts.get(&0) {
        for text in top_inserts {
            out.push((*text).to_owned());
        }
    }
    for (idx, line) in lines.iter().enumerate() {
        let line_no = idx + 1;
        if !struck[idx] {
            out.push((*line).to_owned());
        }
        if let Some(after_inserts) = inserts.get(&line_no) {
            for text in after_inserts {
                out.push((*text).to_owned());
            }
        }
    }

    let mut final_markdown = out.join("\n");
    if !out.is_empty() && source.ends_with('\n') { final_markdown.push('\n'); }
    let sha = digest(&final_markdown);
    Ok((final_markdown, sha))
}

#[cfg(test)]
mod properties;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateHandover {
    work_id: String,
    title: String,
    source_markdown: String,
    #[serde(default)]
    recall_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AnnotateRequest {
    op: ReviewOp,
    line_start: usize,
    line_end: usize,
    #[serde(default)]
    text: Option<String>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum DecideValue {
    Accepted,
    Rejected,
}

impl DecideValue {
    fn as_decision(self) -> Decision {
        match self {
            Self::Accepted => Decision::Accepted,
            Self::Rejected => Decision::Rejected,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DecisionItem {
    id: String,
    decision: DecideValue,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DecideRequest {
    decisions: Vec<DecisionItem>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FinalizeRequest {}

fn load_annotations(
    conn: &Connection,
    project: &str,
    work_id: &str,
) -> Result<Vec<HandoverAnnotation>> {
    let mut stmt = conn.prepare(
        "SELECT ann_id,op,line_start,line_end,text,author,decision,created_at
         FROM handover_annotations
         WHERE project_id=?1 AND work_id=?2
         ORDER BY created_at ASC, ann_id ASC",
    )?;
    let rows = stmt
        .query_map(params![project, work_id], |row| {
            let op_str: String = row.get(1)?;
            let dec_str: String = row.get(6)?;
            let op = ReviewOp::parse(&op_str).ok_or(rusqlite::Error::InvalidQuery)?;
            let decision = Decision::parse(&dec_str).ok_or(rusqlite::Error::InvalidQuery)?;
            let start = usize::try_from(row.get::<_, i64>(2)?)
                .map_err(|_| rusqlite::Error::InvalidQuery)?;
            let end = usize::try_from(row.get::<_, i64>(3)?)
                .map_err(|_| rusqlite::Error::InvalidQuery)?;
            Ok(HandoverAnnotation {
                id: row.get(0)?,
                op,
                line_start: start,
                line_end: end,
                text: row.get(4)?,
                author: row.get(5)?,
                decision,
                created_at: row.get(7)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

fn load_handover(conn: &Connection, project: &str, work_id: &str) -> Result<Option<HandoverDoc>> {
    if !slug(work_id) {
        return Err(Error::Invalid);
    }
    let row = conn
        .query_row(
            "SELECT project_id,work_id,title,author,source_markdown,recall_ids,status,final_markdown,final_sha256,created_at,updated_at
             FROM handover_docs WHERE project_id=?1 AND work_id=?2",
            params![project, work_id],
            |r| {
                let status_str: String = r.get(6)?;
                let status =
                    HandoverStatus::parse(&status_str).ok_or(rusqlite::Error::InvalidQuery)?;
                let recalls_raw: String = r.get(5)?;
                let recall_ids: Vec<String> =
                    serde_json::from_str(&recalls_raw).unwrap_or_default();
                Ok(HandoverDoc {
                    project_id: r.get(0)?,
                    work_id: r.get(1)?,
                    title: r.get(2)?,
                    author: r.get(3)?,
                    source_markdown: r.get(4)?,
                    recall_ids,
                    status,
                    annotations: Vec::new(),
                    final_markdown: r.get(7)?,
                    final_sha256: r.get(8)?,
                    created_at: r.get(9)?,
                    updated_at: r.get(10)?,
                })
            },
        )
        .optional()?;
    let Some(mut doc) = row else {
        return Ok(None);
    };
    doc.annotations = load_annotations(conn, project, work_id)?;
    Ok(Some(doc))
}

fn verify_doc_safe(app: &App, project: &str, doc: &HandoverDoc) -> Result<()> {
    app.safe(Some(project), &doc.work_id)?;
    app.safe(Some(project), &doc.title)?;
    app.safe(Some(project), &doc.author)?;
    app.safe(Some(project), &doc.source_markdown)?;
    for id in &doc.recall_ids {
        app.safe(Some(project), id)?;
    }
    if let Some(final_md) = doc.final_markdown.as_deref() {
        app.safe(Some(project), final_md)?;
    }
    for ann in &doc.annotations {
        app.safe(Some(project), &ann.author)?;
        if let Some(text) = ann.text.as_deref() {
            app.safe(Some(project), text)?;
        }
    }
    Ok(())
}

fn check_handover_guard(
    app: &App,
    caller: &Identity,
    headers: &HeaderMap,
    project: &str,
    member: &str,
    work_id: &str,
    action: &str,
) -> std::result::Result<(guard::GuardDecision, bool), ApiError> {
    let confirmed = guard::confirmed_header(caller, headers);
    let decision = app.evaluate_guard(&ActionContext {
        ts: now_sql(),
        actor: member,
        project_id: project,
        work_id: Some(work_id),
        surface: Surface::Handover,
        action,
        target: work_id,
        is_write_or_egress: true,
        is_read: false,
        is_authorized_project: true,
        confirmed,
    })?;
    if decision.verdict == Verdict::Block || (decision.verdict == Verdict::Confirm && !confirmed) {
        let _ = app.record_guard_decision(
            project,
            member,
            Some(work_id),
            Surface::Handover,
            action,
            work_id,
            &decision,
            None,
        );
        return Err(ApiError::Guard(decision));
    }
    Ok((decision, confirmed))
}

fn audit_handover_allowed(
    app: &App,
    project: &str,
    member: &str,
    work_id: &str,
    action: &str,
    decision: guard::GuardDecision,
    confirmed: bool,
) {
    let mut flags = decision.risk_flags;
    if decision.verdict == Verdict::Confirm && confirmed {
        flags.push("confirmed_by_human".into());
    }
    let _ = app.record_audit_raw(
        project,
        member,
        Some(work_id),
        Surface::Handover,
        action,
        work_id,
        &flags,
        Verdict::Allow,
        &decision.detail,
    );
}

const MAX_INLINE_ANNOTATIONS: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct HandoverCreateReceipt {
    pub project_id: String,
    pub work_id: String,
    pub title: String,
    pub author: String,
    pub status: HandoverStatus,
    pub recall_ids: Vec<String>,
    pub annotation_count: usize,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct HandoverAnnotateReceipt {
    pub project_id: String,
    pub work_id: String,
    pub status: HandoverStatus,
    pub annotation_id: String,
    pub annotation: HandoverAnnotation,
    pub annotation_count: usize,
    pub pending_count: usize,
    pub updated_at: i64,
}

impl App {
    pub(crate) fn read_handover_for_mcp(&self, project: &str, work_id: &str) -> Result<Value> {
        let doc = {
            let db = self.0.database.lock()?;
            load_handover(&db, project, work_id)?.ok_or(Error::NotFound)?
        };
        verify_doc_safe(self, project, &doc)?;
        let body = doc.final_markdown.as_deref().unwrap_or(&doc.source_markdown);
        let spill = recall::spill_or_inline(
            self,
            project,
            RecallKind::Handover,
            Some(work_id),
            body,
            DEFAULT_SPILL_THRESHOLD,
        )?;
        let annotation_count = doc.annotations.len();
        let pending_count = doc
            .annotations
            .iter()
            .filter(|a| a.decision == Decision::Pending)
            .count();
        let anns_json = serde_json::to_string(&doc.annotations).map_err(|_| Error::Storage)?;
        let mut val = if spill.spilled {
            json!({
                "project_id": doc.project_id,
                "work_id": doc.work_id,
                "title": doc.title,
                "author": doc.author,
                "status": doc.status,
                "recall_ids": doc.recall_ids,
                "final_sha256": doc.final_sha256,
                "created_at": doc.created_at,
                "updated_at": doc.updated_at,
                "spilled": true,
                "recall_id": spill.recall_id,
                "summary": spill.summary,
                "total_bytes": spill.total_bytes,
                "sha256": spill.sha256,
            })
        } else {
            let mut v = serde_json::to_value(&doc).map_err(|_| Error::Storage)?;
            if let Some(obj) = v.as_object_mut() {
                obj.insert("spilled".into(), Value::Bool(false));
            }
            v
        };
        let obj = val.as_object_mut().ok_or(Error::Storage)?;
        obj.insert("annotation_count".into(), json!(annotation_count));
        obj.insert("pending_count".into(), json!(pending_count));
        if annotation_count > MAX_INLINE_ANNOTATIONS || anns_json.len() > DEFAULT_SPILL_THRESHOLD {
            let (payload, truncated) = if anns_json.len() <= recall::MAX_RECALL_BODY {
                (anns_json, false)
            } else {
                let mut bounded = Vec::new();
                let mut size = 2usize;
                for ann in &doc.annotations {
                    let encoded = serde_json::to_string(ann).map_err(|_| Error::Storage)?;
                    if size + encoded.len() + 1 > recall::MAX_RECALL_BODY {
                        break;
                    }
                    size += encoded.len() + 1;
                    bounded.push(ann);
                }
                (
                    serde_json::to_string(&bounded).map_err(|_| Error::Storage)?,
                    true,
                )
            };
            let ann_spill = recall::spill_or_inline(
                self,
                project,
                RecallKind::Handover,
                Some(work_id),
                &payload,
                0,
            )?;
            obj.insert("annotations".into(), json!([]));
            obj.insert("annotations_spilled".into(), Value::Bool(true));
            obj.insert("annotations_recall_id".into(), json!(ann_spill.recall_id));
            obj.insert("annotations_total_bytes".into(), json!(ann_spill.total_bytes));
            obj.insert("annotations_sha256".into(), json!(ann_spill.sha256));
            if truncated {
                obj.insert("annotations_truncated".into(), Value::Bool(true));
            }
        } else {
            obj.insert("annotations".into(), json!(doc.annotations));
            obj.insert("annotations_spilled".into(), Value::Bool(false));
        }
        Ok(val)
    }

    pub(crate) fn list_handover_summaries_for_mcp(
        &self,
        project: &str,
        limit: usize,
    ) -> Result<Vec<HandoverSummary>> {
        let clamped = limit.clamp(1, 50);
        let fetch = (clamped * 2).min(100) as i64;
        let db = self.0.database.lock()?;
        let mut stmt = db.prepare(
            "SELECT d.project_id, d.work_id, d.title, d.author, d.status, d.final_sha256, d.created_at, d.updated_at,
                    (SELECT count(*) FROM handover_annotations a WHERE a.project_id=d.project_id AND a.work_id=d.work_id),
                    (SELECT count(*) FROM handover_annotations a WHERE a.project_id=d.project_id AND a.work_id=d.work_id AND a.decision='pending')
             FROM handover_docs d
             WHERE d.project_id=?1
             ORDER BY d.updated_at DESC, d.work_id DESC
             LIMIT ?2",
        )?;
        let rows = stmt
            .query_map(params![project, fetch], |row| {
                let status_str: String = row.get(4)?;
                let status =
                    HandoverStatus::parse(&status_str).ok_or(rusqlite::Error::InvalidQuery)?;
                Ok(HandoverSummary {
                    project_id: row.get(0)?,
                    work_id: row.get(1)?,
                    title: row.get(2)?,
                    author: row.get(3)?,
                    status,
                    final_sha256: row.get(5)?,
                    created_at: row.get(6)?,
                    updated_at: row.get(7)?,
                    annotation_count: usize::try_from(row.get::<_, i64>(8)?).unwrap_or(0),
                    pending_count: usize::try_from(row.get::<_, i64>(9)?).unwrap_or(0),
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows
            .into_iter()
            .filter(|item| {
                self.safe(
                    Some(project),
                    &format!("{}\n{}\n{}", item.work_id, item.title, item.author),
                )
                .is_ok()
            })
            .take(clamped)
            .collect())
    }

    pub(crate) fn create_handover_for_mcp(
        &self,
        project: &str,
        member: &str,
        work_id: &str,
        title: String,
        source_markdown: String,
        recall_ids: Vec<String>,
    ) -> Result<HandoverCreateReceipt> {
        let now = now_sql();
        let recalls_json = serde_json::to_string(&recall_ids).map_err(|_| Error::Storage)?;
        let mut db = self.0.database.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(existing) = load_handover(&tx, project, work_id)? {
            if existing.author == member
                && existing.title == title
                && existing.source_markdown == source_markdown
                && existing.recall_ids == recall_ids
                && existing.status == HandoverStatus::Draft
            {
                verify_doc_safe(self, project, &existing)?;
                return Ok(HandoverCreateReceipt {
                    project_id: existing.project_id,
                    work_id: existing.work_id,
                    title: existing.title,
                    author: existing.author,
                    status: existing.status,
                    recall_ids: existing.recall_ids,
                    annotation_count: existing.annotations.len(),
                    created_at: existing.created_at,
                    updated_at: existing.updated_at,
                });
            }
            return Err(Error::Conflict);
        }
        tx.execute(
            "INSERT INTO handover_docs(project_id,work_id,title,author,source_markdown,recall_ids,status,created_at,updated_at)
             VALUES (?1,?2,?3,?4,?5,?6,'draft',?7,?7)",
            params![
                project,
                work_id,
                title,
                member,
                source_markdown,
                recalls_json,
                now,
            ],
        )?;
        tx.commit()?;
        Ok(HandoverCreateReceipt {
            project_id: project.to_owned(),
            work_id: work_id.to_owned(),
            title,
            author: member.to_owned(),
            status: HandoverStatus::Draft,
            recall_ids,
            annotation_count: 0,
            created_at: now,
            updated_at: now,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn annotate_handover_for_mcp(
        &self,
        project: &str,
        member: &str,
        work_id: &str,
        op: ReviewOp,
        line_start: usize,
        line_end: usize,
        stored_text: Option<String>,
    ) -> Result<HandoverAnnotateReceipt> {
        let now = now_sql();
        let mut db = self.0.database.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing = load_handover(&tx, project, work_id)?.ok_or(Error::NotFound)?;
        verify_doc_safe(self, project, &existing)?;
        if existing.status == HandoverStatus::Finalized {
            return Err(Error::Conflict);
        }
        if existing.annotations.len() >= MAX_ANNOTATIONS {
            return Err(Error::Invalid);
        }
        let total_lines = existing.source_markdown.lines().count();
        match op {
            ReviewOp::Strike | ReviewOp::Comment => {
                if line_start == 0 || line_end < line_start || line_end > total_lines {
                    return Err(Error::Invalid);
                }
            }
            ReviewOp::Insert => {
                if line_start > total_lines || line_end != line_start {
                    return Err(Error::Invalid);
                }
            }
        }
        let next_num = existing.annotations.len() + 1;
        let ann_id = format!("ann-{next_num:04}");
        let new_ann = HandoverAnnotation {
            id: ann_id.clone(),
            op,
            line_start,
            line_end,
            text: stored_text.clone(),
            author: member.to_owned(),
            decision: Decision::Pending,
            created_at: now,
        };
        tx.execute(
            "INSERT INTO handover_annotations(project_id,work_id,ann_id,op,line_start,line_end,text,author,decision,created_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,'pending',?9)",
            params![
                project,
                work_id,
                ann_id,
                op.as_str(),
                line_start as i64,
                line_end as i64,
                stored_text,
                member,
                now,
            ],
        )?;
        tx.execute(
            "UPDATE handover_docs SET status='in_review', updated_at=?1 WHERE project_id=?2 AND work_id=?3",
            params![now, project, work_id],
        )?;
        let pending_count = existing
            .annotations
            .iter()
            .filter(|a| a.decision == Decision::Pending)
            .count()
            + 1;
        let annotation_count = existing.annotations.len() + 1;
        tx.commit()?;
        Ok(HandoverAnnotateReceipt {
            project_id: project.to_owned(),
            work_id: work_id.to_owned(),
            status: HandoverStatus::InReview,
            annotation_id: ann_id,
            annotation: new_ann,
            annotation_count,
            pending_count,
            updated_at: now,
        })
    }
}

fn authorize_handover(
    app: &App,
    headers: &HeaderMap,
    project: &str,
    permission: Permission,
    action: &str,
    work_id: Option<&str>,
) -> std::result::Result<Identity, ApiError> {
    let caller = app.identity(headers)?;
    if !app.0.access.authorized(&caller, project, permission) {
        if let Some(member) = caller.member() {
            guard::record_denied_probe(
                app,
                project,
                member,
                work_id,
                Surface::Handover,
                action,
                work_id.unwrap_or(project),
                &["cross_project_denied", "cross_project_probe"],
                "cross_project_403",
            );
        }
        return Err(Error::Forbidden.into());
    }
    Ok(caller)
}

fn check_handover_read_guard(
    app: &App,
    caller: &Identity,
    headers: &HeaderMap,
    project: &str,
    member: &str,
    work_id: Option<&str>,
    action: &str,
) -> std::result::Result<(guard::GuardDecision, bool), ApiError> {
    let confirmed = guard::confirmed_header(caller, headers);
    let target = work_id.unwrap_or(project);
    let decision = app.evaluate_guard(&ActionContext {
        ts: now_sql(),
        actor: member,
        project_id: project,
        work_id,
        surface: Surface::Handover,
        action,
        target,
        is_write_or_egress: false,
        is_read: true,
        is_authorized_project: true,
        confirmed,
    })?;
    if decision.verdict == Verdict::Block || (decision.verdict == Verdict::Confirm && !confirmed) {
        let _ = app.record_guard_decision(
            project,
            member,
            work_id,
            Surface::Handover,
            action,
            target,
            &decision,
            None,
        );
        return Err(ApiError::Guard(decision));
    }
    Ok((decision, confirmed))
}

async fn list_handovers(
    State(app): State<App>,
    Path(project): Path<String>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, ApiError> {
    let caller =
        authorize_handover(&app, &headers, &project, Permission::Read, "handover_list", None)?;
    let member = caller.member().ok_or(Error::Forbidden)?;
    let (decision, confirmed) =
        check_handover_read_guard(&app, &caller, &headers, &project, member, None, "handover_list")?;
    let handovers = {
        let db = app.0.database.lock()?;
        let mut stmt = db.prepare(
            "SELECT d.project_id, d.work_id, d.title, d.author, d.status, d.final_sha256, d.created_at, d.updated_at,
                    (SELECT count(*) FROM handover_annotations a WHERE a.project_id=d.project_id AND a.work_id=d.work_id),
                    (SELECT count(*) FROM handover_annotations a WHERE a.project_id=d.project_id AND a.work_id=d.work_id AND a.decision='pending')
             FROM handover_docs d
             WHERE d.project_id=?1
             ORDER BY d.updated_at DESC, d.work_id DESC
             LIMIT 100",
        )?;
        let rows = stmt
            .query_map([&project], |row| {
                let status_str: String = row.get(4)?;
                let status =
                    HandoverStatus::parse(&status_str).ok_or(rusqlite::Error::InvalidQuery)?;
                Ok(HandoverSummary {
                    project_id: row.get(0)?,
                    work_id: row.get(1)?,
                    title: row.get(2)?,
                    author: row.get(3)?,
                    status,
                    final_sha256: row.get(5)?,
                    created_at: row.get(6)?,
                    updated_at: row.get(7)?,
                    annotation_count: usize::try_from(row.get::<_, i64>(8)?).unwrap_or(0),
                    pending_count: usize::try_from(row.get::<_, i64>(9)?).unwrap_or(0),
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter()
            .filter(|item| {
                app.safe(Some(&project), &format!("{}\n{}", item.work_id, item.title))
                    .is_ok()
            })
            .collect::<Vec<_>>()
    };
    let mut flags = decision.risk_flags;
    if decision.verdict == Verdict::Confirm && confirmed {
        flags.push("confirmed_by_human".into());
    }
    let _ = app.record_audit_raw(
        &project,
        member,
        None,
        Surface::Handover,
        "handover_list",
        &project,
        &flags,
        Verdict::Allow,
        &format!("count={}", handovers.len()),
    );
    Ok(Json(json!({ "handovers": handovers })))
}

async fn get_handover(
    State(app): State<App>,
    Path((project, work_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> std::result::Result<Json<HandoverDoc>, ApiError> {
    let caller = authorize_handover(
        &app,
        &headers,
        &project,
        Permission::Read,
        "handover_get",
        Some(&work_id),
    )?;
    let member = caller.member().ok_or(Error::Forbidden)?;
    let (decision, confirmed) = check_handover_read_guard(
        &app,
        &caller,
        &headers,
        &project,
        member,
        Some(&work_id),
        "handover_get",
    )?;
    let doc = {
        let db = app.0.database.lock()?;
        load_handover(&db, &project, &work_id)?.ok_or(Error::NotFound)?
    };
    verify_doc_safe(&app, &project, &doc)?;
    audit_handover_allowed(
        &app,
        &project,
        member,
        &work_id,
        "handover_get",
        decision,
        confirmed,
    );
    Ok(Json(doc))
}

async fn create_handover(
    State(app): State<App>,
    Path(project): Path<String>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> std::result::Result<(StatusCode, Json<HandoverDoc>), ApiError> {
    write_intent(&headers)?;
    let caller =
        authorize_handover(&app, &headers, &project, Permission::Write, "create", None)?;
    let member = caller.member().ok_or(Error::Forbidden)?;
    let input: CreateHandover = decode(payload)?;
    if !slug(&input.work_id)
        || input.title.trim().is_empty()
        || input.title.len() > 240
        || input.source_markdown.trim().is_empty()
        || input.source_markdown.len() > MAX_SOURCE_MARKDOWN
        || input.recall_ids.len() > MAX_RECALL_IDS
        || input.recall_ids.iter().any(|id| !recall::valid_recall_id(id))
    {
        return Err(Error::Invalid.into());
    }
    let safe_check = (|| -> Result<()> {
        app.safe(Some(&project), &input.work_id)?;
        app.safe(Some(&project), &input.title)?;
        app.safe(Some(&project), &input.source_markdown)?;
        for id in &input.recall_ids {
            app.safe(Some(&project), id)?;
        }
        Ok(())
    })();
    if let Err(err) = safe_check {
        if err == Error::Forbidden {
            guard::record_denied_probe(
                &app,
                &project,
                member,
                Some(&input.work_id),
                Surface::Handover,
                "create",
                &input.work_id,
                &["sensitive_probe"],
                "privacy_rejected",
            );
        }
        return Err(err.into());
    }
    let (decision, confirmed) =
        check_handover_guard(&app, &caller, &headers, &project, member, &input.work_id, "create")?;

    let now = now_sql();
    let recalls_json = serde_json::to_string(&input.recall_ids).map_err(|_| Error::Storage)?;
    let doc = {
        let mut db = app.0.database.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(existing) = load_handover(&tx, &project, &input.work_id)? {
            if existing.author == member
                && existing.title == input.title
                && existing.source_markdown == input.source_markdown
                && existing.recall_ids == input.recall_ids
                && existing.status == HandoverStatus::Draft
            {
                existing
            } else {
                return Err(Error::Conflict.into());
            }
        } else {
            tx.execute(
                "INSERT INTO handover_docs(project_id,work_id,title,author,source_markdown,recall_ids,status,created_at,updated_at)
                 VALUES (?1,?2,?3,?4,?5,?6,'draft',?7,?7)",
                params![
                    project,
                    input.work_id,
                    input.title,
                    member,
                    input.source_markdown,
                    recalls_json,
                    now,
                ],
            )?;
            tx.commit()?;
            HandoverDoc {
                project_id: project.clone(),
                work_id: input.work_id.clone(),
                title: input.title,
                author: member.to_owned(),
                source_markdown: input.source_markdown,
                recall_ids: input.recall_ids,
                status: HandoverStatus::Draft,
                annotations: Vec::new(),
                final_markdown: None,
                final_sha256: None,
                created_at: now,
                updated_at: now,
            }
        }
    };
    audit_handover_allowed(&app, &project, member, &doc.work_id, "create", decision, confirmed);
    Ok((StatusCode::CREATED, Json(doc)))
}

async fn annotate_handover(
    State(app): State<App>,
    Path((project, work_id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> std::result::Result<(StatusCode, Json<HandoverDoc>), ApiError> {
    write_intent(&headers)?;
    let caller = authorize_handover(
        &app,
        &headers,
        &project,
        Permission::Write,
        "annotate",
        Some(&work_id),
    )?;
    let Identity::Member(member) = &caller else {
        return Err(Error::Forbidden.into());
    };
    if !slug(&work_id) {
        return Err(Error::Invalid.into());
    }
    let input: AnnotateRequest = decode(payload)?;
    let (decision, confirmed) =
        check_handover_guard(&app, &caller, &headers, &project, member, &work_id, "annotate")?;

    let now = now_sql();
    let doc = {
        let mut db = app.0.database.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing = load_handover(&tx, &project, &work_id)?.ok_or(Error::NotFound)?;
        if existing.status == HandoverStatus::Finalized {
            return Err(Error::Conflict.into());
        }
        if existing.annotations.len() >= MAX_ANNOTATIONS {
            return Err(Error::Invalid.into());
        }
        let total_lines = existing.source_markdown.lines().count();
        let stored_text = match input.op {
            ReviewOp::Strike => {
                if input.line_start == 0
                    || input.line_end < input.line_start
                    || input.line_end > total_lines
                {
                    return Err(Error::Invalid.into());
                }
                if input
                    .text
                    .as_deref()
                    .is_some_and(|t| !t.trim().is_empty())
                {
                    return Err(Error::Invalid.into());
                }
                None
            }
            ReviewOp::Comment => {
                if input.line_start == 0
                    || input.line_end < input.line_start
                    || input.line_end > total_lines
                {
                    return Err(Error::Invalid.into());
                }
                let text = input
                    .text
                    .as_deref()
                    .filter(|t| !t.trim().is_empty() && t.len() <= MAX_COMMENT_TEXT)
                    .ok_or(Error::Invalid)?;
                if let Err(err) = app.safe(Some(&project), text) {
                    drop(tx);
                    drop(db);
                    if err == Error::Forbidden {
                        guard::record_denied_probe(
                            &app,
                            &project,
                            &member,
                            Some(&work_id),
                            Surface::Handover,
                            "annotate",
                            &work_id,
                            &["sensitive_probe"],
                            "privacy_rejected",
                        );
                    }
                    return Err(err.into());
                }
                Some(text.to_owned())
            }
            ReviewOp::Insert => {
                if input.line_start > total_lines || input.line_end != input.line_start {
                    return Err(Error::Invalid.into());
                }
                let text = input
                    .text
                    .as_deref()
                    .filter(|t| !t.trim().is_empty() && t.len() <= MAX_INSERT_TEXT)
                    .ok_or(Error::Invalid)?;
                if let Err(err) = app.safe(Some(&project), text) {
                    drop(tx);
                    drop(db);
                    if err == Error::Forbidden {
                        guard::record_denied_probe(
                            &app,
                            &project,
                            &member,
                            Some(&work_id),
                            Surface::Handover,
                            "annotate",
                            &work_id,
                            &["sensitive_probe"],
                            "privacy_rejected",
                        );
                    }
                    return Err(err.into());
                }
                Some(text.to_owned())
            }
        };
        let next_num = existing.annotations.len() + 1;
        let ann_id = format!("ann-{next_num:04}");
        tx.execute(
            "INSERT INTO handover_annotations(project_id,work_id,ann_id,op,line_start,line_end,text,author,decision,created_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,'pending',?9)",
            params![
                project,
                work_id,
                ann_id,
                input.op.as_str(),
                input.line_start as i64,
                input.line_end as i64,
                stored_text,
                member,
                now,
            ],
        )?;
        tx.execute(
            "UPDATE handover_docs SET status='in_review', updated_at=?1 WHERE project_id=?2 AND work_id=?3",
            params![now, project, work_id],
        )?;
        let updated = load_handover(&tx, &project, &work_id)?.ok_or(Error::Storage)?;
        tx.commit()?;
        updated
    };
    audit_handover_allowed(&app, &project, &member, &work_id, "annotate", decision, confirmed);
    Ok((StatusCode::CREATED, Json(doc)))
}

async fn decide_handover(
    State(app): State<App>,
    Path((project, work_id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> std::result::Result<Json<HandoverDoc>, ApiError> {
    write_intent(&headers)?;
    let caller = authorize_handover(
        &app,
        &headers,
        &project,
        Permission::Write,
        "decide",
        Some(&work_id),
    )?;
    let Identity::Member(member) = &caller else {
        return Err(Error::Forbidden.into());
    };
    if !slug(&work_id) {
        return Err(Error::Invalid.into());
    }
    let input: DecideRequest = decode(payload)?;
    if input.decisions.is_empty() || input.decisions.len() > MAX_ANNOTATIONS {
        return Err(Error::Invalid.into());
    }
    for item in &input.decisions {
        if !slug(&item.id) {
            return Err(Error::Invalid.into());
        }
    }
    let (decision, confirmed) =
        check_handover_guard(&app, &caller, &headers, &project, member, &work_id, "decide")?;

    let now = now_sql();
    let doc = {
        let mut db = app.0.database.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing = load_handover(&tx, &project, &work_id)?.ok_or(Error::NotFound)?;
        if existing.status == HandoverStatus::Finalized {
            return Err(Error::Conflict.into());
        }
        for item in &input.decisions {
            let changed = tx.execute(
                "UPDATE handover_annotations SET decision=?1
                 WHERE project_id=?2 AND work_id=?3 AND ann_id=?4",
                params![
                    item.decision.as_decision().as_str(),
                    project,
                    work_id,
                    item.id,
                ],
            )?;
            if changed != 1 {
                return Err(Error::NotFound.into());
            }
        }
        tx.execute(
            "UPDATE handover_docs SET status='in_review', updated_at=?1 WHERE project_id=?2 AND work_id=?3",
            params![now, project, work_id],
        )?;
        let updated = load_handover(&tx, &project, &work_id)?.ok_or(Error::Storage)?;
        tx.commit()?;
        updated
    };
    audit_handover_allowed(&app, &project, &member, &work_id, "decide", decision, confirmed);
    Ok(Json(doc))
}

async fn finalize_handover(
    State(app): State<App>,
    Path((project, work_id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> std::result::Result<Json<HandoverDoc>, ApiError> {
    write_intent(&headers)?;
    let caller = authorize_handover(
        &app,
        &headers,
        &project,
        Permission::Write,
        "finalize",
        Some(&work_id),
    )?;
    let Identity::Member(member) = &caller else {
        return Err(Error::Forbidden.into());
    };
    if !slug(&work_id) {
        return Err(Error::Invalid.into());
    }
    let _: FinalizeRequest = decode(payload)?;
    let (decision, confirmed) =
        check_handover_guard(&app, &caller, &headers, &project, member, &work_id, "finalize")?;

    let now = now_sql();
    let (doc, newly_finalized) = {
        let mut db = app.0.database.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing = load_handover(&tx, &project, &work_id)?.ok_or(Error::NotFound)?;
        if existing.status == HandoverStatus::Finalized {
            verify_doc_safe(&app, &project, &existing)?;
            (existing, false)
        } else {
            let (final_md, final_sha) =
                finalize_markdown(&existing.source_markdown, &existing.annotations)?;
            app.safe(Some(&project), &final_md)?;
            tx.execute(
                "UPDATE handover_docs
                 SET status='finalized', final_markdown=?1, final_sha256=?2, updated_at=?3
                 WHERE project_id=?4 AND work_id=?5",
                params![final_md, final_sha, now, project, work_id],
            )?;
            tell_project(&app, &tx, &project, LinkKind::HandoverFinalized, &work_id)?;
            let updated = load_handover(&tx, &project, &work_id)?.ok_or(Error::Storage)?;
            tx.commit()?;
            (updated, true)
        }
    };
    if newly_finalized {
        app.0.link_changed.send_replace(());
    }
    audit_handover_allowed(&app, &project, &member, &work_id, "finalize", decision, confirmed);
    Ok(Json(doc))
}

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route(
            "/v1/projects/{project}/handovers",
            get(list_handovers).post(create_handover),
        )
        .route(
            "/v1/projects/{project}/handovers/{work_id}",
            get(get_handover),
        )
        .route(
            "/v1/projects/{project}/handovers/{work_id}/annotate",
            post(annotate_handover),
        )
        .route(
            "/v1/projects/{project}/handovers/{work_id}/decide",
            post(decide_handover),
        )
        .route(
            "/v1/projects/{project}/handovers/{work_id}/finalize",
            post(finalize_handover),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ann(
        id: &str,
        op: ReviewOp,
        line_start: usize,
        line_end: usize,
        text: Option<&str>,
        decision: Decision,
    ) -> HandoverAnnotation {
        HandoverAnnotation {
            id: id.into(),
            op,
            line_start,
            line_end,
            text: text.map(str::to_owned),
            author: "alice".into(),
            decision,
            created_at: 1,
        }
    }

    #[test]
    fn finalize_applies_accepted_strikes_and_inserts_and_strips_comments() {
        let src = "line 1\nline 2\nline 3\nline 4";
        let anns = vec![
            ann("ann-0001", ReviewOp::Insert, 0, 0, Some("# Top Header"), Decision::Accepted),
            ann("ann-0002", ReviewOp::Strike, 2, 2, None, Decision::Accepted),
            ann("ann-0003", ReviewOp::Insert, 2, 2, Some("line 2 replaced"), Decision::Accepted),
            ann("ann-0004", ReviewOp::Comment, 1, 1, Some("please check"), Decision::Accepted),
            ann("ann-0005", ReviewOp::Comment, 3, 3, Some("pending note"), Decision::Pending),
            ann("ann-0006", ReviewOp::Strike, 4, 4, None, Decision::Rejected),
            ann("ann-0007", ReviewOp::Insert, 4, 4, Some("pending insert"), Decision::Pending),
        ];
        let (final_md, sha) = finalize_markdown(src, &anns).unwrap();
        assert_eq!(final_md, "# Top Header\nline 1\nline 2 replaced\nline 3\nline 4");
        assert_eq!(sha, digest(&final_md));
        assert!(!final_md.contains("please check"));
        assert!(!final_md.contains("pending note"));
        assert!(!final_md.contains("pending insert"));
    }

    #[test]
    fn finalize_rejects_overlapping_accepted_strikes_only() {
        let src = "a\nb\nc\nd";
        let overlapping = vec![
            ann("ann-0001", ReviewOp::Strike, 1, 2, None, Decision::Accepted),
            ann("ann-0002", ReviewOp::Strike, 2, 3, None, Decision::Accepted),
        ];
        assert_eq!(finalize_markdown(src, &overlapping).unwrap_err(), Error::Conflict);

        // If one of the overlapping strikes is rejected, finalizing succeeds.
        let non_overlapping = vec![
            ann("ann-0001", ReviewOp::Strike, 1, 2, None, Decision::Accepted),
            ann("ann-0002", ReviewOp::Strike, 2, 3, None, Decision::Rejected),
        ];
        let (final_md, _) = finalize_markdown(src, &non_overlapping).unwrap();
        assert_eq!(final_md, "c\nd");
    }
}
