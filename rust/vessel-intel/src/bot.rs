use std::sync::LazyLock;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod prefix_tests;

use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use regex::Regex;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::OwnedSemaphorePermit;

use crate::{
    App, Error, Permission, Result,
    acl::relative_path,
    chat::{
        BOT, Message, append, checked_text, message, safe_message, tell_project, thread_exists,
    },
    components::ComponentId,
    decode,
    link::LinkKind,
    models::{Provider, canonicalize_json},
    now_sql,
    recall::{self, RecallKind},
    write_intent,
};

static MENTION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9_@])@bot(?:$|[^a-z0-9_-])").unwrap());
const RUN_LEASE: i64 = 150;

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectContext {
    repos: Vec<RepoContext>,
}

#[derive(Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
struct RepoContext {
    repo: String,
    paths: Vec<String>,
    docs: Vec<Excerpt>,
    commits: Vec<Commit>,
}

#[derive(Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
struct Excerpt {
    path: String,
    text: String,
}

#[derive(Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
struct Commit {
    sha: String,
    subject: String,
}

impl ProjectContext {
    fn canonicalize(&mut self) {
        for repo in &mut self.repos {
            repo.paths.sort();
            repo.docs.sort();
            repo.commits.sort();
        }
        self.repos.sort();
    }

    fn validate(&self, app: &App, project: &str) -> Result<String> {
        let config = app
            .0
            .access
            .project(project)
            .filter(|p| p.public_engineering)
            .ok_or(Error::Forbidden)?;
        if self.repos.len() > 15 {
            return Err(Error::Invalid);
        }
        for repo in &self.repos {
            if !config.repos.contains(&repo.repo) {
                return Err(Error::Forbidden);
            }
            if repo.paths.len() > 150 || repo.docs.len() > 12 || repo.commits.len() > 15 {
                return Err(Error::Invalid);
            }
            for path in repo.paths.iter().chain(repo.docs.iter().map(|d| &d.path)) {
                if !relative_path(path) {
                    return Err(Error::Invalid);
                }
                app.safe(Some(project), path)?;
            }
            for doc in &repo.docs {
                if !doc.path.starts_with("docs/") {
                    return Err(Error::Invalid);
                }
                checked_text(app, project, &doc.text, 3_000)?;
            }
            for commit in &repo.commits {
                if !matches!(commit.sha.len(), 40 | 64)
                    || !commit.sha.bytes().all(|b| b.is_ascii_hexdigit())
                {
                    return Err(Error::Invalid);
                }
                checked_text(app, project, &commit.subject, 300)?;
            }
        }
        let context = serde_json::to_string(self).map_err(|_| Error::Storage)?;
        if context.len() > 20_000 {
            return Err(Error::Invalid);
        }
        Ok(context)
    }
}

impl App {
    pub fn import_project_context(&self, project: &str, context: &ProjectContext) -> Result<()> {
        let context = context.validate(self, project)?;
        self.0.database.lock()?.execute("INSERT INTO project_context VALUES (?,?) ON CONFLICT(project_id) DO UPDATE SET data=excluded.data",
            params![project,context])?;
        Ok(())
    }

