use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::Path,
};

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde_json::{Value, json};

use crate::{
    App, Error, Result,
    acl::{digest, relative_path, slug},
};

mod follow;
mod search;
#[cfg(test)]
mod tests;

pub use follow::KnowledgeSource;

const MAX_DOCUMENT: usize = 256 * 1024;
const MAX_SECTIONS: usize = 256;
const MAX_DIMENSIONS: usize = 4096;
// One atomic repository import holds its sections and embeddings in memory.
const MAX_IMPORT_SECTIONS: usize = 16_384;
// Per-section v2 tokenizer sentinel stored in `kb_tree_terms` alongside legacy `""`.
// Old v1 binaries write only `""`, so any downgrade write is automatically detected and rebuilt
// (both `kb_fts` and `kb_tree_terms`) on the next v2 startup without touching stored vectors.
const TOKENIZER_V2_SENTINEL: &str = "\u{1}v2";
// Per-section embedding model tag prefix stored in `kb_tree_terms` whenever a vector is written,
// enabling exact per-section vector reuse gated on BOTH full embedding input and model identity.
const EMBED_MODEL_TAG_PREFIX: &str = "\u{1}m:";

pub(super) fn section_embed_input(trail: &[String], body: &str) -> String {
    format!("{}\n{body}", trail.join(" > "))
}

pub(super) fn embedding_model_tag(model: Option<(&str, &str)>) -> Option<String> {
    model.map(|(url, name)| format!("{EMBED_MODEL_TAG_PREFIX}{}", digest(&json!([url, name]).to_string())))
}

/// Persists the verified vector dimensionality for `model_tag` in `kb_model_dims` so overwriting
/// or deleting all sections of a project NEVER erases the model's dimensionality baseline.
pub(super) fn record_model_vector_dim(
    tx: &rusqlite::Connection,
    model_tag: &str,
    dim: usize,
) -> Result<()> {
    if dim == 0 || dim > MAX_DIMENSIONS {
        return Err(Error::Invalid);
    }
    let dim_i64 = i64::try_from(dim).map_err(|_| Error::Invalid)?;
    tx.prepare_cached(
        "INSERT OR IGNORE INTO kb_model_dims(model_tag, dim) VALUES (?1, ?2)",
    )?
    .execute(params![model_tag, dim_i64])?;
    Ok(())
}

/// Inspects the verified dimensionality for `model_tag` (first checking persistent model-level
/// metadata `kb_model_dims`, then falling back to existing non-null tagged vectors in `project`
/// or across any project for pre-upgrade DBs) so foreground queries, foreground indexing, and
/// background backfill all enforce one consistent dimensionality for the same model.
pub(super) fn existing_model_vector_dim(
    conn: &rusqlite::Connection,
    project: &str,
    model_tag: &str,
) -> Result<Option<usize>> {
    use rusqlite::types::ValueRef;
    if let Some(saved_dim) = conn
        .prepare_cached("SELECT dim FROM kb_model_dims WHERE model_tag = ?1")?
        .query_row(params![model_tag], |row| row.get::<_, i64>(0))
        .optional()?
        && let Ok(dim) = usize::try_from(saved_dim)
        && (1..=MAX_DIMENSIONS).contains(&dim)
    {
        return Ok(Some(dim));
    }
    let extract = |val: ValueRef<'_>| -> Option<usize> {
        match val {
            ValueRef::Blob(raw) if !raw.is_empty() && raw.len() % size_of::<f32>() == 0 => {
                Some(raw.len() / size_of::<f32>())
            }
            ValueRef::Text(raw) => serde_json::from_slice::<Vec<f32>>(raw)
                .ok()
                .filter(|vec| valid_vector(vec))
                .map(|vec| vec.len()),
            _ => None,
        }
    };
    let mut stmt = conn.prepare_cached(
        "SELECT coalesce(v.vector, s.vector)
         FROM kb_sections AS s
         JOIN kb_tree_terms AS t
           ON t.section_id = s.id AND t.project_id = s.project_id AND t.term = ?2
         LEFT JOIN kb_vector_values AS v ON v.section_id = s.id
         WHERE s.project_id = ?1 AND s.vector IS NOT NULL
         LIMIT 1",
    )?;
    let mut rows = stmt.query(params![project, model_tag])?;
    while let Some(row) = rows.next()? {
        if let Some(dim) = extract(row.get_ref(0)?) {
            return Ok(Some(dim));
        }
    }
    let mut global_stmt = conn.prepare_cached(
        "SELECT coalesce(v.vector, s.vector)
         FROM kb_sections AS s
         JOIN kb_tree_terms AS t
           ON t.section_id = s.id AND t.project_id = s.project_id AND t.term = ?1
         LEFT JOIN kb_vector_values AS v ON v.section_id = s.id
         WHERE s.vector IS NOT NULL
         LIMIT 1",
    )?;
    let mut global_rows = global_stmt.query(params![model_tag])?;
    while let Some(row) = global_rows.next()? {
        if let Some(dim) = extract(row.get_ref(0)?) {
            return Ok(Some(dim));
        }
    }
    Ok(None)
}

