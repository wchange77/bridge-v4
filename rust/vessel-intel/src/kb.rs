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

type Section = (Vec<String>, String);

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

fn tokenize(text: &str, unigrams: bool) -> Vec<String> {
    let mut words = vec![];
    let mut word = String::new();
    let mut previous = None;
    let mut chars = text.chars().flat_map(char::to_lowercase).peekable();
    while let Some(ch) = chars.next() {
        if cjk(ch) {
            if !word.is_empty() {
                words.push(std::mem::take(&mut word));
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
            if ch.is_alphanumeric() {
                if word.len() + ch.len_utf8() > 240 { words.push(std::mem::take(&mut word)); }
                word.push(ch);
            } else if !word.is_empty() {
                words.push(std::mem::take(&mut word));
            }
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

fn valid_vector(v: &[f32]) -> bool {
    !v.is_empty()
        && v.len() <= MAX_DIMENSIONS
        && v.iter().all(|n| n.is_finite())
        && v.iter().any(|&n| n != 0.0)
}

fn delete_path(tx: &Transaction<'_>, project: &str, path: &str) -> Result<()> {
    tx.prepare_cached("DELETE FROM kb_fts WHERE rowid IN (SELECT id FROM kb_sections WHERE project_id=?1 AND path=?2)")?
        .execute(params![project, path])?;
    tx.prepare_cached("DELETE FROM kb_sections WHERE project_id=?1 AND path=?2")?.execute(params![project, path])?;
    tx.prepare_cached("DELETE FROM kb_import_stamps WHERE project_id=?1 AND path=?2")?.execute(params![project, path])?;
    Ok(())
}

fn index_trail(tx: &Transaction<'_>, id: i64, project: &str, trail: &[String]) -> Result<()> {
    // An empty term marks an indexed section even when it has no headings.
    let mut postings = BTreeMap::from([(String::new(), 0)]);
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
    // Section inserts and trail changes leave a missing sentinel until their postings commit.
    if !conn.query_row("SELECT EXISTS (
            SELECT 1 FROM kb_sections AS s WHERE NOT EXISTS (
                SELECT 1 FROM kb_tree_terms WHERE section_id=s.id AND term='' AND project_id=s.project_id)
            UNION ALL
            SELECT 1 FROM kb_tree_terms AS t WHERE NOT EXISTS (
                SELECT 1 FROM kb_sections WHERE id=t.section_id)
        )",
        [], |row| row.get::<_, bool>(0))? {
        return Ok(());
    }
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute("DELETE FROM kb_tree_terms AS t WHERE NOT EXISTS (SELECT 1 FROM kb_sections WHERE id=t.section_id)", [])?;
    let mut next_id = i64::MIN;
    loop {
        let pending = tx.prepare_cached("SELECT id,project_id,trail FROM kb_sections AS s
            WHERE id>=?1 AND NOT EXISTS (
                SELECT 1 FROM kb_tree_terms WHERE section_id=s.id AND term='' AND project_id=s.project_id)
            ORDER BY id LIMIT 256")?
            .query_map([next_id], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let Some((last, _, _)) = pending.last() else { break; };
        for (id, project, trail) in &pending {
            let trail: Vec<String> = serde_json::from_str(trail).map_err(|_| Error::Storage)?;
            tx.prepare_cached("DELETE FROM kb_tree_terms WHERE section_id=?1")?.execute([id])?;
            index_trail(&tx, *id, project, &trail)?;
        }
        let Some(after) = last.checked_add(1) else { break; };
        next_id = after;
    }
    tx.commit()?;
    Ok(())
}

fn insert_sections(
    tx: &Transaction<'_>,
    project: &str,
    path: &str,
    pages: &[Section],
    vectors: &[Vec<f32>],
) -> Result<()> {
    let scope = digest(project);
    let mut sections = tx.prepare_cached("INSERT INTO kb_sections(project_id,path,ordinal,trail,body,vector)
        VALUES (?,?,?,?,?,?) RETURNING id")?;
    let mut fts = tx.prepare_cached("INSERT INTO kb_fts(rowid,headings,body,scope) VALUES (?,?,?,?)")?;
    let mut compact = tx.prepare_cached("INSERT INTO kb_vector_values(section_id,vector) VALUES (?,?)")?;
    for (ordinal, (trail, body)) in pages.iter().enumerate() {
        let vector = vectors.get(ordinal);
        let stored = vector.map(serde_json::to_string).transpose().map_err(|_| Error::Invalid)?;
        let ordinal = i64::try_from(ordinal).map_err(|_| Error::Invalid)?;
        let id = sections.query_row(
            params![project, path, ordinal, json!(trail).to_string(), body, stored], |row| row.get::<_, i64>(0))?;
        if let Some(vector) = vector {
            let bytes = vector.iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<_>>();
            compact.execute(params![id, bytes])?;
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

impl App {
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
        self.safe(Some(project), path)?;
        self.safe(Some(project), markdown)?;
        let pages = sections(markdown);
        if pages.len() > MAX_SECTIONS {
            return Err(Error::Invalid);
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
        self.store_markdown(project, path, &pages, vectors)
    }

    pub async fn index_with_embeddings(
        &self,
        project: &str,
        path: &str,
        markdown: &str,
    ) -> Result<()> {
        let pages = self.checked_pages(project, path, markdown)?;
        let vectors = self.page_vectors(&pages).await;
        self.store_markdown(project, path, &pages, &vectors)
    }

    async fn page_vectors(&self, pages: &[Section]) -> Vec<Vec<f32>> {
        let mut vectors = vec![];
        for group in pages.chunks(16) {
            let input = group
                .iter()
                .map(|(trail, body)| format!("{}\n{body}", trail.join(" > ")))
                .collect::<Vec<_>>();
            let Some(batch) = self.0.outbound.embed(&input).await else {
                return vec![];
            };
            if !batch.iter().all(|v| valid_vector(v)) {
                return vec![];
            }
            vectors.extend(batch);
        }
        vectors
    }

    fn store_markdown(
        &self,
        project: &str,
        path: &str,
        pages: &[Section],
        vectors: &[Vec<f32>],
    ) -> Result<()> {
        if !vectors.is_empty()
            && (vectors.len() != pages.len()
                || vectors
                    .iter()
                    .any(|v| v.len() != vectors[0].len() || !valid_vector(v)))
        {
            return Err(Error::Invalid);
        }
        let mut db = self.0.database.lock()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        delete_path(&tx, project, path)?;
        insert_sections(&tx, project, path, pages, vectors)?;
        store_import_stamp(&tx, project, path, None, pages.len())?;
        tx.commit()?;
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
        for (name, pages, stamp) in pending {
            let vectors = self.page_vectors(&pages).await;
            let stamp = stamp.filter(|_| self.0.outbound.embedding_source().is_none() || vectors.len() == pages.len());
            indexed.push((name, pages, vectors, stamp));
        }
        if self.import_policy(project)? != policy { return Err(Error::Conflict); }
        let mut db = self.0.database.lock()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        {
            if import_stamps(&tx, project, &prefix, &ceiling)? != previous { return Err(Error::Conflict); }
            let paths = tx.prepare_cached("SELECT path FROM kb_sections WHERE project_id=?1 AND path>=?2 AND path<?3
                UNION SELECT path FROM kb_import_stamps WHERE project_id=?1 AND path>=?2 AND path<?3")?
                .query_map(params![project, prefix, ceiling], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for path in paths.into_iter().filter(|path| !seen.contains(path)) { delete_path(&tx, project, &path)?; }
            for (name, pages, vectors, stamp) in &indexed {
                delete_path(&tx, project, name)?;
                insert_sections(&tx, project, name, pages, vectors)?;
                store_import_stamp(&tx, project, name, stamp.as_deref(), pages.len())?;
            }
        }
        tx.commit()?;
        Ok(seen.len())
    }

    fn import_policy(&self, project: &str) -> Result<String> {
        let mut labels = self.other_project_labels(Some(project))?;
        labels.sort_unstable();
        let model = self.0.outbound.embedding_source();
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
