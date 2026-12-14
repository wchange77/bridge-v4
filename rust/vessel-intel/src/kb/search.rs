use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{Connection, TransactionBehavior, params, types::ValueRef};
use serde::Serialize;
use serde_json::{Value, json};

use super::{
    EMBED_MODEL_TAG_PREFIX, QueryTermGroup, embedding_model_tag, existing_model_vector_dim,
    project_has_untagged_vectors, query_term_groups, terms, tokenize, valid_vector,
};
use crate::{App, Result, Error, acl::{digest, relative_path}, recall::{self, RecallKind}};

const FTS_CANDIDATES: i64 = 4096;
// shortcut: scan vectors through 32K sections per project, use a vector index beyond this scale.
const SEMANTIC_CANDIDATES: i64 = 32768;
// Short focused queries (<= 4 terms) try AND first; longer descriptive queries use OR directly.
const SHORT_AND_TERM_LIMIT: usize = 4;

pub(super) const PAGE_RANK: &str = "WITH matches AS (
    SELECT section_id, sum(weight) AS score FROM kb_tree_terms
    WHERE project_id=?1 AND term IN (SELECT value FROM json_each(?2))
    GROUP BY section_id
) SELECT s.id FROM matches JOIN kb_sections s ON s.id=matches.section_id
WHERE s.project_id=?1 ORDER BY matches.score DESC,s.path,s.ordinal";

const PAGE_EXACT: &str = "WITH matches AS (
    SELECT posting.section_id, sum(posting.weight) AS score FROM kb_tree_terms anchor
    CROSS JOIN kb_tree_terms posting ON posting.section_id=anchor.section_id
    WHERE anchor.project_id=?1 AND anchor.term=?3 AND posting.term IN (SELECT value FROM json_each(?2))
    GROUP BY posting.section_id HAVING count(*)=?4
) SELECT s.id FROM matches JOIN kb_sections s ON s.id=matches.section_id
WHERE s.project_id=?1 ORDER BY matches.score DESC,s.path,s.ordinal";

#[derive(Serialize)]
struct Hit {
    path: String,
    trail: Vec<String>,
    excerpt: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    recall_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    spilled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    total_bytes: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sha256: Option<String>,
}

fn read_hit(row: &rusqlite::Row<'_>) -> rusqlite::Result<Hit> {
    let trail: String = row.get(1)?;
    let trail = serde_json::from_str(&trail).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, Box::new(err))
    })?;
    Ok(Hit { path:row.get(0)?, trail, excerpt:row.get(2)?, recall_id:None, spilled:None, total_bytes:None, sha256:None })
}

fn query_tokens(words: Vec<String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    words.into_iter().filter(|word| seen.insert(word.clone())).take(48).collect()
}

fn fts_quote(term: &str) -> String {
    format!("\"{}\"", term.replace('"', ""))
}

fn format_term_group_fts(group: &QueryTermGroup) -> String {
    let mut clauses: Vec<String> = group.exact_variants.iter().map(|t| fts_quote(t)).collect();
    if group.sub_parts.len() >= 2 {
        let sub = group
            .sub_parts
            .iter()
            .map(|t| fts_quote(t))
            .collect::<Vec<_>>()
            .join(" AND ");
        clauses.push(format!("({sub})"));
    }
    if clauses.len() == 1 {
        clauses.pop().unwrap_or_default()
    } else {
        format!("({})", clauses.join(" OR "))
    }
}