    pub(crate) async fn model_context(&self, project: &str, question: &str) -> Result<Value> {
        let content: Option<String> = self
            .0
            .database
            .lock()?
            .query_row(
                "SELECT data FROM project_context WHERE project_id=?",
                [project],
                |row| row.get(0),
            )
            .optional()?;
        let mut context: ProjectContext =
            serde_json::from_str(content.as_deref().unwrap_or("{\"repos\":[]}"))
                .map_err(|_| Error::Storage)?;
        context.validate(self, project)?;
        context.canonicalize();

        let knowledge_enabled = self.component_enabled(ComponentId::Knowledge);

        // Auto-spill oversized doc excerpts (> 2048 bytes) before embedding into the prompt prefix,
        // or truncate in-place when Knowledge/Recall is disabled (never writing recall_blobs).
        let mut approved_repos = Vec::with_capacity(context.repos.len());
        for repo in context.repos {
            let mut docs = Vec::with_capacity(repo.docs.len());
            for doc in repo.docs {
                if doc.text.len() > recall::DEFAULT_SPILL_THRESHOLD {
                    if knowledge_enabled {
                        let spill = recall::spill_or_inline(
                            self,
                            project,
                            RecallKind::Kb,
                            None,
                            &doc.text,
                            recall::DEFAULT_SPILL_THRESHOLD,
                        )?;
                        docs.push(json!({
                            "path": doc.path,
                            "recall_id": spill.recall_id,
                            "sha256": spill.sha256,
                            "spilled": true,
                            "text": spill.summary,
                            "total_bytes": spill.total_bytes,
                        }));
                    } else {
                        let mut end = recall::DEFAULT_SPILL_THRESHOLD.min(doc.text.len());
                        while end > 0 && !doc.text.is_char_boundary(end) {
                            end -= 1;
                        }
                        let truncated = &doc.text[..end];
                        // Re-verify privacy on the FINAL truncated slice so truncation cannot split
                        // a longer identifier and expose a standalone foreign label or fingerprint.
                        self.safe(Some(project), truncated)?;
                        docs.push(json!({
                            "path": doc.path,
                            "truncated": true,
                            "text": truncated,
                            "total_bytes": doc.text.len(),
                        }));
                    }
                } else {
                    docs.push(json!({
                        "path": doc.path,
                        "text": doc.text,
                    }));
                }
            }
            approved_repos.push(json!({
                "commits": repo.commits,
                "docs": docs,
                "paths": repo.paths,
                "repo": repo.repo,
            }));
        }
        let approved_context = canonicalize_json(&json!({ "repos": approved_repos }));

        let mut knowledge = if knowledge_enabled {
            self.search_kb(project, question, 4, None).await?
        } else {
            json!({
                "mode": "disabled",
                "hits": [],
            })
        };
        if knowledge_enabled {
            let knowledge_raw = knowledge.to_string();
            if knowledge_raw.len() > recall::DEFAULT_SPILL_THRESHOLD {
                let spill = recall::spill_or_inline(
                    self,
                    project,
                    RecallKind::Kb,
                    None,
                    &knowledge_raw,
                    recall::DEFAULT_SPILL_THRESHOLD,
                )?;
                let mode = knowledge["mode"].as_str().unwrap_or("fts5").to_owned();
                let compact_hits: Vec<Value> = knowledge["hits"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|hit| {
                        let mut entry = json!({
                            "path": hit["path"],
                            "trail": hit["trail"],
                            "excerpt": hit["excerpt"].as_str().unwrap_or("").chars().take(160).collect::<String>(),
                        });
                        if let Some(rc) = hit.get("recall_id") {
                            entry["recall_id"] = rc.clone();
                        }
                        entry
                    })
                    .collect();
                knowledge = json!({
                    "mode": mode,
                    "spilled": true,
                    "recall_id": spill.recall_id,
                    "summary": spill.summary,
                    "total_bytes": spill.total_bytes,
                    "sha256": spill.sha256,
                    "hits": compact_hits,
                });
            }
        }
        Ok(json!({
            "project_id": project,
            "approved_context": approved_context,
            "knowledge": knowledge,
            "question": question,
        }))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Run {
    message_id: i64,
    provider: Provider,
}

enum Claim {
    Previous(Message),
    Perform {
        question: String,
        attempt: i64,
        permit: OwnedSemaphorePermit,
    },
}

pub(crate) fn migrate_delivery(db: &mut Connection) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let exists: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM pragma_table_info('bot_runs') WHERE name='delivery')",
        [],
        |row| row.get(0),
    )?;
    if !exists {
        tx.execute_batch(
            "ALTER TABLE bot_runs ADD COLUMN delivery TEXT CHECK(delivery IN ('in_flight','uncertain'));
             UPDATE bot_runs SET delivery='uncertain'
             WHERE state<>'complete' AND (provider='deepseek' OR attempt>1);",
        )?;
    }
    tx.commit()?;
    Ok(())
}