/// Reports whether `project` holds any non-null legacy/manual vectors that carry no embedding
/// model tag (used by `search_kb` to keep existing global backoff untouched when no model-tagged
/// vectors exist yet, while still filtering untagged vectors row-by-row for compatible dimensions).
pub(super) fn project_has_untagged_vectors(
    conn: &rusqlite::Connection,
    project: &str,
) -> Result<bool> {
    let exists: bool = conn.query_row(
        "SELECT EXISTS(
            SELECT 1
            FROM kb_sections AS s
            WHERE s.project_id = ?1
              AND s.vector IS NOT NULL
              AND NOT EXISTS (
                  SELECT 1 FROM kb_tree_terms AS t
                  WHERE t.section_id = s.id AND t.project_id = s.project_id AND t.term LIKE ?2
              )
        )",
        params![project, format!("{EMBED_MODEL_TAG_PREFIX}%")],
        |row| row.get(0),
    )?;
    Ok(exists)
}

type Section = (Vec<String>, String);

pub(super) enum PageVectorsOutcome {
    /// No embedding service configured, or zero sections.
    Disabled,
    /// Every chunk succeeded with uniform valid dimensionality `dim`.
    Ok { vectors: Vec<Vec<f32>>, dim: usize },
    /// Embedding call failed, returned wrong count/NaN, or produced mixed dimensions.
    Failed { dim_conflict: bool },
}

#[cfg(unix)]
fn file_stamp(meta: &fs::Metadata, policy: &str) -> Option<String> {
    use std::os::unix::fs::MetadataExt;
    Some(format!("{policy}:{}:{}:{}:{}:{}:{}:{}", meta.dev(), meta.ino(), meta.len(),
        meta.mtime(), meta.mtime_nsec(), meta.ctime(), meta.ctime_nsec()))
}

#[cfg(not(unix))]
fn file_stamp(_meta: &fs::Metadata, _policy: &str) -> Option<String> { None }

/// Heading trails encode the page tree. Splitting long paragraphs preserves that trail.
fn sections(markdown: &str) -> Vec<Section> {
    let mut pages = vec![];
    let mut headings: Vec<(usize, String)> = vec![];
    let mut body = String::new();
    let mut fence: Option<(char, usize)> = None;
    let emit = |pages: &mut Vec<Section>, headings: &[(usize, String)], body: &mut String| {
        if !body.trim().is_empty() || !headings.is_empty() {
            let trail = headings.iter().map(|(_, title)| title.clone()).collect();
            pages.push((trail, body.trim().to_owned()));
        }
        body.clear();
    };
    for line in markdown.lines() {
        let trimmed = line.trim_start();
        if let Some(marker @ ('`' | '~')) = trimmed.chars().next() {
            let count = trimmed.chars().take_while(|&ch| ch == marker).count();
            if count >= 3 {
                match fence {
                    None => fence = Some((marker, count)),
                    Some((open, size))
                        if open == marker
                            && count >= size
                            && trimmed[count..].trim().is_empty() =>
                    {
                        fence = None
                    }
                    _ => (),
                }
                body.push_str(line);
                body.push('\n');
                continue;
            }
        }
        let level = trimmed.bytes().take_while(|&b| b == b'#').count();
        if fence.is_none()
            && line.len() - trimmed.len() <= 3
            && (1..=6).contains(&level)
            && let Some(title) = trimmed
                .get(level..)
                .and_then(|text| text.strip_prefix([' ', '\t']))
            && !title.trim_matches([' ', '#', '\t']).is_empty()
        {
            emit(&mut pages, &headings, &mut body);
            headings.retain(|(old, _)| *old < level);
            headings.push((
                level,
                title
                    .trim_matches([' ', '#', '\t'])
                    .chars()
                    .take(160)
                    .collect(),
            ));
            continue;
        }
        for ch in line.chars().chain(std::iter::once('\n')) {
            if body.len() >= 4_096 {
                emit(&mut pages, &headings, &mut body);
            }
            body.push(ch);
        }
    }
    emit(&mut pages, &headings, &mut body);
    pages
}

pub(crate) fn terms(text: &str) -> Vec<String> {
    tokenize(text, true)
}

fn cjk(ch: char) -> bool {
    matches!(ch, '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}' | '\u{ac00}'..='\u{d7af}')
}

// Hybrid code/CJK tokenizer adapted from luo0629 / agent-history (MIT).
fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn push_unique_token(local: &mut Vec<String>, out: &mut Vec<String>, token: String) {
    let clipped = truncate_utf8_bytes(&token, 240);
    if clipped.is_empty() {
        return;
    }
    let owned = clipped.to_owned();
    if !local.contains(&owned) {
        local.push(owned.clone());
        out.push(owned);
    }
}

fn split_camel_parts(part: &str) -> Vec<&str> {
    let chars: Vec<(usize, char)> = part.char_indices().collect();
    if chars.len() <= 1 {
        return vec![part];
    }
    let mut pieces = Vec::new();
    let mut start = 0;
    for i in 1..chars.len() {
        let (_, prev) = chars[i - 1];
        let (byte_idx, cur) = chars[i];
        let next = chars.get(i + 1).map(|&(_, c)| c);
        let lower_or_digit_to_upper =
            (prev.is_lowercase() || prev.is_numeric()) && cur.is_uppercase();
        let acronym_to_word =
            prev.is_uppercase() && cur.is_uppercase() && next.is_some_and(char::is_lowercase);
        if lower_or_digit_to_upper || acronym_to_word {
            pieces.push(&part[start..byte_idx]);
            start = byte_idx;
        }
    }
    pieces.push(&part[start..]);
    pieces
}

