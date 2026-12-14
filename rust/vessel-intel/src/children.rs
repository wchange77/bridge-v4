//! A child links to one already launched root card in this project. Its immutable
//! inputs travel with the original request; liveness comes from the execution table.
use axum::http::HeaderMap;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;

use crate::{
    App, Error, Identity, PendingPodTask, Permission, Result,
    acl::relative_path,
    cards::{insert_card_tx, title_of},
    execution,
    help::{CardStatus, Details, assigned, lookup, valid_work_id},
    now_sql,
};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Parent {
    work_id: String,
    round: i64,
    head_sha: String,
    paths: Vec<String>,
    depends_on: Vec<String>,
    required: bool,
    agent: String,
}

impl Parent {
    pub(crate) fn validate(&self, app: &App, project: &str) -> Result<()> {
        if !valid_work_id(&self.work_id)
            || self.round < 1
            || self.agent != "codex"
            || !matches!(self.head_sha.len(), 40 | 64)
            || !self
                .head_sha
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || self.paths.is_empty()
            || self.paths.iter().any(|path| !relative_path(path))
            || self.depends_on.iter().any(|key| !valid_work_id(key))
            || self.depends_on.iter().collect::<BTreeSet<_>>().len() != self.depends_on.len()
        {
            return Err(Error::Invalid);
        }
        for path in &self.paths {
            app.safe(Some(project), path)?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn dispatch(
        self,
        app: &App,
        project: &str,
        issuer: &str,
        headers: &HeaderMap,
        card: &Details,
        request: (&str, &str),
        mut task: PendingPodTask,
        needs_confirmation: bool,
    ) -> Result<i64> {
        let root = {
            let db = app.0.database.lock()?;
            assigned(&db, app, project, &self.work_id, issuer)?
        };
        if root.status != CardStatus::Accepted
            || root.task != Some(true)
            || root.details.repo != card.repo
        {
            return Err(Error::Conflict);
        }
        let tasks = app.0.tasks.as_ref().ok_or(Error::Unavailable)?;
        let source = tasks.execution_source(&root.details.scope(project))?;
        // head_sha 锁定派发瞬间的父卡进度。两张卡从同一主线基线分别检出，
        // 子卡只核对自己的改动，父卡已有改动在汇总时保留。source 持锁到事务结束。
        tasks.scope_child(&mut task, &self.paths, &source.base_sha)?;
        if source.head_sha != self.head_sha {
            return Err(Error::Conflict);
        }
        if !source.paths.is_empty()
            && self
                .paths
                .iter()
                .any(|path| !source.paths.iter().any(|prefix| within(path, prefix)))
        {
            return Err(Error::Forbidden);
        }
        let mut db = app.0.database.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let who = app.project(headers, project, Permission::Write)?;
        if !matches!(&who, Identity::Link(member) if member == issuer)
            || (needs_confirmation && !crate::guard::confirmed_by_human(app, &who, headers)?)
            || !app
                .0
                .access
                .permits(&card.to_member, project, Permission::Write)
        {
            return Err(Error::Forbidden);
        }
        execution::check_parent(
            &tx,
            app,
            headers,
            project,
            &self.work_id,
            issuer,
            self.round,
        )?;
        (source.recheck)(&tx)?;
        let current = assigned(&tx, app, project, &self.work_id, issuer)?;
        if current.status != CardStatus::Accepted
            || current.details != root.details
            || parent(&tx, project, &self.work_id)?.is_some()
        {
            return Err(Error::Conflict);
        }
        // Only existing siblings may be dependencies. Edges cannot form a cycle.
        let others = children(&tx, project, &self.work_id)?;
        if self
            .depends_on
            .iter()
            .any(|id| !others.iter().any(|other| other.id == *id))
        {
            return Err(Error::Conflict);
        }
        let status = if card.to_member == issuer {
            CardStatus::Accepted
        } else {
            CardStatus::Offered
        };
        let thread = insert_card_tx(
            app,
            &tx,
            project,
            issuer,
            &title_of(&card.goal),
            card,
            status,
            Some(request),
            Some(&task),
            now_sql(),
        )?;
        tx.execute(
            "INSERT INTO card_children(project_id,work_id,parent_work_id,link) VALUES(?1,?2,?3,?4)",
            params![project, card.work_id, self.work_id, json!(self).to_string()],
        )?;
        tx.commit()?;
        Ok(thread)
    }
}

fn parent(db: &Connection, project: &str, work: &str) -> Result<Option<Parent>> {
    let raw: Option<String> = db
        .query_row(
            "SELECT link FROM card_children WHERE project_id=?1 AND work_id=?2",
            params![project, work],
            |row| row.get(0),
        )
        .optional()?;
    raw.map(|s| serde_json::from_str(&s).map_err(|_| Error::Storage))
        .transpose()
}

struct Child {
    id: String,
    parent: Parent,
    member: String,
    status: String,
    head: Option<String>,
    failed: bool,
    launched: bool,
}

impl Child {
    fn phase(&self) -> &'static str {
        if self.failed {
            "failed"
        } else if self.status == "returned" && self.head.is_some() {
            "returned"
        } else if self.launched {
            "running"
        } else {
            "queued"
        }
    }
}

fn children(db: &Connection, project: &str, root: &str) -> Result<Vec<Child>> {
    let mut statement = db.prepare(
        "SELECT c.work_id, c.link, h.to_member, h.status, json_extract(h.proof,'$.head_sha'), c.failed, e.round IS NOT NULL
         FROM card_children c JOIN help_cards h ON h.project_id=c.project_id AND h.work_id=c.work_id
         LEFT JOIN help_executions e ON e.project_id=c.project_id AND e.work_id=c.work_id
         WHERE c.project_id=?1 AND c.parent_work_id=?2 ORDER BY c.rowid",
    )?;
    let mut rows = statement.query(params![project, root])?;
    let mut result = Vec::new();
    while let Some(row) = rows.next()? {
        let parent: Parent =
            serde_json::from_str(&row.get::<_, String>(1)?).map_err(|_| Error::Storage)?;
        if parent.work_id != root {
            return Err(Error::Storage);
        }
        result.push(Child {
            id: row.get(0)?,
            parent,
            member: row.get(2)?,
            status: row.get(3)?,
            head: row.get(4)?,
            failed: row.get(5)?,
            launched: row.get(6)?,
        });
    }
    Ok(result)
}

pub(crate) fn describe(app: &App, project: &str, work: &str, doc: &mut Value) -> Result<()> {
    let db = app.0.database.lock()?;
    let visible = |id: &str| -> Result<()> {
        let card = lookup(app, &db, project, id)?.ok_or(Error::NotFound)?;
        if !card.visible(app, project) {
            return Err(Error::NotFound);
        }
        Ok(())
    };
    if let Some(link) = parent(&db, project, work)? {
        visible(&link.work_id)?;
        link.validate(app, project).map_err(|_| Error::NotFound)?;
        let group = children(&db, project, &link.work_id)?;
        let child = group
            .iter()
            .find(|row| row.id == work)
            .ok_or(Error::Storage)?;
        doc["parent"] = json!(link);
        doc["phase"] = json!(child.phase());
    } else {
        let mut result = Vec::new();
        for child in children(&db, project, work)? {
            visible(&child.id)?;
            child
                .parent
                .validate(app, project)
                .map_err(|_| Error::NotFound)?;
            result.push(json!({
                "work_id":child.id, "to_member":child.member, "status":child.status,
                "phase":child.phase(), "head_sha":child.head, "paths":child.parent.paths,
                "depends_on":child.parent.depends_on, "required":child.parent.required, "agent":child.parent.agent,
            }));
        }
        if !result.is_empty() {
            doc["children"] = Value::Array(result);
        }
    }
    Ok(())
}

fn within(path: &str, base: &str) -> bool {
    path == base
        || path
            .strip_prefix(base)
            .is_some_and(|suffix| suffix.starts_with('/'))
}

fn overlaps(a: &str, b: &str) -> bool {
    // Compare colliding worktrees conservatively. Git policy itself stays case-sensitive.
    let a = a.to_lowercase();
    let b = b.to_lowercase();
    within(&a, &b) || within(&b, &a)
}

#[cfg(test)]
#[test]
fn child_path_is_scoped_and_directory_collisions_are_symmetric() {
    assert!(within("src/lib.rs", "src"));
    assert!(!within("src", "src/lib.rs"));
    assert!(!within("Src/lib.rs", "src"));
    assert!(overlaps("Src/lib.rs", "src"));
    assert!(overlaps("src", "src/lib.rs"));
    assert!(overlaps("文档/进度", "文档/进度"));
    assert!(!overlaps("src", "src2/lib.rs"));
}

fn available(db: &Connection, project: &str, work: &str, link: &Parent, retry: bool) -> Result<()> {
    let root_open: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM help_cards WHERE project_id=?1 AND work_id=?2 AND status='accepted')",
        params![project,link.work_id], |row| row.get(0),
    )?;
    if !root_open {
        return Err(Error::Conflict);
    }
    let group = children(db, project, &link.work_id)?;
    let this = group
        .iter()
        .find(|row| row.id == work)
        .ok_or(Error::Storage)?;
    if this.failed != retry {
        return Err(Error::Conflict);
    }
    if link.depends_on.iter().any(|id| {
        !group
            .iter()
            .any(|row| row.id == *id && row.phase() == "returned")
    }) {
        return Err(Error::Conflict);
    }
    let mut active = 0;
    for other in group.iter().filter(|row| row.id != work) {
        // A prerequisite already consumed by another result cannot silently change.
        if this.phase() == "returned"
            && matches!(other.phase(), "running" | "returned")
            && other.parent.depends_on.contains(&this.id)
        {
            return Err(Error::Conflict);
        }
        if other.phase() != "running" {
            continue;
        }
        active += 1;
        if active >= 2
            || link
                .paths
                .iter()
                .any(|path| other.parent.paths.iter().any(|p| overlaps(path, p)))
        {
            return Err(Error::Conflict);
        }
    }
    Ok(())
}