fn claim(app: &App, project: &str, thread: i64, member: &str, input: &Run) -> Result<Claim> {
    let mut db = app.0.database.lock()?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let line = message(&tx, project, thread, input.message_id)?;
    if line.author != member || line.kind != "member" {
        return Err(Error::Forbidden);
    }
    if !MENTION.is_match(&line.text) {
        return Err(Error::Invalid);
    }
    checked_text(app, project, &line.text, 8_192)?;
    let now = now_sql();
    let previous = tx.query_row("SELECT state,updated,response_id,provider,delivery FROM bot_runs WHERE project_id=? AND thread_id=? AND message_id=?",
        params![project,thread,input.message_id], |row| Ok((row.get::<_, String>(0)?,row.get::<_, i64>(1)?,
            row.get::<_, Option<i64>>(2)?,row.get::<_, String>(3)?,row.get::<_, Option<String>>(4)?))).optional()?;
    if let Some((state, updated, response, provider, delivery)) = previous {
        if state == "complete" {
            if provider != input.provider.key() {
                return Err(Error::Conflict);
            }
            return Ok(Claim::Previous(safe_message(
                app,
                project,
                message(&tx, project, thread, response.ok_or(Error::Storage)?)?,
            )));
        }
        if delivery.is_some() || state == "pending" && now.saturating_sub(updated) < RUN_LEASE {
            return Err(Error::Conflict);
        }
        if state == "failed" && now.saturating_sub(updated) < 5 {
            return Err(Error::Unavailable);
        }
    }
    let recent: i64 = tx.query_row(
        "SELECT count(*) FROM bot_runs WHERE project_id=? AND updated>?",
        params![project, now - 60],
        |row| row.get(0),
    )?;
    if recent >= 6 {
        return Err(Error::Unavailable);
    }
    let permit = app
        .0
        .model_slots
        .clone()
        .try_acquire_owned()
        .map_err(|_| Error::Unavailable)?;
    let attempt = tx.query_row("INSERT INTO bot_runs(project_id,thread_id,message_id,provider,state,updated) VALUES (?,?,?,?,'pending',?)
        ON CONFLICT(project_id,thread_id,message_id) DO UPDATE SET provider=excluded.provider,state='pending',updated=excluded.updated,
        response_id=NULL,attempt=bot_runs.attempt+1 RETURNING attempt",
        params![project,thread,input.message_id,input.provider.key(),now], |row| row.get(0))?;
    tx.commit()?;
    Ok(Claim::Perform {
        question: line.text,
        attempt,
        permit,
    })
}

fn begin_paid_call(app: &App, project: &str, thread: i64, input: &Run, attempt: i64) -> Result<()> {
    let changed = app.0.database.lock()?.execute(
        "UPDATE bot_runs SET delivery='in_flight',updated=?1 WHERE project_id=?2 AND thread_id=?3
         AND message_id=?4 AND state='pending' AND attempt=?5 AND provider='deepseek' AND delivery IS NULL",
        params![now_sql(), project, thread, input.message_id, attempt],
    )?;
    if changed != 1 {
        return Err(Error::Conflict);
    }
    Ok(())
}

fn finish(
    app: &App,
    project: &str,
    thread: i64,
    input: &Run,
    attempt: i64,
    outcome: Result<String>,
) -> Result<Message> {
    let mut db = app.0.database.lock()?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    match outcome {
        Ok(text) => {
            let msg = append(&tx, project, thread, "bot", BOT, &text, None)?;
            let changed = tx.execute("UPDATE bot_runs SET state='complete',delivery=NULL,response_id=?1,updated=?2 WHERE project_id=?3 AND thread_id=?4 AND message_id=?5 AND state='pending' AND attempt=?6",
                params![msg.id,now_sql(),project,thread,input.message_id,attempt])?;
            if changed != 1 {
                return Err(Error::Conflict);
            }
            tell_project(
                app,
                &tx,
                project,
                LinkKind::ChatUpdated,
                &thread.to_string(),
            )?;
            tx.commit()?;
            app.0.link_changed.send_replace(());
            Ok(msg)
        }
        Err(cause) => {
            tx.execute("UPDATE bot_runs SET state='failed',updated=?1,
                delivery=CASE WHEN delivery='in_flight' THEN 'uncertain' ELSE delivery END
                WHERE project_id=?2 AND thread_id=?3 AND message_id=?4 AND state='pending' AND attempt=?5",
                params![now_sql(),project,thread,input.message_id,attempt])?;
            tx.commit()?;
            Err(cause)
        }
    }
}