fn emit_code_token(raw: &str, words: &mut Vec<String>) {
    let cleaned = raw.trim_matches(|ch| matches!(ch, '_' | '-' | '.'));
    if cleaned.is_empty() {
        return;
    }
    let mut local = Vec::new();
    // 1. Lowercase whole identifier.
    push_unique_token(&mut local, words, cleaned.to_lowercase());
    // 2. Separator-stripped flat concatenation (e.g. bundle_handover -> bundlehandover).
    let flat: String = cleaned
        .chars()
        .filter(|ch| !matches!(ch, '_' | '-' | '.'))
        .flat_map(char::to_lowercase)
        .collect();
    if !flat.is_empty() {
        push_unique_token(&mut local, words, flat);
    }
    // 3. Split on separators (_, -, .) then camelCase / PascalCase / ACRONYMWord before lowercasing.
    for sep_part in cleaned
        .split(|ch| matches!(ch, '_' | '-' | '.'))
        .filter(|s| !s.is_empty())
    {
        push_unique_token(&mut local, words, sep_part.to_lowercase());
        for camel in split_camel_parts(sep_part) {
            if !camel.is_empty() {
                push_unique_token(&mut local, words, camel.to_lowercase());
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct QueryTermGroup {
    pub(super) exact_variants: Vec<String>,
    pub(super) sub_parts: Vec<String>,
}

fn build_code_term_group(raw: &str) -> Option<QueryTermGroup> {
    let cleaned = raw.trim_matches(|ch| matches!(ch, '_' | '-' | '.'));
    if cleaned.is_empty() {
        return None;
    }
    let mut exact_variants = Vec::new();
    let mut seen_exact = Vec::new();
    push_unique_token(&mut seen_exact, &mut exact_variants, cleaned.to_lowercase());
    let flat: String = cleaned
        .chars()
        .filter(|ch| !matches!(ch, '_' | '-' | '.'))
        .flat_map(char::to_lowercase)
        .collect();
    if !flat.is_empty() {
        push_unique_token(&mut seen_exact, &mut exact_variants, flat);
    }
    let mut sub_parts = Vec::new();
    let mut seen_parts = Vec::new();
    for sep_part in cleaned
        .split(|ch| matches!(ch, '_' | '-' | '.'))
        .filter(|s| !s.is_empty())
    {
        for camel in split_camel_parts(sep_part) {
            if !camel.is_empty() {
                push_unique_token(&mut seen_parts, &mut sub_parts, camel.to_lowercase());
            }
        }
    }
    // Only keep sub-part AND fallback when the identifier actually splits into 2..=8 distinct parts
    // (single-word terms are already fully represented by `exact_variants`).
    if sub_parts.len() < 2 || sub_parts.len() > 8 {
        sub_parts.clear();
    }
    Some(QueryTermGroup {
        exact_variants,
        sub_parts,
    })
}

/// Splits a query into original-term groups (one group per code/word identifier or CJK gram) so
/// short-query AND/OR thresholds count original query terms rather than expanded code variants,
/// and AND matching groups spelling variants of the same identifier inside one OR clause.
pub(super) fn query_term_groups(text: &str) -> Vec<QueryTermGroup> {
    let mut groups = Vec::new();
    let mut seen = BTreeSet::new();
    let mut push_group = |g: QueryTermGroup| {
        if groups.len() < 48 && seen.insert(g.clone()) {
            groups.push(g);
        }
    };
    let mut word = String::new();
    let mut previous = None;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if cjk(ch) {
            if !word.is_empty()
                && let Some(g) = build_code_term_group(&std::mem::take(&mut word))
            {
                push_group(g);
            }
            if let Some(prior) = previous {
                let gram: String = [prior, ch].iter().collect();
                push_group(QueryTermGroup {
                    exact_variants: vec![gram],
                    sub_parts: Vec::new(),
                });
            }
            if previous.is_none() && !chars.peek().copied().is_some_and(cjk) {
                push_group(QueryTermGroup {
                    exact_variants: vec![ch.to_string()],
                    sub_parts: Vec::new(),
                });
            }
            previous = Some(ch);
        } else {
            previous = None;
            if ch.is_alphanumeric() || matches!(ch, '_' | '-' | '.') {
                if word.len() + ch.len_utf8() > 240
                    && let Some(g) = build_code_term_group(&std::mem::take(&mut word))
                {
                    push_group(g);
                }
                word.push(ch);
            } else if !word.is_empty()
                && let Some(g) = build_code_term_group(&std::mem::take(&mut word))
            {
                push_group(g);
            }
        }
    }
    if !word.is_empty()
        && let Some(g) = build_code_term_group(&word)
    {
        push_group(g);
    }
    groups
}

fn tokenize(text: &str, unigrams: bool) -> Vec<String> {
    let mut words = vec![];
    let mut word = String::new();
    let mut previous = None;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if cjk(ch) {
            if !word.is_empty() {
                emit_code_token(&std::mem::take(&mut word), &mut words);
            }
            if let Some(prior) = previous {
                words.push([prior, ch].iter().collect());
            }
            if unigrams || previous.is_none() && !chars.peek().copied().is_some_and(cjk) {
                words.push(ch.to_string());
            }
            previous = Some(ch);
        } else {
            previous = None;
            if ch.is_alphanumeric() || matches!(ch, '_' | '-' | '.') {
                if word.len() + ch.len_utf8() > 240 {
                    emit_code_token(&std::mem::take(&mut word), &mut words);
                }
                word.push(ch);
            } else if !word.is_empty() {
                emit_code_token(&std::mem::take(&mut word), &mut words);
            }
        }
    }
    if !word.is_empty() {
        emit_code_token(&word, &mut words);
    }
    words
}

fn valid_vector(v: &[f32]) -> bool {
    !v.is_empty()
        && v.len() <= MAX_DIMENSIONS
        && v.iter().all(|n| n.is_finite())
        && v.iter().any(|&n| n != 0.0)
}

/// Shared batch dimension consistency check used by both foreground and background indexing:
/// every vector must be valid AND share one uniform dimension matching `expected_dim` (if known).
fn valid_vector_batch(vectors: &[Vec<f32>], expected_dim: Option<usize>) -> Option<usize> {
    let first = vectors.first()?;
    if !valid_vector(first) {
        return None;
    }
    let dim = first.len();
    if let Some(exp) = expected_dim
        && dim != exp
    {
        return None;
    }
    if vectors
        .iter()
        .skip(1)
        .all(|v| v.len() == dim && valid_vector(v))
    {
        Some(dim)
    } else {
        None
    }
}

fn delete_path(tx: &Transaction<'_>, project: &str, path: &str) -> Result<()> {
    tx.prepare_cached("DELETE FROM kb_fts WHERE rowid IN (SELECT id FROM kb_sections WHERE project_id=?1 AND path=?2)")?
        .execute(params![project, path])?;
    tx.prepare_cached("DELETE FROM kb_sections WHERE project_id=?1 AND path=?2")?.execute(params![project, path])?;
    tx.prepare_cached("DELETE FROM kb_import_stamps WHERE project_id=?1 AND path=?2")?.execute(params![project, path])?;
    Ok(())
}

fn index_trail(tx: &Transaction<'_>, id: i64, project: &str, trail: &[String]) -> Result<()> {
    // Empty sentinel keeps compatibility with legacy `kb_tree_present`, while `TOKENIZER_V2_SENTINEL`
    // marks sections tokenized under v2 so downgrade writes by older binaries are always detected.
    let mut postings = BTreeMap::from([
        (String::new(), 0),
        (TOKENIZER_V2_SENTINEL.to_owned(), 0),
    ]);
    for (i, heading) in trail.iter().enumerate() {
        let weight = if i + 1 == trail.len() { 3 } else { 1 };
        postings.extend(terms(heading).into_iter().map(|term| (term, weight)));
    }
    let mut insert = tx.prepare_cached("INSERT INTO kb_tree_terms VALUES (?1,?2,?3,?4)")?;
    for (term, weight) in postings {
        insert.execute(params![id, project, term, weight])?;
    }
    Ok(())
}

pub(crate) fn migrate_page_index(conn: &mut Connection) -> Result<()> {
    // Any section missing either the legacy `''` sentinel or the v2 tokenizer sentinel (including
    // sections inserted/updated while temporarily downgraded to an older binary) has BOTH its
    // `kb_tree_terms` and `kb_fts` rows rebuilt transactionally without invalidating embeddings.
    if !conn.query_row(
        "SELECT EXISTS (
            SELECT 1 FROM kb_sections AS s WHERE NOT EXISTS (
                SELECT 1 FROM kb_tree_terms WHERE section_id=s.id AND term='' AND project_id=s.project_id)
            UNION ALL
            SELECT 1 FROM kb_sections AS s WHERE NOT EXISTS (
                SELECT 1 FROM kb_tree_terms WHERE section_id=s.id AND term=?1 AND project_id=s.project_id)
            UNION ALL
            SELECT 1 FROM kb_tree_terms AS t WHERE NOT EXISTS (
                SELECT 1 FROM kb_sections WHERE id=t.section_id)
        )",
        [TOKENIZER_V2_SENTINEL],
        |row| row.get::<_, bool>(0),
    )? {
        return Ok(());
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "DELETE FROM kb_tree_terms AS t WHERE NOT EXISTS (SELECT 1 FROM kb_sections WHERE id=t.section_id)",
        [],
    )?;
    let has_fts: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE name='kb_fts')",
        [],
        |row| row.get(0),
    )?;
    let mut next_id = i64::MIN;
    loop {
        let pending = tx
            .prepare_cached(
                "SELECT id,project_id,path,trail,body FROM kb_sections AS s
                 WHERE id>=?1 AND (
                     NOT EXISTS (SELECT 1 FROM kb_tree_terms WHERE section_id=s.id AND term='' AND project_id=s.project_id)
                     OR NOT EXISTS (SELECT 1 FROM kb_tree_terms WHERE section_id=s.id AND term=?2 AND project_id=s.project_id)
                 )
                 ORDER BY id LIMIT 256",
            )?
            .query_map(params![next_id, TOKENIZER_V2_SENTINEL], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let Some((last, _, _, _, _)) = pending.last() else {
            break;
        };
        for (id, project, path, trail_raw, body) in &pending {
            let trail: Vec<String> = serde_json::from_str(trail_raw).map_err(|_| Error::Storage)?;
            tx.prepare_cached("DELETE FROM kb_tree_terms WHERE section_id=?1 AND term NOT LIKE ?2")?
                .execute(params![id, format!("{EMBED_MODEL_TAG_PREFIX}%")])?;
            index_trail(&tx, *id, project, &trail)?;
            if has_fts {
                tx.prepare_cached("DELETE FROM kb_fts WHERE rowid=?1")?
                    .execute([id])?;
                tx.prepare_cached(
                    "INSERT INTO kb_fts(rowid,headings,body,scope) VALUES (?1,?2,?3,?4)",
                )?
                .execute(params![
                    id,
                    terms(&format!("{path} {}", trail.join(" "))).join(" "),
                    terms(body).join(" "),
                    digest(project),
                ])?;
            }
        }
        let Some(after) = last.checked_add(1) else {
            break;
        };
        next_id = after;
    }
    tx.commit()?;
    Ok(())
}