pub(crate) fn launch(
    db: &Connection,
    project: &str,
    work: &str,
    agent: Option<&str>,
) -> Result<()> {
    let Some(link) = parent(db, project, work)? else {
        return Ok(());
    };
    if agent != Some("codex") || link.agent != "codex" {
        return Err(Error::Forbidden);
    }
    available(db, project, work, &link, false)
}

pub(crate) fn unlaunched(db: &Connection, project: &str, work: &str) -> Result<()> {
    if parent(db, project, work)?.is_some() {
        return Err(Error::Conflict);
    }
    Ok(())
}

pub(crate) fn failure(db: &Connection, project: &str, work: &str, failed: bool) -> Result<()> {
    let link = parent(db, project, work)?.ok_or(Error::Conflict)?;
    if !failed {
        available(db, project, work, &link, true)?;
    }
    let changed = db.execute(
        "UPDATE card_children SET failed=?3 WHERE project_id=?1 AND work_id=?2 AND failed<>?3",
        params![project, work, failed],
    )?;
    if changed != 1 {
        return Err(Error::Conflict);
    }
    Ok(())
}

fn installed(db: &Connection) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='card_children')",
        [],
        |r| r.get(0),
    )?)
}

/// Replacing already returned evidence starts work again and must not bypass the slot or dependency checks.
pub fn check_child_reopen(db: &Connection, project: &str, work: &str) -> Result<()> {
    if installed(db)?
        && let Some(link) = parent(db, project, work)?
    {
        available(db, project, work, &link, false)?;
    }
    Ok(())
}

pub(crate) fn complete(db: &Connection, project: &str, work: &str) -> Result<bool> {
    let group = children(db, project, work)?;
    if group
        .iter()
        .any(|row| row.phase() == "running" || (row.parent.required && row.phase() != "returned"))
    {
        return Err(Error::Conflict);
    }
    Ok(!group.is_empty())
}

/// Called under the same member lock as native evidence writes and merges.
pub fn check_children_for_merge(
    db: &Connection,
    project: &str,
    work: &str,
    head: &str,
) -> Result<()> {
    if !installed(db)? {
        return Ok(());
    }
    if parent(db, project, work)?.is_some() {
        return Err(Error::Conflict);
    }
    if complete(db, project, work)? {
        let confirmed: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM help_cards WHERE project_id=?1 AND work_id=?2 AND status='returned'
             AND json_extract(proof,'$.head_sha')=?3)", params![project,work,head], |row| row.get(0),
        )?;
        if !confirmed {
            return Err(Error::Conflict);
        }
    }
    Ok(())
}
