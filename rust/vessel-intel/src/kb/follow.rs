//! 知识库跟着仓库走：项目仓库默认分支上 `docs/knowledge` 换了内容，查知识前就按新内容重建这个仓库那部分索引。
//! 宿主（舰艇内核）负责从裸仓读出 Markdown；这里只认它给的路径和正文，照样过隐私检查和大小限制。

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::{Duration, Instant},
};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use super::{
    EMBED_MODEL_TAG_PREFIX, MAX_DOCUMENT, MAX_IMPORT_SECTIONS, PageVectorsOutcome, Section,
    delete_path, embedding_model_tag, existing_model_vector_dim, import_stamps,
    insert_sections_sparse, record_model_vector_dim, section_embed_input, store_import_stamp,
    valid_vector,
};
use crate::{
    App, Error, Result,
    acl::{digest, relative_path},
};

/// 一次最多收多少个文件，和手动导入一样。
const MAX_FILES: usize = 1024;
/// 持久化在 `kb_git_sources.tree` 末尾的待补向量标记：
/// 即使嵌入离线或分批后台补建中，也精确记录已入库的树号，避免「旧树 → 离线新树 → 回退旧树」误判跳过同步。
const PENDING_VEC_SUFFIX: &str = ":pending_vec";
/// 前台单个 16 段嵌入批次的独立限时（避免前台查询被慢批阻塞）。
const FOLLOW_EMBED_BATCH_TIMEOUT: Duration = Duration::from_millis(500);
/// 后台补建沿用客户端完整 2 秒单批超时上限，确保耗时 >500ms 且 <=2s 的正常慢服务可自动补齐。
const FOLLOW_BACKFILL_BATCH_TIMEOUT: Duration = Duration::from_secs(2);
/// 前台查询路径最多同步等待的向量补建预算；超出后立即落盘已完成批次并在后台续跑剩余批次。
const FOLLOW_FOREGROUND_EMBED_BUDGET: Duration = Duration::from_millis(400);
/// 每批发送给嵌入模型的段落数，与 `kb::page_vectors` 保持一致。
const FOLLOW_EMBED_BATCH_SIZE: usize = 16;

/// 宿主告诉中枢：项目仓库默认分支上 `docs/knowledge` 现在是哪棵树，以及里面的 Markdown。
pub trait KnowledgeSource: Send + Sync {
    /// 项目的仓库名，和默认分支上 `docs/knowledge` 的树号（没有这个目录时是 None）。读不到仓库时整个返回 None。
    fn knowledge_tree(&self, project: &str) -> Option<(String, Option<String>)>;
    /// 那棵树里的 Markdown：相对 `docs/knowledge` 的路径和正文。软链接、子模块、太大或不是 UTF-8 的文件不给。
    fn knowledge_documents(&self, project: &str, tree: &str) -> Result<Vec<(String, String)>>;
}

fn parse_followed_state(raw: Option<&str>) -> (Option<&str>, bool) {
    match raw {
        Some(value) => match value.strip_suffix(PENDING_VEC_SUFFIX) {
            Some(tree_key) => (Some(tree_key), true),
            None => (Some(value), false),
        },
        None => (None, false),
    }
}