async fn ask(
    State(app): State<App>,
    Path((project, thread)): Path<(String, i64)>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> Result<Json<Message>> {
    write_intent(&headers)?;
    let who = app.project(&headers, &project, Permission::Write)?;
    let member = who.member().ok_or(Error::Forbidden)?;
    let thread_target = thread.to_string();
    let confirmed = crate::guard::confirmed_header(&who, &headers);
    let decision = app.evaluate_guard(&crate::guard::ActionContext {
        ts: now_sql(),
        actor: member,
        project_id: &project,
        work_id: None,
        surface: crate::guard::Surface::Pod,
        action: "bot_ask",
        target: &thread_target,
        is_write_or_egress: true,
        is_read: false,
        is_authorized_project: true,
        confirmed,
    })?;
    if decision.verdict == crate::guard::Verdict::Block || decision.needs_fragment_confirmation(confirmed) {
        let _ = app.record_guard_decision(
            &project,
            member,
            None,
            crate::guard::Surface::Pod,
            "bot_ask",
            &thread_target,
            &decision,
            None,
        );
        return Err(if decision.verdict == crate::guard::Verdict::Block { Error::Forbidden } else { Error::Conflict });
    }
    let input: Run = decode(payload)?;
    if input.provider == Provider::Deepseek
        && !app
            .0
            .access
            .project(&project)
            .is_some_and(|p| p.allow_deepseek)
    {
        return Err(Error::Forbidden);
    }
    if !app.0.outbound.configured(input.provider) {
        return Err(Error::Unavailable);
    }
    let (question, attempt, permit) = match claim(&app, &project, thread, member, &input)? {
        Claim::Previous(msg) => return Ok(Json(msg)),
        Claim::Perform {
            question,
            attempt,
            permit,
        } => (question, attempt, permit),
    };
    let task = tokio::spawn(async move {
        let _permit = permit;
        let outcome = async {
            let context = app.model_context(&project, &question).await?;
            app.project(&headers, &project, Permission::Write)?;
            if input.provider == Provider::Deepseek {
                // Once the request may have reached the provider, a retry can bill twice.
                begin_paid_call(&app, &project, thread, &input, attempt)?;
            }
            let answer = app.0.outbound.answer(input.provider, context).await?;
            checked_text(&app, &project, &answer, 12_000)?;
            app.project(&headers, &project, Permission::Write)?;
            Ok(answer)
        }
        .await;
        finish(&app, &project, thread, &input, attempt, outcome)
    });
    Ok(Json(task.await.map_err(|_| Error::Unavailable)??))
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum ArtifactKind {
    Adr,
    Task,
}

impl ArtifactKind {
    fn key(self) -> &'static str {
        match self {
            Self::Adr => "adr",
            Self::Task => "task",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewArtifact {
    message_id: i64,
    kind: ArtifactKind,
    title: String,
}

#[derive(Serialize)]
struct Artifact {
    id: i64,
    kind: String,
    title: String,
    body: String,
    source_message_id: i64,
    status: &'static str,
}

fn artifact(row: &rusqlite::Row<'_>) -> rusqlite::Result<Artifact> {
    Ok(Artifact {
        id: row.get(0)?,
        kind: row.get(1)?,
        title: row.get(2)?,
        body: row.get(3)?,
        source_message_id: row.get(4)?,
        status: "draft",
    })
}

async fn materialize(
    State(app): State<App>,
    Path((project, thread)): Path<(String, i64)>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> Result<(StatusCode, Json<Artifact>)> {
    write_intent(&headers)?;
    let who = app.project(&headers, &project, Permission::Write)?;
    let member = who.member().ok_or(Error::Forbidden)?;
    let thread_target = thread.to_string();
    let confirmed = crate::guard::confirmed_header(&who, &headers);
    let decision = app.evaluate_guard(&crate::guard::ActionContext {
        ts: now_sql(),
        actor: member,
        project_id: &project,
        work_id: None,
        surface: crate::guard::Surface::Pod,
        action: "bot_materialize",
        target: &thread_target,
        is_write_or_egress: true,
        is_read: false,
        is_authorized_project: true,
        confirmed,
    })?;
    if decision.verdict == crate::guard::Verdict::Block || decision.needs_fragment_confirmation(confirmed) {
        let _ = app.record_guard_decision(
            &project,
            member,
            None,
            crate::guard::Surface::Pod,
            "bot_materialize",
            &thread_target,
            &decision,
            None,
        );
        return Err(if decision.verdict == crate::guard::Verdict::Block { Error::Forbidden } else { Error::Conflict });
    }
    let input: NewArtifact = decode(payload)?;
    checked_text(&app, &project, &input.title, 240)?;
    let mut db = app.0.database.lock()?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let src = message(&tx, &project, thread, input.message_id)?;
    if src.kind != "bot" {
        return Err(Error::Forbidden);
    }
    let body = match input.kind {
        ArtifactKind::Adr => format!(
            "## 上下文\n群聊消息 {}\n\n## 建议\n{}\n\n## 决定\n待人工确认",
            src.id, src.text
        ),
        ArtifactKind::Task => src.text,
    };
    app.safe(Some(&project), &body)?;
    let changed = tx.execute("INSERT INTO chat_artifacts(project_id,thread_id,id,message_id,kind,created_by,title,body)
        SELECT ?1,?2,coalesce(max(id),0)+1,?3,?4,?5,?6,?7 FROM chat_artifacts WHERE project_id=?1 AND thread_id=?2
        ON CONFLICT(project_id,thread_id,message_id,kind) DO NOTHING", params![project,thread,src.id,input.kind.key(),member,input.title,body])?;
    let saved = tx.query_row("SELECT id,kind,title,body,message_id FROM chat_artifacts WHERE project_id=? AND thread_id=? AND message_id=? AND kind=?",
        params![project,thread,src.id,input.kind.key()], artifact)?;
    if saved.title != input.title {
        return Err(Error::Conflict);
    }
    app.safe(Some(&project), &saved.body)?;
    if changed == 1 {
        tell_project(
            &app,
            &tx,
            &project,
            LinkKind::ArtifactCreated,
            &thread.to_string(),
        )?;
    }
    tx.commit()?;
    app.0.link_changed.send_replace(());
    Ok((StatusCode::CREATED, Json(saved)))
}

async fn artifacts(
    State(app): State<App>,
    Path((project, thread)): Path<(String, i64)>,
    headers: HeaderMap,
) -> Result<Json<Vec<Artifact>>> {
    app.project(&headers, &project, Permission::Read)?;
    let db = app.0.database.lock()?;
    thread_exists(&db, &project, thread)?;
    let rows = db.prepare("SELECT id,kind,title,body,message_id FROM chat_artifacts WHERE project_id=? AND thread_id=? ORDER BY id DESC LIMIT 50")?
        .query_map(params![project,thread], artifact)?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(Json(
        rows.into_iter()
            .filter(|row| {
                app.safe(Some(&project), &format!("{}\n{}", row.title, row.body))
                    .is_ok()
            })
            .collect(),
    ))
}

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/v1/projects/{project}/threads/{thread}/bot", post(ask))
        .route(
            "/v1/projects/{project}/threads/{thread}/artifacts",
            get(artifacts).post(materialize),
        )
}