fn insert_sections_sparse(
    tx: &Transaction<'_>,
    project: &str,
    path: &str,
    pages: &[Section],
    vectors: &[Option<Vec<f32>>],
    model_tag: Option<&str>,
) -> Result<()> {
    let scope = digest(project);
    let mut sections = tx.prepare_cached("INSERT INTO kb_sections(project_id,path,ordinal,trail,body,vector)
        VALUES (?,?,?,?,?,?) RETURNING id")?;
    let mut fts = tx.prepare_cached("INSERT INTO kb_fts(rowid,headings,body,scope) VALUES (?,?,?,?)")?;
    let mut compact = tx.prepare_cached("INSERT INTO kb_vector_values(section_id,vector) VALUES (?,?)")?;
    let mut tag_stmt = tx.prepare_cached("INSERT OR IGNORE INTO kb_tree_terms VALUES (?1,?2,?3,0)")?;
    for (ordinal, (trail, body)) in pages.iter().enumerate() {
        let vector = vectors.get(ordinal).and_then(|v| v.as_ref());
        let stored = vector.map(serde_json::to_string).transpose().map_err(|_| Error::Invalid)?;
        let ordinal = i64::try_from(ordinal).map_err(|_| Error::Invalid)?;
        let id = sections.query_row(
            params![project, path, ordinal, json!(trail).to_string(), body, stored], |row| row.get::<_, i64>(0))?;
        if let Some(vector) = vector {
            let bytes = vector.iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<_>>();
            compact.execute(params![id, bytes])?;
            if let Some(tag) = model_tag {
                tag_stmt.execute(params![id, project, tag])?;
                record_model_vector_dim(tx, tag, vector.len())?;
            }
        }
        index_trail(tx, id, project, trail)?;
        fts.execute(
            params![
                id,
                terms(&format!("{path} {}", trail.join(" "))).join(" "),
                terms(body).join(" "),
                scope
            ],
        )?;
    }
    Ok(())
}

fn insert_sections(
    tx: &Transaction<'_>,
    project: &str,
    path: &str,
    pages: &[Section],
    vectors: &[Vec<f32>],
    model_tag: Option<&str>,
) -> Result<()> {
    let sparse: Vec<Option<Vec<f32>>> = pages
        .iter()
        .enumerate()
        .map(|(i, _)| vectors.get(i).cloned())
        .collect();
    insert_sections_sparse(tx, project, path, pages, &sparse, model_tag)
}

impl App {
    /// Single-source-of-truth privacy & path validator for EVERY actual section embedding input
    /// (`trail` + `body` + `section_embed_input(trail, body)`), shared identically across
    /// foreground `replace_followed`, manual `index_markdown`/`import_directory`, and background
    /// `backfill_one_followed_batch` so Markdown section-split boundaries never diverge.
    pub(super) fn check_section_embed_safe(
        &self,
        path: &str,
        trail: &[String],
        body: &str,
        foreign: &[String],
    ) -> Result<()> {
        if !relative_path(path) || !path.ends_with(".md") {
            return Err(Error::Invalid);
        }
        self.0.privacy.check(path, foreign)?;
        for heading in trail {
            self.0.privacy.check(heading, foreign)?;
        }
        self.0.privacy.check(body, foreign)?;
        self.0
            .privacy
            .check(&section_embed_input(trail, body), foreign)?;
        Ok(())
    }

    fn checked_pages(&self, project: &str, path: &str, markdown: &str) -> Result<Vec<Section>> {
        if !self
            .0
            .access
            .project(project)
            .is_some_and(|cfg| cfg.public_engineering)
        {
            return Err(Error::Forbidden);
        }
        if !relative_path(path) || !path.ends_with(".md") || markdown.len() > MAX_DOCUMENT {
            return Err(Error::Invalid);
        }
        let foreign = self.other_project_labels(Some(project))?;
        self.0.privacy.check(path, &foreign)?;
        self.0.privacy.check(markdown, &foreign)?;
        let pages = sections(markdown);
        if pages.len() > MAX_SECTIONS {
            return Err(Error::Invalid);
        }
        for (trail, body) in &pages {
            self.check_section_embed_safe(path, trail, body, &foreign)?;
        }
        Ok(pages)
    }

    pub fn index_markdown(
        &self,
        project: &str,
        path: &str,
        markdown: &str,
        vectors: &[Vec<f32>],
    ) -> Result<()> {
        let pages = self.checked_pages(project, path, markdown)?;
        self.store_markdown(project, path, &pages, vectors, None)
    }

    pub async fn index_with_embeddings(
        &self,
        project: &str,
        path: &str,
        markdown: &str,
    ) -> Result<()> {
        let pages = self.checked_pages(project, path, markdown)?;
        let model_tag = embedding_model_tag(self.0.outbound.embedding_source());
        match self.page_vectors(&pages).await {
            PageVectorsOutcome::Ok { vectors, .. } => {
                self.store_markdown(project, path, &pages, &vectors, model_tag.as_deref())
            }
            PageVectorsOutcome::Disabled => {
                self.store_markdown(project, path, &pages, &[], None)
            }
            PageVectorsOutcome::Failed { dim_conflict: true } => {
                // Reject intra-file / intra-batch mixed or invalid dimensions fail-closed BEFORE
                // deleting the existing document so prior semantic vectors stay intact.
                self.note_embed_failure();
                Err(Error::Invalid)
            }
            PageVectorsOutcome::Failed { dim_conflict: false } => {
                self.store_markdown(project, path, &pages, &[], model_tag.as_deref())?;
                self.note_embed_failure();
                Ok(())
            }
        }
    }

    async fn page_vectors(&self, pages: &[Section]) -> PageVectorsOutcome {
        if pages.is_empty() || self.0.outbound.embedding_source().is_none() {
            return PageVectorsOutcome::Disabled;
        }
        let mut vectors = vec![];
        let mut batch_dim: Option<usize> = None;
        for group in pages.chunks(16) {
            let input = group
                .iter()
                .map(|(trail, body)| section_embed_input(trail, body))
                .collect::<Vec<_>>();
            let Some(batch) = self.0.outbound.embed(&input).await else {
                return PageVectorsOutcome::Failed { dim_conflict: false };
            };
            if batch.len() != group.len() {
                return PageVectorsOutcome::Failed { dim_conflict: false };
            }
            let Some(dim) = valid_vector_batch(&batch, batch_dim) else {
                return PageVectorsOutcome::Failed { dim_conflict: true };
            };
            batch_dim = Some(dim);
            vectors.extend(batch);
        }
        match batch_dim {
            Some(dim) => PageVectorsOutcome::Ok { vectors, dim },
            None => PageVectorsOutcome::Disabled,
        }
    }

    fn store_markdown(
        &self,
        project: &str,
        path: &str,
        pages: &[Section],
        vectors: &[Vec<f32>],
        model_tag: Option<&str>,
    ) -> Result<()> {
        if !vectors.is_empty()
            && (vectors.len() != pages.len()
                || vectors
                    .iter()
                    .any(|v| v.len() != vectors[0].len() || !valid_vector(v)))
        {
            return Err(Error::Invalid);
        }
        let mut dim_mismatch = false;
        {
            let mut db = self.0.database.lock()?;
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let existing_dim = match model_tag {
                Some(tag) => {
                    let dim = existing_model_vector_dim(&tx, project, tag)?;
                    if let Some(d) = dim {
                        // Backfill persistent model-level dim BEFORE `delete_path` so overwriting
                        // the last vector-bearing document never forgets the model's baseline dim.
                        record_model_vector_dim(&tx, tag, d)?;
                    }
                    dim
                }
                None => None,
            };
            let effective_vectors: &[Vec<f32>] = if let (Some(expected), false) =
                (existing_dim, vectors.is_empty())
                && vectors[0].len() != expected
            {
                dim_mismatch = true;
                &[]
            } else {
                vectors
            };
            delete_path(&tx, project, path)?;
            insert_sections(&tx, project, path, pages, effective_vectors, model_tag)?;
            store_import_stamp(&tx, project, path, None, pages.len())?;
            tx.commit()?;
        }
        if dim_mismatch {
            self.note_embed_failure();
        }
        Ok(())
    }

    /// Import an operator-approved, immutable export of the allowlisted repository.
    pub async fn index_repository(
        &self,
        project: &str,
        repo: &str,
        export: &Path,
    ) -> Result<usize> {
        if !self
            .0
            .access
            .project(project)
            .is_some_and(|p| p.public_engineering && p.repos.iter().any(|r| r == repo))
        {
            return Err(Error::Forbidden);
        }
        let root = export.join("docs/knowledge");
        if root
            .ancestors()
            .filter(|path| !path.as_os_str().is_empty())
            .any(|path| {
                fs::symlink_metadata(path).map_or(true, |stat| !stat.is_dir() || stat.is_symlink())
            })
        {
            return Err(Error::Invalid);
        }
        let prefix = format!("{repo}/docs/knowledge/");
        let ceiling = format!("{}0", prefix.trim_end_matches('/'));
        let policy = self.import_policy(project)?;
        let previous = {
            let db = self.0.database.lock()?;
            import_stamps(&db, project, &prefix, &ceiling)?
        };
        let mut seen = BTreeSet::new();
        let mut dirs = vec![root.clone()];
        let mut pending = vec![];
        let (mut visited, mut total_sections) = (0, 0);
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(dir).map_err(|_| Error::Storage)? {
                let entry = entry.map_err(|_| Error::Storage)?;
                let kind = entry.file_type().map_err(|_| Error::Storage)?;
                let path = entry.path();
                let relative = path
                    .strip_prefix(&root)
                    .ok()
                    .and_then(Path::to_str)
                    .ok_or(Error::Invalid)?;
                visited += 1;
                if visited > 1024 {
                    return Err(Error::Invalid);
                }
                if !relative_path(relative) || self.safe(Some(project), relative).is_err() {
                    continue;
                }
                if kind.is_dir() {
                    dirs.push(path);
                } else if kind.is_file() && relative.ends_with(".md") {
                    let name = format!("{prefix}{relative}");
                    let meta = fs::symlink_metadata(&path).map_err(|_| Error::Storage)?;
                    if !meta.is_file() || meta.len() > MAX_DOCUMENT as u64 { return Err(Error::Invalid); }
                    let stamp = file_stamp(&meta, &policy);
                    seen.insert(name.clone());
                    if let Some((prior, count)) = previous.get(&name)
                        && stamp.as_ref() == Some(prior)
                    {
                        let count = usize::try_from(*count).map_err(|_| Error::Storage)?;
                        if count > MAX_IMPORT_SECTIONS - total_sections { return Err(Error::Invalid); }
                        total_sections += count;
                        continue;
                    }
                    let mut markdown = String::new();
                    let mut options = fs::OpenOptions::new();
                    options.read(true);
                    #[cfg(unix)]
                    { use std::os::unix::fs::OpenOptionsExt; options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK); }
                    let file = options.open(&path).map_err(|_| Error::Storage)?;
                    let opened = file.metadata().map_err(|_| Error::Storage)?;
                    if !opened.is_file() || file_stamp(&opened, &policy) != stamp { return Err(Error::Invalid); }
                    (&file).take(MAX_DOCUMENT as u64 + 1).read_to_string(&mut markdown).map_err(|_| Error::Invalid)?;
                    if file_stamp(&file.metadata().map_err(|_| Error::Storage)?, &policy) != stamp { return Err(Error::Invalid); }
                    let pages = self.checked_pages(project, &name, &markdown)?;
                    total_sections += pages.len();
                    if total_sections > MAX_IMPORT_SECTIONS {
                        return Err(Error::Invalid);
                    }
                    pending.push((name, pages, stamp));
                }
            }
        }
        let mut indexed = vec![];
        let mut batch_dim: Option<usize> = None;
        let mut batch_dim_conflict = false;
        let mut any_embed_failed = false;
        for (name, pages, stamp) in pending {
            if !self
                .0
                .access
                .project(project)
                .is_some_and(|p| p.public_engineering && p.repos.iter().any(|r| r == repo))
            {
                return Err(Error::Forbidden);
            }
            if self.import_policy(project)? != policy {
                return Err(Error::Conflict);
            }
            let vectors = match self.page_vectors(&pages).await {
                PageVectorsOutcome::Ok { vectors, dim } => {
                    if batch_dim.is_some_and(|expected| expected != dim) {
                        batch_dim_conflict = true;
                        vec![]
                    } else {
                        batch_dim = Some(dim);
                        vectors
                    }
                }
                PageVectorsOutcome::Failed { dim_conflict } => {
                    any_embed_failed = true;
                    if dim_conflict {
                        batch_dim_conflict = true;
                    }
                    vec![]
                }
                PageVectorsOutcome::Disabled => vec![],
            };
            let stamp = stamp.filter(|_| {
                self.0.outbound.embedding_source().is_none() || vectors.len() == pages.len()
            });
            indexed.push((name, pages, vectors, stamp));
        }
        if batch_dim_conflict {
            // Intra-file or cross-file mixed dimensions in one repository import: refuse to
            // persist ANY vectors under `model_tag` and drop skip stamps so retry re-embeds all.
            for (_, _, vectors, stamp) in &mut indexed {
                vectors.clear();
                *stamp = None;
            }
        }
        if !self
            .0
            .access
            .project(project)
            .is_some_and(|p| p.public_engineering && p.repos.iter().any(|r| r == repo))
        {
            return Err(Error::Forbidden);
        }
        if self.import_policy(project)? != policy { return Err(Error::Conflict); }
        let mut tx_dim_mismatch = false;
        {
            let mut db = self.0.database.lock()?;
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            {
                if import_stamps(&tx, project, &prefix, &ceiling)? != previous { return Err(Error::Conflict); }
                let model_tag = embedding_model_tag(self.0.outbound.embedding_source());
                let mut committed_dim = match model_tag.as_deref() {
                    Some(tag) => {
                        let dim = existing_model_vector_dim(&tx, project, tag)?;
                        if let Some(d) = dim {
                            // Persist baseline dim BEFORE deleting any paths so overwriting or
                            // removing the last document never erases the model's dimensionality.
                            record_model_vector_dim(&tx, tag, d)?;
                        }
                        dim
                    }
                    None => None,
                };
                // Verify ALL pending files in this repository import against `committed_dim`
                // BEFORE deleting or writing ANY paths so partial mismatched vectors never enter DB.
                for (_, _, vectors, _) in &indexed {
                    if !vectors.is_empty() {
                        match valid_vector_batch(vectors, committed_dim) {
                            Some(dim) => committed_dim = Some(dim),
                            None => {
                                tx_dim_mismatch = true;
                                break;
                            }
                        }
                    }
                }
                if tx_dim_mismatch {
                    for (_, _, vectors, stamp) in &mut indexed {
                        vectors.clear();
                        *stamp = None;
                    }
                }
                let paths = tx.prepare_cached("SELECT path FROM kb_sections WHERE project_id=?1 AND path>=?2 AND path<?3
                    UNION SELECT path FROM kb_import_stamps WHERE project_id=?1 AND path>=?2 AND path<?3")?
                    .query_map(params![project, prefix, ceiling], |row| row.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                for path in paths.into_iter().filter(|path| !seen.contains(path)) { delete_path(&tx, project, &path)?; }
                for (name, pages, vectors, stamp) in &indexed {
                    delete_path(&tx, project, name)?;
                    insert_sections(&tx, project, name, pages, vectors, model_tag.as_deref())?;
                    store_import_stamp(&tx, project, name, stamp.as_deref(), pages.len())?;
                }
            }
            tx.commit()?;
        }
        if batch_dim_conflict || tx_dim_mismatch || any_embed_failed {
            self.note_embed_failure();
        }
        Ok(seen.len())
    }

    fn import_policy(&self, project: &str) -> Result<String> {
        let mut labels = self.other_project_labels(Some(project))?;
        labels.sort_unstable();
        let model = self.0.outbound.embedding_source();
        // Keep import_policy decoupled from lexical tokenizer upgrades (migrate_page_index
        // rebuilds kb_fts and kb_tree_terms in place without invalidating stored embeddings).
        Ok(digest(&json!([1, model, self.0.privacy.policy_digest(), labels]).to_string()))
    }
}

fn store_import_stamp(tx: &Transaction<'_>, project: &str, path: &str, stamp: Option<&str>, sections: usize) -> Result<()> {
    let sections = u32::try_from(sections).map_err(|_| Error::Invalid)?;
    // Every writer leaves a revision for conflict detection. Only a file stamp can skip reindexing.
    tx.prepare_cached("INSERT INTO kb_import_stamps VALUES (?1,?2,coalesce(?3,':' || hex(randomblob(16))),?4)")?
        .execute(params![project, path, stamp, sections])?;
    Ok(())
}

fn import_stamps(db: &Connection, project: &str, prefix: &str, ceiling: &str) -> Result<BTreeMap<String, (String, u32)>> {
    let mut stmt = db.prepare_cached(
        "SELECT path,stamp,sections FROM kb_import_stamps WHERE project_id=?1 AND path>=?2 AND path<?3"
    )?;
    Ok(stmt.query_map(params![project, prefix, ceiling], |row| Ok((row.get(0)?, (row.get(1)?, row.get(2)?))))?
        .collect::<rusqlite::Result<_>>()?)
}

pub(crate) fn public_skill(id: &str, version: &str, license: &str, markdown: &str) -> bool {
    let sensitive = [
        "security-review",
        "security-audit",
        "security-research",
        "exploit",
        "red-team",
        "red_team",
        "pentest",
        "malware",
        "credential",
        "offensive-security",
        "vulnerability-research",
        "threat-hunting",
        "reverse-engineering",
        "安全研究",
        "渗透测试",
        "漏洞利用",
    ];
    let text = format!("{id}\n{markdown}").to_lowercase();
    slug(id)
        && slug(version)
        && !markdown.trim().is_empty()
        && markdown.len() <= MAX_DOCUMENT
        && matches!(
            license,
            "MIT" | "Apache-2.0" | "BSD-2-Clause" | "BSD-3-Clause" | "ISC" | "CC0-1.0"
        )
        && !sensitive.iter().any(|word| text.contains(word))
}

impl App {
    pub fn publish_skill(
        &self,
        id: &str,
        version: &str,
        license: &str,
        markdown: &str,
    ) -> Result<()> {
        if !public_skill(id, version, license, markdown) {
            return Err(Error::Forbidden);
        }
        self.safe(None, &format!("{id}\n{version}\n{markdown}"))?;
        let sha = digest(markdown);
        let db = self.0.database.lock()?;
        db.execute("INSERT INTO vessel_skills(id,version,license,sha256,markdown) VALUES (?,?,?,?,?) ON CONFLICT DO NOTHING",
            params![id, version, license, sha, markdown])?;
        let current = db.query_row(
            "SELECT license,sha256 FROM vessel_skills WHERE id=? AND version=?",
            params![id, version],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )?;
        if current.0 == license && current.1 == sha {
            Ok(())
        } else {
            Err(Error::Conflict)
        }
    }

    pub(crate) fn skills_lock(&self, project: &str) -> Result<Value> {
        let db = self.0.database.lock()?;
        let mut query = db.prepare(
            "SELECT id,version,license,sha256 FROM vessel_skills ORDER BY id,version LIMIT 4097",
        )?;
        let rows = query.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;
        let mut skills = vec![];
        for row in rows {
            let (id, version, license, sha256) = row?;
            if skills.len() >= 4096 {
                return Err(Error::Unavailable);
            }
            if public_skill(&id, &version, &license, "# Skill")
                && self.safe(Some(project), &id).is_ok()
            {
                skills.push(json!({"id":id,"version":version,"license":license,"sha256":sha256}));
            }
        }
        Ok(json!({"format_version":1,"skills":skills}))
    }

    pub(crate) fn skill(&self, project: &str, id: &str, version: &str) -> Result<String> {
        if !slug(id) || !slug(version) {
            return Err(Error::Invalid);
        }
        let (license, sha, markdown) = self
            .0
            .database
            .lock()?
            .query_row(
                "SELECT license,sha256,markdown FROM vessel_skills WHERE id=? AND version=?",
                params![id, version],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        if !public_skill(id, version, &license, &markdown) || digest(&markdown) != sha {
            return Err(Error::Forbidden);
        }
        self.safe(Some(project), &format!("{id}\n{version}\n{markdown}"))?;
        Ok(markdown)
    }

    pub(crate) fn migrated_catalog(&self, project: &str) -> Result<Value> {
        let db = self.0.database.lock()?;
        if db
            .query_row(
                "SELECT 1 FROM sqlite_schema WHERE name='vessel_ecc_registry' AND type='table'",
                [],
                |_| Ok(()),
            )
            .optional()?
            .is_none()
        {
            return Ok(json!({"source":"ECC","entries":[]}));
        }
        let mut query = db.prepare("SELECT name,version,license,description FROM vessel_ecc_registry ORDER BY name LIMIT 500")?;
        let rows = query.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;
        let mut entries = vec![];
        for row in rows {
            let (id, version, license, description) = row?;
            if description.len() <= 1_800
                && public_skill(&id, &version, &license, &format!("# Skill\n{description}"))
                && self
                    .safe(Some(project), &format!("{id}\n{version}\n{description}"))
                    .is_ok()
            {
                entries.push(
                    json!({"id":id,"version":version,"license":license,"description":description}),
                );
            }
        }
        Ok(json!({"source":"ECC","entries":entries}))
    }
}