/// 读取指定文档中模型标识与当前嵌入模型一致的历史段落向量，
/// 按完整嵌入输入（`trail.join(" > ") + "\n" + body`）索引，支持逐段精确复用。
fn load_reusable_section_vectors(
    conn: &Connection,
    project: &str,
    path: &str,
    policy: &str,
    model_tag: &str,
    prior_stamp: Option<&str>,
) -> Result<BTreeMap<String, Vec<f32>>> {
    let legacy_policy_match = prior_stamp
        .is_some_and(|stamp| stamp.starts_with(&format!("git:{policy}:")));
    let mut stmt = conn.prepare_cached(
        "SELECT s.id, s.trail, s.body, s.vector,
                (SELECT term FROM kb_tree_terms WHERE section_id=s.id AND project_id=s.project_id AND term LIKE ?3 LIMIT 1)
         FROM kb_sections AS s
         WHERE s.project_id=?1 AND s.path=?2 AND s.vector IS NOT NULL",
    )?;
    let rows = stmt
        .query_map(
            params![project, path, format!("{EMBED_MODEL_TAG_PREFIX}%")],
            |row| {
                Ok((
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                ))
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut reusable = BTreeMap::new();
    for (trail_raw, body, vec_raw, stored_tag) in rows {
        let model_matches = match stored_tag.as_deref() {
            Some(tag) => tag == model_tag,
            None => legacy_policy_match,
        };
        if !model_matches {
            continue;
        }
        let Ok(trail) = serde_json::from_str::<Vec<String>>(&trail_raw) else {
            continue;
        };
        let Ok(vector) = serde_json::from_str::<Vec<f32>>(&vec_raw) else {
            continue;
        };
        if !valid_vector(&vector) {
            continue;
        }
        reusable.insert(section_embed_input(&trail, &body), vector);
    }
    Ok(reusable)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BackfillStep {
    Continue,
    Finished,
    Superseded,
    RetryableFail,
    Stop,
}

impl App {
    pub(crate) fn kb_follow_lock(&self, project: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut map = self
            .0
            .kb_follow_locks
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        map.entry(project.to_owned())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    pub(crate) fn embed_cooling_down(&self) -> bool {
        self.0
            .embed_backoff
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_cooling_down()
    }

    pub(crate) fn fg_query_embed_cooling_down(&self) -> bool {
        self.0
            .embed_backoff
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_fg_query_cooling_down()
    }

    pub(crate) fn note_fg_query_embed_timeout(&self) {
        self.0
            .embed_backoff
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .note_fg_query_timeout();
    }

    pub(crate) fn note_fg_query_embed_success(&self) {
        self.0
            .embed_backoff
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .note_fg_query_success();
        self.0.kb_backfill_wake.notify_waiters();
    }

    pub(crate) fn embed_cooldown_remaining(&self) -> Option<Duration> {
        self.0
            .embed_backoff
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cooldown_remaining()
    }

    #[cfg(test)]
    pub(crate) fn set_embed_retry_override_for_test(&self, delay: Option<Duration>) {
        self.0
            .embed_backoff
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_test_retry_override(delay);
    }

    pub(crate) fn note_embed_failure(&self) {
        self.0
            .embed_backoff
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .note_failure();
    }

    pub(crate) fn note_embed_success(&self) {
        self.0
            .embed_backoff
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .note_success();
        self.0.kb_backfill_wake.notify_waiters();
    }

    #[cfg(test)]
    pub(crate) fn reset_embed_backoff(&self) {
        self.note_embed_success();
    }

    /// Re-verify repo authorization (`public_engineering` + repo allowlist) AND current
    /// `import_policy` (privacy policy digest + sorted foreign project labels + embedding model).
    /// Returns `Err(Error::Forbidden)` when the project/repo left public scope, and
    /// `Err(Error::Conflict)` when the privacy/cross-project policy changed mid-sync.
    fn ensure_follow_policy(&self, project: &str, repo: &str, expected_policy: &str) -> Result<()> {
        if !self
            .0
            .access
            .project(project)
            .is_some_and(|info| info.public_engineering && info.repos.iter().any(|r| r == repo))
        {
            return Err(Error::Forbidden);
        }
        if self.import_policy(project)? != expected_policy {
            return Err(Error::Conflict);
        }
        Ok(())
    }

    async fn current_tree(
        &self,
        source: &Arc<dyn KnowledgeSource>,
        project: &str,
    ) -> Option<(String, Option<String>, String, String)> {
        let (owned, probe) = (project.to_owned(), source.clone());
        let (repo, tree) = tokio::task::spawn_blocking(move || probe.knowledge_tree(&owned))
            .await
            .ok()??;
        if !self
            .0
            .access
            .project(project)
            .is_some_and(|info| info.public_engineering && info.repos.contains(&repo))
        {
            return None;
        }
        let policy = self.import_policy(project).ok()?;
        let key = format!("{}:{policy}", tree.as_deref().unwrap_or("none"));
        Some((repo, tree, policy, key))
    }

    /// 后台逐批（16 段）补建当前已入库树中的缺失向量，每批完成立即通过短事务落盘，
    /// 既保证进程退出或中段失败不丢前序批次成果，又通过校验 `kb_git_sources.tree` 防止覆写前台新树。
    pub(super) async fn backfill_one_followed_batch(
        &self,
        project: &str,
        repo: &str,
        key: &str,
    ) -> Result<BackfillStep> {
        let Some(model_tag) = embedding_model_tag(self.0.outbound.embedding_source()) else {
            return Ok(BackfillStep::Stop);
        };
        if !self
            .0
            .access
            .project(project)
            .is_some_and(|info| info.public_engineering && info.repos.iter().any(|r| r == repo))
        {
            return Ok(BackfillStep::Stop);
        }
        let initial_policy = self.import_policy(project)?;
        let foreign = self.other_project_labels(Some(project))?;
        let prefix = format!("{repo}/docs/knowledge/");
        let ceiling = format!("{}0", prefix.trim_end_matches('/'));
        let expected_pending = format!("{key}{PENDING_VEC_SUFFIX}");

        let (pending_rows, prior_stamps, expected_dim): (
            Vec<(i64, String, String, String)>,
            BTreeMap<String, Option<String>>,
            Option<usize>,
        ) = {
            let db = self.0.database.lock()?;
            let stored: Option<String> = db
                .query_row(
                    "SELECT tree FROM kb_git_sources WHERE project_id=?1 AND repo=?2",
                    params![project, repo],
                    |row| row.get(0),
                )
                .optional()?;
            if stored.as_deref() != Some(expected_pending.as_str()) {
                return Ok(BackfillStep::Superseded);
            }
            let expected_dim = existing_model_vector_dim(&db, project, &model_tag)?;
            let mut stmt = db.prepare_cached(
                "SELECT id, path, trail, body
                 FROM kb_sections
                 WHERE project_id=?1 AND path>=?2 AND path<?3 AND vector IS NULL
                 ORDER BY path, ordinal
                 LIMIT ?4",
            )?;
            let rows = stmt
                .query_map(
                    params![project, prefix, ceiling, FOLLOW_EMBED_BATCH_SIZE as i64],
                    |row| {
                        Ok((
                            row.get::<_, i64>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, String>(3)?,
                        ))
                    },
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let mut stamps = BTreeMap::new();
            let mut sel_stamp = db.prepare_cached(
                "SELECT stamp FROM kb_import_stamps WHERE project_id=?1 AND path=?2",
            )?;
            for (_, path, _, _) in &rows {
                if !stamps.contains_key(path) {
                    let s: Option<String> = sel_stamp
                        .query_row(params![project, path], |r| r.get(0))
                        .optional()?;
                    stamps.insert(path.clone(), s);
                }
            }
            (rows, stamps, expected_dim)
        };

        if pending_rows.is_empty() {
            let mut db = self.0.database.lock()?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let stored: Option<String> = tx
                .query_row(
                    "SELECT tree FROM kb_git_sources WHERE project_id=?1 AND repo=?2",
                    params![project, repo],
                    |row| row.get(0),
                )
                .optional()?;
            if stored.as_deref() != Some(expected_pending.as_str()) {
                return Ok(BackfillStep::Superseded);
            }
            let has_remaining: bool = tx.query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM kb_sections
                    WHERE project_id=?1 AND path>=?2 AND path<?3 AND vector IS NULL
                )",
                params![project, prefix, ceiling],
                |row| row.get(0),
            )?;
            if !has_remaining {
                tx.execute(
                    "UPDATE kb_git_sources SET tree=?1 WHERE project_id=?2 AND repo=?3 AND tree=?4",
                    params![key, project, repo, expected_pending],
                )?;
                tx.commit()?;
                return Ok(BackfillStep::Finished);
            }
            return Ok(BackfillStep::Continue);
        }

        // Re-check every pending path and section using the EXACT shared `check_section_embed_safe`
        // validator BEFORE sending a single byte to the local embedding service. Any document that
        // now violates policy is purged ONLY inside an immediate tx after verifying BOTH the
        // document stamp AND every triggering row still match verbatim (so a concurrent manual
        // import replacing the path with a clean document is NEVER deleted!).
        let mut rejected_rows: BTreeMap<String, Vec<(i64, String, String)>> = BTreeMap::new();
        let mut batch_pages: Vec<Section> = Vec::with_capacity(pending_rows.len());
        for (id, path, trail_raw, body) in &pending_rows {
            let Ok(trail) = serde_json::from_str::<Vec<String>>(trail_raw) else {
                return Ok(BackfillStep::Stop);
            };
            let rel_ok = path.strip_prefix(&prefix).is_some_and(|rel| {
                relative_path(rel)
                    && rel.ends_with(".md")
                    && self.0.privacy.check(rel, &foreign).is_ok()
            });
            let section_ok = self
                .check_section_embed_safe(path, &trail, body, &foreign)
                .is_ok();
            if !rel_ok || !section_ok {
                rejected_rows
                    .entry(path.clone())
                    .or_default()
                    .push((*id, trail_raw.clone(), body.clone()));
            } else {
                batch_pages.push((trail, body.clone()));
            }
        }
        if !rejected_rows.is_empty() {
            return self.purge_rejected_followed_paths(
                project,
                repo,
                key,
                &expected_pending,
                &rejected_rows,
                &prior_stamps,
            );
        }

        match self.ensure_follow_policy(project, repo, &initial_policy) {
            Ok(()) => {}
            Err(Error::Forbidden) => return Ok(BackfillStep::Stop),
            Err(Error::Conflict) => return Ok(BackfillStep::Superseded),
            Err(e) => return Err(e),
        }

        let (computed, batch_dim) = match tokio::time::timeout(
            FOLLOW_BACKFILL_BATCH_TIMEOUT,
            self.page_vectors(&batch_pages),
        )
        .await
        {
            Ok(PageVectorsOutcome::Ok { vectors, dim })
                if vectors.len() == batch_pages.len()
                    && expected_dim.is_none_or(|exp| exp == dim) =>
            {
                (vectors, dim)
            }
            _ => {
                self.note_embed_failure();
                return Ok(BackfillStep::RetryableFail);
            }
        };

        let mut db = self.0.database.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        match self.ensure_follow_policy(project, repo, &initial_policy) {
            Ok(()) => {}
            Err(Error::Forbidden) => return Ok(BackfillStep::Stop),
            Err(Error::Conflict) => return Ok(BackfillStep::Superseded),
            Err(e) => return Err(e),
        }
        let stored: Option<String> = tx
            .query_row(
                "SELECT tree FROM kb_git_sources WHERE project_id=?1 AND repo=?2",
                params![project, repo],
                |row| row.get(0),
            )
            .optional()?;
        if stored.as_deref() != Some(expected_pending.as_str()) {
            return Ok(BackfillStep::Superseded);
        }
        if let Some(live_dim) = existing_model_vector_dim(&tx, project, &model_tag)? {
            record_model_vector_dim(&tx, &model_tag, live_dim)?;
            if live_dim != batch_dim {
                tx.commit()?;
                drop(db);
                self.note_embed_failure();
                return Ok(BackfillStep::RetryableFail);
            }
        }

        let (has_remaining, updated_rows): (bool, usize) = {
            // `kb_import_update` trigger deletes `kb_import_stamps` whenever `kb_sections` is
            // updated. Snapshot ALL existing stamps (both `:pending` placeholders and legacy `git:`
            // stamps) for the touched paths before filling NULL vectors and restore them in the
            // same tx so pure vector backfill never causes a false `Error::Conflict` in a
            // concurrent foreground tree switch.
            let mut preserved_stamps: Vec<(String, String, u32)> = Vec::new();
            {
                let mut touched_paths = BTreeSet::new();
                for (_, path, _, _) in &pending_rows {
                    touched_paths.insert(path.as_str());
                }
                let mut sel_stamp = tx.prepare_cached(
                    "SELECT stamp, sections FROM kb_import_stamps WHERE project_id=?1 AND path=?2",
                )?;
                for path in touched_paths {
                    if let Some((stamp, sections)) = sel_stamp
                        .query_row(params![project, path], |r| {
                            Ok((r.get::<_, String>(0)?, r.get::<_, u32>(1)?))
                        })
                        .optional()?
                    {
                        preserved_stamps.push((path.to_owned(), stamp, sections));
                    }
                }
            }

            let mut upd_sec = tx.prepare_cached(
                "UPDATE kb_sections SET vector=?1
                 WHERE id=?2 AND project_id=?3 AND path=?4 AND trail=?5 AND body=?6 AND vector IS NULL",
            )?;
            let mut upd_compact = tx.prepare_cached(
                "INSERT OR REPLACE INTO kb_vector_values(section_id, vector) VALUES (?1, ?2)",
            )?;
            let mut del_tags = tx.prepare_cached(
                "DELETE FROM kb_tree_terms WHERE section_id=?1 AND project_id=?2 AND term LIKE ?3",
            )?;
            let mut ins_tag = tx.prepare_cached(
                "INSERT OR IGNORE INTO kb_tree_terms(section_id, project_id, term, weight) VALUES (?1, ?2, ?3, 0)",
            )?;
            let tag_pat = format!("{EMBED_MODEL_TAG_PREFIX}%");

            let mut updated_rows = 0usize;
            for ((id, path, trail_raw, body), vec) in pending_rows.iter().zip(computed.iter()) {
                if !valid_vector(vec) {
                    return Ok(BackfillStep::Stop);
                }
                let stored_vec = serde_json::to_string(vec).map_err(|_| Error::Invalid)?;
                let updated = upd_sec.execute(params![stored_vec, id, project, path, trail_raw, body])?;
                if updated == 1 {
                    updated_rows += 1;
                    let bytes: Vec<u8> = vec.iter().flat_map(|n| n.to_le_bytes()).collect();
                    upd_compact.execute(params![id, bytes])?;
                    del_tags.execute(params![id, project, tag_pat])?;
                    ins_tag.execute(params![id, project, model_tag])?;
                    record_model_vector_dim(&tx, &model_tag, batch_dim)?;
                }
            }

            if !preserved_stamps.is_empty() {
                let mut ins_stamp = tx.prepare_cached(
                    "INSERT OR IGNORE INTO kb_import_stamps(project_id, path, stamp, sections)
                     VALUES (?1, ?2, ?3, ?4)",
                )?;
                for (path, stamp, sections) in preserved_stamps {
                    ins_stamp.execute(params![project, path, stamp, sections])?;
                }
            }

            let has_remaining: bool = tx.query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM kb_sections
                    WHERE project_id=?1 AND path>=?2 AND path<?3 AND vector IS NULL
                )",
                params![project, prefix, ceiling],
                |row| row.get(0),
            )?;
            (has_remaining, updated_rows)
        };
        if !has_remaining {
            tx.execute(
                "UPDATE kb_git_sources SET tree=?1 WHERE project_id=?2 AND repo=?3 AND tree=?4",
                params![key, project, repo, expected_pending],
            )?;
        }
        tx.commit()?;
        drop(db);
        if updated_rows > 0 {
            self.note_embed_success();
        }
        Ok(if has_remaining {
            BackfillStep::Continue
        } else {
            BackfillStep::Finished
        })
    }

    /// 立即写事务内条件剔除后台复核不合规的旧路径：
    /// 必须同时验证树键、`kb_import_stamps.stamp` 与全部触发拒绝的 `(id, path, trail, body, vector IS NULL)`
    /// 行均未变动才执行 `delete_path`；若并发手动导入已替换该路径，保留新合规文档并返回 `Continue` 重读。
    pub(super) fn purge_rejected_followed_paths(
        &self,
        project: &str,
        repo: &str,
        key: &str,
        expected_pending: &str,
        rejected_rows: &BTreeMap<String, Vec<(i64, String, String)>>,
        prior_stamps: &BTreeMap<String, Option<String>>,
    ) -> Result<BackfillStep> {
        let prefix = format!("{repo}/docs/knowledge/");
        let ceiling = format!("{}0", prefix.trim_end_matches('/'));
        let mut db = self.0.database.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let stored: Option<String> = tx
            .query_row(
                "SELECT tree FROM kb_git_sources WHERE project_id=?1 AND repo=?2",
                params![project, repo],
                |row| row.get(0),
            )
            .optional()?;
        if stored.as_deref() != Some(expected_pending) {
            return Ok(BackfillStep::Superseded);
        }
        for (bad_path, triggers) in rejected_rows {
            let current_stamp: Option<String> = tx
                .query_row(
                    "SELECT stamp FROM kb_import_stamps WHERE project_id=?1 AND path=?2",
                    params![project, bad_path],
                    |r| r.get(0),
                )
                .optional()?;
            let expected_stamp = prior_stamps.get(bad_path).and_then(|s| s.as_deref());
            if current_stamp.as_deref() != expected_stamp {
                continue;
            }
            let mut all_triggers_present = true;
            for (id, trail_raw, body) in triggers {
                let exists: bool = tx.query_row(
                    "SELECT EXISTS(
                        SELECT 1 FROM kb_sections
                        WHERE id=?1 AND project_id=?2 AND path=?3 AND trail=?4 AND body=?5 AND vector IS NULL
                    )",
                    params![id, project, bad_path, trail_raw, body],
                    |r| r.get(0),
                )?;
                if !exists {
                    all_triggers_present = false;
                    break;
                }
            }
            if all_triggers_present {
                delete_path(&tx, project, bad_path)?;
            }
        }
        let has_remaining: bool = tx.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM kb_sections
                WHERE project_id=?1 AND path>=?2 AND path<?3 AND vector IS NULL
            )",
            params![project, prefix, ceiling],
            |row| row.get(0),
        )?;
        if !has_remaining {
            tx.execute(
                "UPDATE kb_git_sources SET tree=?1 WHERE project_id=?2 AND repo=?3 AND tree=?4",
                params![key, project, repo, expected_pending],
            )?;
            tx.commit()?;
            return Ok(BackfillStep::Finished);
        }
        tx.commit()?;
        Ok(BackfillStep::Continue)
    }

    /// 启动按项目独立去重的后台向量补建任务：
    /// - 通过单互斥态 `kb_backfill_state` 原子去重并登记锁占用期间收到的新树重跑请求，绝不阻塞前台
    ///   `follow_repository`，也不会在旧任务退出交错窗口（无论旧任务尚未退出还是刚退出释放槽位）
    ///   丢失新树补建唤醒；
    /// - 冷却期间等待仅持 `Weak<Core>`，即使任务在空闲态启动后首批失败或启动后才进入冷却，也保留
    ///   有限次（最多 4 轮）冷却重试，服务恢复后无需再次查询即可自动补齐，长故障下仍有界退出；
    /// - 每批 16 段计算完成即落盘，遇前台切树自动放弃旧批并立即续查新树待补状态。
    pub(super) fn spawn_kb_backfill(&self, project: &str, source: Arc<dyn KnowledgeSource>) {
        const MAX_BACKFILL_COOLDOWN_WAITS: u8 = 4;
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        {
            let Ok(mut st) = self.0.kb_backfill_state.lock() else {
                return;
            };
            if let Some(rerun) = st.get_mut(project) {
                *rerun = true;
                drop(st);
                self.0.kb_backfill_wake.notify_waiters();
                return;
            }
            st.insert(project.to_owned(), false);
        }
        let weak_core = Arc::downgrade(&self.0);
        let project = project.to_owned();
        tokio::spawn(async move {
            struct BackfillSlotGuard {
                core: std::sync::Weak<crate::Core>,
                project: String,
                released: bool,
            }
            impl Drop for BackfillSlotGuard {
                fn drop(&mut self) {
                    if !self.released
                        && let Some(core) = self.core.upgrade()
                        && let Ok(mut st) = core.kb_backfill_state.lock()
                    {
                        st.remove(&self.project);
                    }
                }
            }
            let mut guard = BackfillSlotGuard {
                core: weak_core.clone(),
                project: project.clone(),
                released: false,
            };
            let mut cooldown_waits = 0u8;
            loop {
                let Some(core) = weak_core.upgrade() else {
                    guard.released = true;
                    break;
                };
                let app = App(core);
                let mut retry_after_cooldown = false;
                loop {
                    if app.0.outbound.embedding_source().is_none() {
                        break;
                    }
                    if app.embed_cooling_down() {
                        retry_after_cooldown = true;
                        break;
                    }
                    let Some((repo, _tree, _policy, key)) =
                        app.current_tree(&source, &project).await
                    else {
                        break;
                    };
                    let Ok(raw) = app.followed(&project, &repo) else {
                        break;
                    };
                    let (indexed_key, pending_vec) = parse_followed_state(raw.as_deref());
                    if indexed_key != Some(key.as_str()) || !pending_vec {
                        break;
                    }
                    match app.backfill_one_followed_batch(&project, &repo, &key).await {
                        Ok(BackfillStep::Continue) => {
                            cooldown_waits = 0;
                            continue;
                        }
                        Ok(BackfillStep::Finished) => {
                            cooldown_waits = 0;
                            let _ = app.announce_knowledge(&project);
                            break;
                        }
                        Ok(BackfillStep::Superseded) => continue,
                        Ok(BackfillStep::RetryableFail) => {
                            #[cfg(test)]
                            {
                                let hook = app
                                    .0
                                    .kb_backfill_after_retryable_fail
                                    .lock()
                                    .ok()
                                    .and_then(|mut g| g.take());
                                if let Some(cb) = hook {
                                    cb();
                                }
                            }
                            retry_after_cooldown = true;
                            break;
                        }
                        Ok(BackfillStep::Stop) | Err(_) => break,
                    }
                }
                // 原子检查在途期间是否收到新的切树补建请求，或当前任务因嵌入冷却待有限次续补：
                // - 收到显式新树重跑请求时重置有限次冷却重试计数；
                // - 等待冷却前释放强引用 `App`，仅保留 `Weak<Core>` 与预先注册的 `notified()` 唤醒。
                let wake_arc = app.0.kb_backfill_wake.clone();
                let wake = wake_arc.notified();
                tokio::pin!(wake);
                wake.as_mut().enable();
                let wait_cooldown = {
                    let Ok(mut st) = app.0.kb_backfill_state.lock() else {
                        break;
                    };
                    let has_rerun = st.get(&project).copied() == Some(true);
                    if has_rerun {
                        st.insert(project.clone(), false);
                        cooldown_waits = 0;
                    }
                    if has_rerun || retry_after_cooldown {
                        if let Some(rem) = app.embed_cooldown_remaining() {
                            if cooldown_waits < MAX_BACKFILL_COOLDOWN_WAITS {
                                Some(rem)
                            } else {
                                st.remove(&project);
                                guard.released = true;
                                break;
                            }
                        } else if has_rerun {
                            None
                        } else if cooldown_waits < MAX_BACKFILL_COOLDOWN_WAITS {
                            cooldown_waits = cooldown_waits.saturating_add(1);
                            None
                        } else {
                            st.remove(&project);
                            guard.released = true;
                            break;
                        }
                    } else {
                        st.remove(&project);
                        guard.released = true;
                        break;
                    }
                };
                if let Some(wait) = wait_cooldown {
                    drop(app);
                    let slept_full = tokio::select! {
                        () = tokio::time::sleep(wait) => true,
                        () = wake => false,
                    };
                    if slept_full {
                        cooldown_waits = cooldown_waits.saturating_add(1);
                    }
                }
            }
        });
    }

    /// 检查已启用嵌入的项目在当前仓库路径前缀下是否仍存在旧版遗留的空向量段落；
    /// 若存在且 `kb_git_sources.tree` 尚未带 `:pending_vec` 标记，则原子补记 `:pending_vec`
    /// 以便后台自动补齐旧版空向量。
    fn mark_followed_pending_if_legacy_null_vectors(
        &self,
        project: &str,
        repo: &str,
        key: &str,
    ) -> Result<bool> {
        if self.0.outbound.embedding_source().is_none() {
            return Ok(false);
        }
        let prefix = format!("{repo}/docs/knowledge/");
        let ceiling = format!("{}0", prefix.trim_end_matches('/'));
        let mut db = self.0.database.lock()?;
        let has_null: bool = db.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM kb_sections
                WHERE project_id=?1 AND path>=?2 AND path<?3 AND vector IS NULL
            )",
            params![project, prefix, ceiling],
            |row| row.get(0),
        )?;
        if !has_null {
            return Ok(false);
        }
        let pending_tree = format!("{key}{PENDING_VEC_SUFFIX}");
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let updated = tx.execute(
            "UPDATE kb_git_sources SET tree=?1 WHERE project_id=?2 AND repo=?3 AND tree=?4",
            params![pending_tree, project, repo, key],
        )?;
        tx.commit()?;
        Ok(updated > 0)
    }

    /// 查知识前先跟上仓库。跟不上（读不到仓库、出错、和别的导入撞车）就照用旧索引，不挡查询。
    /// - 按项目独立加锁；
    /// - 已有当前树词法索引但待补向量（含旧版升级遗留空向量）时，直接触发后台补建并立即放行前台查询；
    /// - 新树同步在前台预算内按批保留已算向量，超出预算后落盘词法+已完成批次并转后台续补。
    pub(crate) async fn follow_repository(&self, project: &str) {
        let Some(source) = self.0.knowledge.clone() else {
            return;
        };
        let Some((repo, _, _, key)) = self.current_tree(&source, project).await else {
            return;
        };
        if let Ok(raw) = self.followed(project, &repo) {
            let (indexed_key, pending_vec) = parse_followed_state(raw.as_deref());
            if indexed_key == Some(key.as_str()) {
                let needs_backfill = pending_vec
                    || self
                        .mark_followed_pending_if_legacy_null_vectors(project, &repo, &key)
                        .unwrap_or(false);
                if needs_backfill {
                    self.spawn_kb_backfill(project, source);
                }
                return;
            }
        }
        const MAX_FOLLOW_RESYNC_ATTEMPTS: usize = 3;
        let project_lock = self.kb_follow_lock(project);
        let _serial = project_lock.lock().await;
        for _attempt in 0..MAX_FOLLOW_RESYNC_ATTEMPTS {
            // 拿到项目锁后（以及策略变动中止重跑时）重读仓库树号与最新隐私策略，
            // 避免并发请求或规则变更把旧策略放行的正文送往嵌入或覆写回旧树。
            let Some((repo, tree, policy, key)) = self.current_tree(&source, project).await else {
                return;
            };
            if let Ok(raw) = self.followed(project, &repo) {
                let (indexed_key, pending_vec) = parse_followed_state(raw.as_deref());
                if indexed_key == Some(key.as_str()) {
                    let needs_backfill = pending_vec
                        || self
                            .mark_followed_pending_if_legacy_null_vectors(project, &repo, &key)
                            .unwrap_or(false);
                    drop(_serial);
                    if needs_backfill {
                        self.spawn_kb_backfill(project, source);
                    }
                    return;
                }
            }
            let documents = match tree {
                None => Vec::new(),
                Some(tree) => {
                    let owned = project.to_owned();
                    let src = source.clone();
                    match tokio::task::spawn_blocking(move || src.knowledge_documents(&owned, &tree))
                        .await
                    {
                        Ok(Ok(documents)) => documents,
                        _ => return,
                    }
                }
            };
            let foreground_deadline = Some(Instant::now() + FOLLOW_FOREGROUND_EMBED_BUDGET);
            match self
                .replace_followed(project, &repo, documents, &policy, &key, foreground_deadline)
                .await
            {
                Ok(still_pending_vec) => {
                    let _ = self.announce_knowledge(project);
                    drop(_serial);
                    if still_pending_vec {
                        self.spawn_kb_backfill(project, source);
                    }
                    return;
                }
                Err(Error::Conflict) => {
                    // 策略/跨项目标签变化或并发导入撞车：中止旧批次并按最新规则重新同步。
                    continue;
                }
                Err(_) => return,
            }
        }
    }

    /// 上次跟到的树号（带隐私规则摘要与可选 `:pending_vec` 标记）。
    pub(super) fn followed(&self, project: &str, repo: &str) -> Result<Option<String>> {
        let db = self.0.database.lock()?;
        Ok(db
            .query_row(
                "SELECT tree FROM kb_git_sources WHERE project_id=?1 AND repo=?2",
                params![project, repo],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// 按仓库给的整份 `docs/knowledge` 替换这个仓库那部分索引：没变的文件不动，删掉的从索引里去掉。
    /// 单个文件不合规（太大、带私密内容）就跳过它，不挡别的文件。
    /// 返回 `Ok(true)` 表示仍有段落待后台补建向量，返回 `Ok(false)` 表示全部向量已完成（或未配置嵌入模型）。
    pub(super) async fn replace_followed(
        &self,
        project: &str,
        repo: &str,
        documents: Vec<(String, String)>,
        policy: &str,
        key: &str,
        foreground_deadline: Option<Instant>,
    ) -> Result<bool> {
        if documents.len() > MAX_FILES {
            return Err(Error::Invalid);
        }
        self.ensure_follow_policy(project, repo, policy)?;
        let prefix = format!("{repo}/docs/knowledge/");
        let ceiling = format!("{}0", prefix.trim_end_matches('/'));
        let model_tag = embedding_model_tag(self.0.outbound.embedding_source());
        let requires_embeddings = model_tag.is_some();

        let (previous, paths_with_null_vec, mut expected_dim) = {
            let db = self.0.database.lock()?;
            let prev = import_stamps(&db, project, &prefix, &ceiling)?;
            let null_paths: BTreeSet<String> = if requires_embeddings {
                let mut stmt = db.prepare_cached(
                    "SELECT DISTINCT path FROM kb_sections
                     WHERE project_id=?1 AND path>=?2 AND path<?3 AND vector IS NULL",
                )?;
                stmt.query_map(params![project, prefix, ceiling], |row| row.get(0))?
                    .collect::<rusqlite::Result<BTreeSet<String>>>()?
            } else {
                BTreeSet::new()
            };
            let dim = match model_tag.as_deref() {
                Some(tag) => existing_model_vector_dim(&db, project, tag)?,
                None => None,
            };
            (prev, null_paths, dim)
        };
        let mut seen = BTreeSet::new();
        let mut pending: Vec<(String, Vec<Section>, String, BTreeMap<String, Vec<f32>>)> = vec![];
        let mut total = 0;

        for (relative, markdown) in documents {
            if !relative_path(&relative)
                || !relative.ends_with(".md")
                || markdown.len() > MAX_DOCUMENT
                || self.safe(Some(project), &relative).is_err()
            {
                continue;
            }
            let name = format!("{prefix}{relative}");
            let stamp = format!("git:{policy}:{}", digest(&markdown));
            if let Some((prior, count)) = previous.get(&name)
                && *prior == stamp
                && !paths_with_null_vec.contains(&name)
            {
                total += usize::try_from(*count).map_err(|_| Error::Storage)?;
                seen.insert(name);
                continue;
            }
            let Ok(pages) = self.checked_pages(project, &name, &markdown) else {
                continue;
            };
            total += pages.len();
            if total > MAX_IMPORT_SECTIONS {
                return Err(Error::Invalid);
            }
            let reusable = if let Some(tag) = model_tag.as_deref() {
                let prior_stamp = previous.get(&name).map(|(s, _)| s.as_str());
                let db = self.0.database.lock()?;
                load_reusable_section_vectors(&db, project, &name, policy, tag, prior_stamp)?
            } else {
                BTreeMap::new()
            };
            seen.insert(name.clone());
            pending.push((name, pages, stamp, reusable));
        }

        let mut indexed: Vec<(String, Vec<Section>, Vec<Option<Vec<f32>>>, String)> = vec![];
        let mut embed_failed_in_batch = self.embed_cooling_down();
        let mut foreground_budget_exhausted = false;
        let mut computed_any_fresh_vectors = false;

        for (name, pages, stamp, reusable) in pending {
            let mut section_vectors: Vec<Option<Vec<f32>>> = vec![None; pages.len()];
            let mut missing_indices = Vec::new();
            let mut missing_pages = Vec::new();

            if requires_embeddings {
                for (idx, (trail, body)) in pages.iter().enumerate() {
                    let input_key = section_embed_input(trail, body);
                    if let Some(vec) = reusable
                        .get(&input_key)
                        .filter(|v| expected_dim.is_none_or(|d| v.len() == d))
                    {
                        if expected_dim.is_none() {
                            expected_dim = Some(vec.len());
                        }
                        section_vectors[idx] = Some(vec.clone());
                    } else {
                        missing_indices.push(idx);
                        missing_pages.push((trail.clone(), body.clone()));
                    }
                }

                if !missing_pages.is_empty() && !embed_failed_in_batch && !foreground_budget_exhausted {
                    // 按 16 段分批计算，同时受剩余前台预算硬上限约束；
                    // 若因剩余前台预算耗尽提前中止当前批，直接交棒给后台续补，绝不误触发全局退避。
                    let mut batch_start = 0;
                    while batch_start < missing_pages.len() {
                        let (batch_timeout, budget_limited) = match foreground_deadline {
                            Some(deadline) => {
                                let Some(remaining) = deadline.checked_duration_since(Instant::now())
                                else {
                                    foreground_budget_exhausted = true;
                                    break;
                                };
                                if remaining.is_zero() {
                                    foreground_budget_exhausted = true;
                                    break;
                                }
                                if remaining < FOLLOW_EMBED_BATCH_TIMEOUT {
                                    (remaining, true)
                                } else {
                                    (FOLLOW_EMBED_BATCH_TIMEOUT, false)
                                }
                            }
                            None => (FOLLOW_EMBED_BATCH_TIMEOUT, false),
                        };
                        let batch_end = (batch_start + FOLLOW_EMBED_BATCH_SIZE).min(missing_pages.len());
                        let batch_pages = &missing_pages[batch_start..batch_end];
                        let batch_indices = &missing_indices[batch_start..batch_end];
                        // 每批发送给嵌入服务前实时复核仓库公开授权与当前隐私策略（含跨项目保护标签），
                        // 防止前一批等待期间项目退出公开范围或策略收紧后，后续批次继续把旧规则正文外发。
                        self.ensure_follow_policy(project, repo, policy)?;
                        match tokio::time::timeout(
                            batch_timeout,
                            self.page_vectors(batch_pages),
                        )
                        .await
                        {
                            Ok(PageVectorsOutcome::Ok { vectors: computed, dim })
                                if computed.len() == batch_pages.len()
                                    && expected_dim.is_none_or(|exp| exp == dim) =>
                            {
                                expected_dim = Some(dim);
                                computed_any_fresh_vectors = true;
                                for (&slot_idx, vec) in batch_indices.iter().zip(computed) {
                                    section_vectors[slot_idx] = Some(vec);
                                }
                            }
                            Err(_) if budget_limited => {
                                foreground_budget_exhausted = true;
                                break;
                            }
                            _ => {
                                self.note_embed_failure();
                                embed_failed_in_batch = true;
                                break;
                            }
                        }
                        batch_start = batch_end;
                    }
                }
            }

            indexed.push((name, pages, section_vectors, stamp));
        }

        let mut db = self.0.database.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        self.ensure_follow_policy(project, repo, policy)?;
        if import_stamps(&tx, project, &prefix, &ceiling)? != previous {
            return Err(Error::Conflict);
        }
        let mut committed_dim = match model_tag.as_deref() {
            Some(tag) => {
                let dim = existing_model_vector_dim(&tx, project, tag)?;
                if let Some(d) = dim {
                    record_model_vector_dim(&tx, tag, d)?;
                }
                dim
            }
            None => None,
        };
        let stale = tx
            .prepare_cached(
                "SELECT path FROM kb_sections WHERE project_id=?1 AND path>=?2 AND path<?3
                UNION SELECT path FROM kb_import_stamps WHERE project_id=?1 AND path>=?2 AND path<?3",
            )?
            .query_map(params![project, prefix, ceiling], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for path in stale.into_iter().filter(|path| !seen.contains(path)) {
            delete_path(&tx, project, &path)?;
        }
        let mut all_embedded = true;
        let mut dim_mismatch_detected = false;
        let mut persisted_any_vectors = false;
        for (name, pages, vectors, raw_stamp) in &mut indexed {
            // 在替换事务内按当前模型与段落正文再次合并最新已落盘向量，防止后台补建恰好在
            // 前台预读与写回之间提交的同内容段落向量被旧快照覆盖丢失。
            if let Some(tag) = model_tag.as_deref()
                && vectors.iter().any(Option::is_none)
            {
                let prior_stamp = previous.get(name).map(|(s, _)| s.as_str());
                let fresh_reusable =
                    load_reusable_section_vectors(&tx, project, name, policy, tag, prior_stamp)?;
                if !fresh_reusable.is_empty() {
                    for (slot, (trail, body)) in vectors.iter_mut().zip(pages.iter()) {
                        if slot.is_none() {
                            let input_key = section_embed_input(trail, body);
                            if let Some(vec) = fresh_reusable
                                .get(&input_key)
                                .filter(|v| committed_dim.is_none_or(|d| v.len() == d))
                            {
                                *slot = Some(vec.clone());
                            }
                        }
                    }
                }
            }
            if requires_embeddings {
                for slot in vectors.iter_mut() {
                    if let Some(vec) = slot.as_ref() {
                        if !valid_vector(vec) || committed_dim.is_some_and(|d| vec.len() != d) {
                            *slot = None;
                            dim_mismatch_detected = true;
                        } else {
                            if committed_dim.is_none() {
                                committed_dim = Some(vec.len());
                            }
                            persisted_any_vectors = true;
                        }
                    }
                }
            }
            let embedded_ok = !requires_embeddings || vectors.iter().all(Option::is_some);
            if !embedded_ok {
                all_embedded = false;
            }
            delete_path(&tx, project, name)?;
            insert_sections_sparse(&tx, project, name, pages, vectors, model_tag.as_deref())?;
            // Persist the deterministic content file stamp independently of vector-pending
            // state (`kb_sections.vector IS NULL` + `:pending_vec`), so once background backfill
            // finishes all vectors, unchanged docs are not rewritten on future tree switches.
            store_import_stamp(&tx, project, name, Some(raw_stamp.as_str()), pages.len())?;
        }
        // 在同一事务中持久化实际入库词法索引的树号；若存在待补向量则附带 `:pending_vec` 标记，
        // 既保证树回退时立即重同步，又支持嵌入恢复后精准补建向量。
        let stored_tree = if all_embedded {
            key.to_owned()
        } else {
            format!("{key}{PENDING_VEC_SUFFIX}")
        };
        tx.execute(
            "INSERT INTO kb_git_sources(project_id,repo,tree) VALUES (?1,?2,?3)
            ON CONFLICT(project_id,repo) DO UPDATE SET tree=excluded.tree",
            params![project, repo, stored_tree],
        )?;
        tx.commit()?;
        drop(db);
        if dim_mismatch_detected {
            self.note_embed_failure();
        } else if computed_any_fresh_vectors && persisted_any_vectors && !embed_failed_in_batch {
            self.note_embed_success();
        }
        Ok(!all_embedded)
    }
}