fn lexical_grouped_and(
    db: &Connection,
    scope: &str,
    project: &str,
    groups: &[QueryTermGroup],
) -> Result<Vec<(i64, f64)>> {
    let joined = groups
        .iter()
        .map(format_term_group_fts)
        .collect::<Vec<_>>()
        .join(" AND ");
    let expression = format!("scope:{scope} AND ({{headings body}} : ({joined}))");
    let mut stmt = db.prepare_cached("SELECT s.id,-bm25(kb_fts,3,1,0) AS score FROM kb_fts
        JOIN kb_sections s ON s.id=kb_fts.rowid WHERE kb_fts MATCH ?1 AND s.project_id=?2
        ORDER BY score DESC,s.path,s.ordinal LIMIT ?3")?;
    Ok(stmt
        .query_map(params![expression, project, FTS_CANDIDATES], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect::<rusqlite::Result<_>>()?)
}

fn lexical(db: &Connection, scope: &str, project: &str, words: &[String], join: &str) -> Result<Vec<(i64, f64)>> {
    let joined = words
        .iter()
        .map(|word| format!("\"{}\"", word.replace('"', "")))
        .collect::<Vec<_>>()
        .join(join);
    let expression = format!("scope:{scope} AND ({{headings body}} : ({joined}))");
    let mut stmt = db.prepare_cached("SELECT s.id,-bm25(kb_fts,3,1,0) AS score FROM kb_fts
        JOIN kb_sections s ON s.id=kb_fts.rowid WHERE kb_fts MATCH ?1 AND s.project_id=?2
        ORDER BY score DESC,s.path,s.ordinal LIMIT ?3")?;
    Ok(stmt.query_map(params![expression, project, FTS_CANDIDATES], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?)
}

fn cosine(query: &[f32], query_norm: f64, values: impl Iterator<Item = f32>) -> Option<f64> {
    let (mut dot, mut norm) = (0.0, 0.0);
    for (&left, right) in query.iter().zip(values) {
        let (left, right) = (f64::from(left), f64::from(right));
        dot += left * right;
        norm += right * right;
    }
    (norm.is_finite() && norm > 0.0).then(|| dot / (query_norm * norm).sqrt())
}

fn similarity(query: &[f32], query_norm: f64, stored: ValueRef<'_>) -> Option<f64> {
    match stored {
        ValueRef::Blob(raw) if raw.len() == query.len() * size_of::<f32>() => {
            let (values, _) = raw.as_chunks::<4>();
            cosine(query, query_norm, values.iter().copied().map(f32::from_le_bytes))
        }
        ValueRef::Text(raw) => {
            let values = serde_json::from_slice::<Vec<f32>>(raw).ok()?;
            if values.len() != query.len() { return None; }
            cosine(query, query_norm, values.into_iter())
        }
        _ => None,
    }
}

fn semantic_ranks(
    db: &Connection,
    project: &str,
    query: &[f32],
    model_tag: Option<&str>,
    filter: Option<&[i64]>,
    ranks: &mut BTreeMap<i64, (f64, usize)>,
) -> Result<bool> {
    let norm: f64 = query.iter().map(|&value| f64::from(value).powi(2)).sum();
    let tag_prefix = format!("{EMBED_MODEL_TAG_PREFIX}%");
    let (sql, selected) = match (filter, model_tag) {
        (Some(ids), Some(_)) => ("SELECT s.id, coalesce(v.vector,s.vector) FROM json_each(?2) c
            JOIN kb_sections s ON s.id=c.value LEFT JOIN kb_vector_values v ON v.section_id=s.id
            WHERE s.project_id=?1 AND s.vector IS NOT NULL
              AND NOT EXISTS (
                  SELECT 1 FROM kb_tree_terms mt
                  WHERE mt.section_id=s.id AND mt.project_id=s.project_id
                    AND mt.term LIKE ?4 AND mt.term!=?5
              )
            ORDER BY s.path,s.ordinal LIMIT ?3", json!(ids).to_string()),
        (None, Some(_)) => ("SELECT s.id, coalesce(v.vector,s.vector) FROM kb_sections s
            LEFT JOIN kb_vector_values v ON v.section_id=s.id
            WHERE s.project_id=?1 AND s.vector IS NOT NULL
              AND NOT EXISTS (
                  SELECT 1 FROM kb_tree_terms mt
                  WHERE mt.section_id=s.id AND mt.project_id=s.project_id
                    AND mt.term LIKE ?4 AND mt.term!=?5
              )
            ORDER BY s.path,s.ordinal LIMIT ?3", String::new()),
        (Some(ids), None) => ("SELECT s.id, coalesce(v.vector,s.vector) FROM json_each(?2) c
            JOIN kb_sections s ON s.id=c.value LEFT JOIN kb_vector_values v ON v.section_id=s.id
            WHERE s.project_id=?1 AND s.vector IS NOT NULL ORDER BY s.path,s.ordinal LIMIT ?3", json!(ids).to_string()),
        (None, None) => ("SELECT s.id, coalesce(v.vector,s.vector) FROM kb_sections s
            LEFT JOIN kb_vector_values v ON v.section_id=s.id WHERE s.project_id=?1 AND s.vector IS NOT NULL
            ORDER BY s.path,s.ordinal LIMIT ?3", String::new()),
    };
    let mut stmt = db.prepare_cached(sql)?;
    let mut rows = if let Some(tag) = model_tag {
        stmt.query(params![project, selected, SEMANTIC_CANDIDATES, tag_prefix, tag])?
    } else {
        stmt.query(params![project, selected, SEMANTIC_CANDIDATES])?
    };
    let mut semantic = false;
    let mut position = FTS_CANDIDATES as usize;
    while let Some(row) = rows.next()? {
        if let Some(similarity) = similarity(query, norm, row.get_ref(1)?) {
            semantic = true;
            if similarity > 0.0 {
                ranks.entry(row.get(0)?).or_insert((0.0, position)).0 += similarity * 0.8;
            }
        }
        position += 1;
    }
    Ok(semantic)
}

impl App {
    pub(crate) async fn search_kb(&self, project: &str, query: &str, limit: usize, work: Option<&str>) -> Result<Value> {
        let _initial_words = self.checked_query(project, query)?;
        self.follow_repository(project).await;
        // Re-check public scope AND query privacy AFTER `follow_repository` finishes (which may
        // wait on the per-project lock, read git docs, or call embeddings) so newly added
        // cross-project protection labels NEVER leak restricted query text to `outbound.embed`.
        if !self
            .0
            .access
            .project(project)
            .is_some_and(|info| info.public_engineering)
        {
            return Err(Error::Forbidden);
        }
        let words = self.checked_query(project, query)?;
        let model_tag = embedding_model_tag(self.0.outbound.embedding_source());
        let candidate_vec =
            if model_tag.is_none() || self.fg_query_embed_cooling_down() {
                None
            } else {
                match tokio::time::timeout(
                    std::time::Duration::from_millis(500),
                    self.0.outbound.embed(&[query.to_owned()]),
                )
                .await
                {
                    Ok(Some(mut batch)) if batch.len() == 1 => {
                        match batch.pop().filter(|v| valid_vector(v)) {
                            Some(valid) => Some(valid),
                            None => {
                                self.note_embed_failure();
                                None
                            }
                        }
                    }
                    Ok(_) => {
                        // Confirmed embedding service error or malformed batch response.
                        self.note_embed_failure();
                        None
                    }
                    Err(_) => {
                        // Foreground 500ms wait budget expired: degrade this query (and brief
                        // foreground query window) to lexical FTS5 WITHOUT triggering global embed
                        // cooldown so slower-but-healthy servers (within the 2s outbound client
                        // timeout) never stall background backfill for other projects.
                        self.note_fg_query_embed_timeout();
                        None
                    }
                }
            };
        let limit = limit.clamp(1, 20);
        let (semantic, hits) = {
            let mut db = self.0.database.lock()?;
            let snapshot = db.transaction_with_behavior(TransactionBehavior::Deferred)?;
            // Verify same-model dimensionality BEFORE recording success so a wrong-dimension
            // query response cannot clear global backoff set by concurrent backfill. When no
            // vectors are tagged for the active model yet, untagged legacy/manual vectors may mix
            // dimensions across documents, so keep global backoff unchanged and let
            // `semantic_ranks` filter compatible rows per section instead of sampling `LIMIT 1`.
            let verified_vec = match candidate_vec {
                Some(valid) => {
                    let model_dim = match model_tag.as_deref() {
                        Some(tag) => existing_model_vector_dim(&snapshot, project, tag)?,
                        None => None,
                    };
                    if let Some(expected) = model_dim {
                        if valid.len() != expected {
                            self.note_embed_failure();
                            None
                        } else {
                            self.note_fg_query_embed_success();
                            Some(valid)
                        }
                    } else if project_has_untagged_vectors(&snapshot, project)? {
                        Some(valid)
                    } else {
                        self.note_fg_query_embed_success();
                        Some(valid)
                    }
                }
                None => None,
            };
            let found = self.search_hits(
                &snapshot,
                project,
                query,
                &words,
                verified_vec.as_deref(),
                model_tag.as_deref(),
                limit,
            )?;
            snapshot.commit()?;
            found
        };
        let hits = self.egress_hits(project, hits, work);
        Ok(json!({"mode":if semantic {"hybrid"} else {"fts5"},"hits":hits}))
    }

    fn search_hits(
        &self,
        db: &Connection,
        project: &str,
        query: &str,
        words: &[String],
        vector: Option<&[f32]>,
        model_tag: Option<&str>,
        limit: usize,
    ) -> Result<(bool, Vec<Hit>)> {
        let scope = digest(project);
        let groups = query_term_groups(query);
        if !groups.is_empty() && groups.len() <= SHORT_AND_TERM_LIMIT {
            let exact = lexical_grouped_and(db, &scope, project, &groups)?;
            let mut selected: Vec<(i64, Hit)> = Vec::new();
            let mut semantic = false;
            if !exact.is_empty() {
                let (exact_semantic, exact_hits) =
                    self.rank_hits(db, project, &exact, vector, model_tag, true, limit, None)?;
                semantic |= exact_semantic;
                selected = exact_hits;
                if selected.len() >= limit {
                    return Ok((semantic, selected.into_iter().map(|(_, h)| h).collect()));
                }
            }
            let loose = query_tokens(terms(query));
            if loose.len() == 1 && words.len() == 1 && vector.is_none() {
                return Ok((semantic, selected.into_iter().map(|(_, h)| h).collect()));
            }
            let found = if loose.len() == 1 && words.len() == 1 {
                exact
            } else {
                lexical(db, &scope, project, &loose, " OR ")?
            };
            let exclude: BTreeSet<i64> = selected.iter().map(|(id, _)| *id).collect();
            let remaining = limit - selected.len();
            let (loose_semantic, backfill) = self.rank_hits(
                db,
                project,
                &found,
                vector,
                model_tag,
                false,
                remaining,
                Some(&exclude),
            )?;
            semantic |= loose_semantic;
            selected.extend(backfill);
            Ok((semantic, selected.into_iter().map(|(_, h)| h).collect()))
        } else {
            let loose = query_tokens(terms(query));
            let found = lexical(db, &scope, project, &loose, " OR ")?;
            let (semantic, hits) =
                self.rank_hits(db, project, &found, vector, model_tag, false, limit, None)?;
            Ok((semantic, hits.into_iter().map(|(_, h)| h).collect()))
        }
    }

    fn rank_hits(
        &self,
        db: &Connection,
        project: &str,
        found: &[(i64, f64)],
        vector: Option<&[f32]>,
        model_tag: Option<&str>,
        complete: bool,
        limit: usize,
        exclude: Option<&BTreeSet<i64>>,
    ) -> Result<(bool, Vec<(i64, Hit)>)> {
        let best = found.first().map_or(1.0, |(_, score)| score.max(f64::EPSILON));
        let mut ranks = found.iter().enumerate().map(|(rank, &(id, score))| (id, (score / best, rank))).collect();
        let mut semantic = false;
        if let Some(vector) = vector {
            let filter = complete.then(|| found.iter().map(|(id, _)| *id).collect::<Vec<_>>());
            semantic = semantic_ranks(db, project, vector, model_tag, filter.as_deref(), &mut ranks)?;
        }
        let mut ranked: Vec<_> = ranks.into_iter().collect();
        ranked.sort_unstable_by(|(_, (a, pos_a)), (_, (b, pos_b))| b.total_cmp(a).then_with(|| pos_a.cmp(pos_b)));
        let ids = ranked
            .into_iter()
            .filter(|(id, _)| exclude.is_none_or(|seen| !seen.contains(id)))
            .map(|(id, _)| Ok(id));
        let hits = self.load_hits_with_ids(db, project, ids, limit)?;
        Ok((semantic, hits))
    }

    pub(crate) fn page_tree(&self, project: &str, query: &str, limit: usize, work: Option<&str>) -> Result<Value> {
        let limit = limit.clamp(1, 20);
        let selected = {
            let mut db = self.0.database.lock()?;
            let snapshot = db.transaction_with_behavior(TransactionBehavior::Deferred)?;
            let selected = if query.is_empty() {
                let mut statement = snapshot.prepare_cached("SELECT id FROM kb_sections WHERE project_id=?1 ORDER BY path,ordinal")?;
                self.load_hits(&snapshot, project, statement.query_map([project], |r| r.get(0))?, limit)?
            } else {
                self.ranked_pages(&snapshot, project, query, limit)?
            };
            snapshot.commit()?;
            selected
        };
        let hits = self.egress_hits(project, selected, work);
        Ok(json!({"mode":"page-tree","hits":hits}))
    }

    fn ranked_pages(&self, db: &Connection, project: &str, query: &str, limit: usize) -> Result<Vec<Hit>> {
        let words = self.checked_query(project, query)?;
        let mut count = db.prepare_cached("SELECT count(*) FROM (
            SELECT 1 FROM kb_tree_terms WHERE project_id=?1 AND term=?2 LIMIT 33)")?;
        let mut rarest = None;
        for word in &words {
            let count = usize::try_from(count.query_row(params![project, word], |r| r.get::<_, i64>(0))?)
                .map_err(|_| Error::Storage)?;
            if rarest.is_none_or(|(min, _)| count < min) { rarest = Some((count, word)); }
            if count < limit { break; }
        }
        if let Some((_, term)) = rarest.filter(|&(n, _)| (limit..=32).contains(&n)) {
            let mut select = db.prepare_cached(PAGE_EXACT)?;
            let required = i64::try_from(words.len()).map_err(|_| Error::Invalid)?;
            let ids = select.query_map(params![project, json!(words).to_string(), term, required], |r| r.get(0))?;
            let hits = self.load_hits(db, project, ids, limit)?;
            if hits.len() == limit { return Ok(hits); }
        }
        let mut select = db.prepare_cached(PAGE_RANK)?;
        let loose = query_tokens(terms(query));
        self.load_hits(db, project, select.query_map(params![project, json!(loose).to_string()], |r| r.get(0))?, limit)
    }

    /// 一篇文档按原来的顺序给出每一段。带私密内容的段整段不给，太长的段收进 recall，和检索一样。
    pub(crate) fn read_kb_page(&self, project: &str, path: &str, work: Option<&str>) -> Result<Value> {
        if !relative_path(path) || !path.ends_with(".md") { return Err(Error::Invalid); }
        self.safe(Some(project), path)?;
        let sections = {
            let db = self.0.database.lock()?;
            let mut select = db.prepare_cached(
                "SELECT path,trail,body FROM kb_sections WHERE project_id=?1 AND path=?2 ORDER BY ordinal LIMIT 257")?;
            select.query_map(params![project, path], read_hit)?.collect::<rusqlite::Result<Vec<_>>>()?
        };
        if sections.is_empty() { return Err(Error::NotFound); }
        let total = sections.len();
        let shown = self.egress_hits(project, sections, work);
        Ok(json!({"path":path,"withheld":total - shown.len(),"sections":shown}))
    }

    /// 知识库里有哪些文档：路径、第一个标题、几段。最多列 500 篇。
    pub(crate) fn kb_documents(&self, project: &str) -> Result<Value> {
        let rows = {
            let db = self.0.database.lock()?;
            let mut select = db.prepare_cached("SELECT s.path,count(*),(SELECT f.trail FROM kb_sections f
                WHERE f.project_id=?1 AND f.path=s.path ORDER BY f.ordinal LIMIT 1)
                FROM kb_sections s WHERE s.project_id=?1 GROUP BY s.path ORDER BY s.path LIMIT 501")?;
            select.query_map([project], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?, row.get::<_, String>(2)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let truncated = rows.len() > 500;
        let documents: Vec<Value> = rows.into_iter().take(500).filter_map(|(path, sections, trail)| {
            let trail: Vec<String> = serde_json::from_str(&trail).ok()?;
            let title = trail.first().cloned().unwrap_or_default();
            self.safe(Some(project), &format!("{path}\n{title}")).ok()?;
            Some(json!({"path":path,"title":title,"sections":sections}))
        }).collect();
        Ok(json!({"documents":documents,"truncated":truncated}))
    }

    fn load_hits(&self, db: &Connection, project: &str, ids: impl Iterator<Item = rusqlite::Result<i64>>, limit: usize) -> Result<Vec<Hit>> {
        Ok(self
            .load_hits_with_ids(db, project, ids, limit)?
            .into_iter()
            .map(|(_, hit)| hit)
            .collect())
    }

    fn load_hits_with_ids(&self, db: &Connection, project: &str, ids: impl Iterator<Item = rusqlite::Result<i64>>, limit: usize) -> Result<Vec<(i64, Hit)>> {
        let mut load = db.prepare_cached("SELECT path,trail,body FROM kb_sections WHERE id=?1 AND project_id=?2")?;
        let mut selected = Vec::with_capacity(limit);
        for id in ids {
            let row_id = id?;
            let hit = load.query_row(params![row_id, project], read_hit)?;
            if self.safe_hit(project, &hit) {
                selected.push((row_id, hit));
                if selected.len() == limit { break; }
            }
        }
        Ok(selected)
    }

    fn safe_hit(&self, project: &str, hit: &Hit) -> bool {
        self.safe(Some(project), &format!("{}\n{}\n{}", hit.path, hit.trail.join("\n"), hit.excerpt)).is_ok()
    }

    fn egress_hits(&self, project: &str, hits: Vec<Hit>, work: Option<&str>) -> Vec<Hit> {
        hits.into_iter().filter_map(|mut hit| {
            if !self.safe_hit(project, &hit) { return None; }
            if hit.excerpt.len() > recall::DEFAULT_SPILL_THRESHOLD {
                let spill = recall::spill_or_inline(self, project, RecallKind::Kb, work, &hit.excerpt, recall::DEFAULT_SPILL_THRESHOLD).ok()?;
                hit.excerpt = spill.summary;
                hit.recall_id = spill.recall_id;
                hit.spilled = Some(true);
                hit.total_bytes = Some(spill.total_bytes);
                hit.sha256 = Some(spill.sha256);
            }
            Some(hit)
        }).collect()
    }

    fn checked_query(&self, project: &str, query: &str) -> Result<Vec<String>> {
        if query.len() > 2048 { return Err(Error::Invalid); }
        self.safe(Some(project), query)?;
        let words = query_tokens(tokenize(query, false));
        if words.is_empty() { Err(Error::Invalid) } else { Ok(words) }
    }
}
