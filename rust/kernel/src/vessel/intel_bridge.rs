use std::{net::SocketAddr, path::{Path, PathBuf}, sync::Arc};

use axum::{Router, extract::Request, middleware::{self, Next}, response::Response};
use http::{HeaderMap, Method};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Deserialize;
use serde_json::{Value, json};
use vessel_intel::{App, ComponentId, Database, EmbeddedAccess, Error, Identity, KnowledgeSource, NewTask, Permission, Privacy, Project,
    Proof, ProofDiff, ProofScope, ProofVerifier, ReceiptCheck, Result, TaskFactory, parse_component_id};

use crate::{auth::bearer, config::Config, members::{Members, registry::{Level, level, map, repo_of, valid_project}}, pow, sign};

struct Access {
    members: Arc<Members>,
    privacy: Privacy,
    radar_digest: Option<String>,
    mock_deepseek: bool,
}

impl Access {
    fn describe(&self, data: &Value, id: &str) -> Option<Project> {
        let repo = super::join::public_repo(data, id, &self.privacy)?;
        Some(Project { public_engineering: true, allow_deepseek: self.mock_deepseek,
            repos: vec![repo.to_owned()], aliases: Vec::new() })
    }

    fn allows(&self, data: &Value, member: &str, project: &str, permission: Permission) -> bool {
        !service_actor(member) && self.describe(data, project).is_some()
            && level(data, member, project).is_some_and(|access| permission == Permission::Read || access != Level::Read)
    }
}

pub(super) fn service_actor(member: &str) -> bool { matches!(member, "vessel-bot" | "vessel-system") }

impl EmbeddedAccess for Access {
    fn authenticate(&self, headers: &HeaderMap) -> Result<Identity> {
        if let Some(token) = bearer(headers) && let Some(body) = token.strip_prefix("brf_") {
            if (32..=80).contains(&body.len()) && body.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                && self.radar_digest.as_ref().is_some_and(|hash| sign::same(hash, &vessel_intel::digest(token)))
            { return Ok(Identity::RadarFeeder); }
            return Err(Error::Auth);
        }
        let who = self.members.intel_identity(headers)?;
        if who.member().is_some_and(service_actor) { return Err(Error::Forbidden); }
        Ok(who)
    }

    fn project(&self, project: &str) -> Option<Project> {
        self.describe(self.members.intel_registry().ok()?.as_ref(), project)
    }

    fn permits(&self, member: &str, project: &str, permission: Permission) -> bool {
        self.members.intel_registry().is_ok_and(|data| self.allows(&data, member, project, permission))
    }

    fn projects(&self) -> Vec<String> {
        self.members.intel_registry().map(|data| map(&data["projects"])
            .filter(|(id, _)| self.describe(&data, id).is_some()).map(|(id, _)| id.clone()).collect()).unwrap_or_default()
    }

    fn members(&self, project: &str) -> Vec<String> {
        self.members.intel_registry().map(|data| map(&data["members"])
            .filter(|(id, _)| self.allows(&data, id, project, Permission::Read)).map(|(id, _)| id.clone()).collect()).unwrap_or_default()
    }

    fn other_project_labels(&self, project: Option<&str>) -> Result<Vec<String>> {
        let data = self.members.intel_registry().map_err(|_| Error::Unavailable)?;
        Ok(other_project_labels(&data, project))
    }
}

pub(crate) fn other_project_labels(data: &Value, project: Option<&str>) -> Vec<String> {
    let mut labels = Vec::new();
    let identifies_project = |s: &str| s.len() >= 3 && s.bytes().any(|b| b.is_ascii_alphabetic());
    for (id, _) in map(&data["projects"]).filter(|(id, _)| Some(id.as_str()) != project) {
        let repo = repo_of(data, id);
        if identifies_project(repo) { labels.push(repo.to_owned()); }
        if id != repo && identifies_project(id) { labels.push(id.clone()); }
    }
    labels
}

fn token_domain_allowed(method: &Method, uri_path: &str, supplied: &str) -> bool {
    let path: Vec<_> = uri_path.split('/').collect();
    match path.as_slice() {
        ["", "mcp"] => matches!(supplied, "bm" | "bvl"),
        ["", "v1", "projects", _, "help"] if *method == Method::GET => matches!(supplied, "bm" | "bvl"),
        ["", "v1", "projects", _, "cards"] if matches!(*method, Method::GET | Method::POST) => matches!(supplied, "bm" | "bvl"),
        ["", "v1", "projects", _, "cards", _, "review" | "notes"] if *method == Method::POST => matches!(supplied, "bm" | "bvl"),
        ["", "v1", "projects", _, "recall", _] if *method == Method::GET => matches!(supplied, "bm" | "bvl"),
        ["", "v1", "projects", _, "handovers"] if matches!(*method, Method::GET | Method::POST) => matches!(supplied, "bm" | "bvl"),
        ["", "v1", "projects", _, "handovers", _] if *method == Method::GET => matches!(supplied, "bm" | "bvl"),
        ["", "v1", "projects", _, "audit", "calls"] if matches!(*method, Method::GET | Method::POST) => matches!(supplied, "bm" | "bvl"),
        ["", "v1", "projects", _, "weekly"] if *method == Method::GET => matches!(supplied, "bm" | "bvl"),
        ["", "v1", "projects", _, "weekly"] if *method == Method::POST => supplied == "bm",
        ["", "v1", "projects", _, "weekly", "rollup"] if *method == Method::POST => supplied == "bm",
        ["", "v1", "projects", _, "weekly", _] if *method == Method::PATCH => supplied == "bm",
        ["", "v1", "radar", "inbox"] => supplied == "brf",
        ["", "v1", "radar", "digest"] if *method == Method::GET => matches!(supplied, "bm" | "bvl"),
        ["", "v1", "projects", _, "link"] | ["", "v1", "projects", _, "link", "events"]
        | ["", "v1", "projects", _, "help", _, "accept" | "launch" | "return"] => supplied == "bvl",
        _ => supplied == "bm",
    }
}

fn confirm_token_domain_allowed(headers: &HeaderMap, supplied: &str) -> bool {
    let mut confirm_tokens = headers.get_all("x-bridge-confirm-token").iter();
    let Some(first) = confirm_tokens.next() else {
        return true;
    };
    confirm_tokens.next().is_none()
        && supplied == "bvl"
        && first.to_str().ok().is_some_and(|t| t.starts_with("bm_"))
}

async fn token_domain(request: Request, next: Next) -> std::result::Result<Response, Error> {
    let supplied = match bearer(request.headers()) {
        Some(token) => token.split_once('_').map_or("", |(prefix, _)| prefix),
        None if request.headers().contains_key("authorization") => return Err(Error::Forbidden),
        None if request.headers().contains_key("cookie") => "bm",
        None => return Err(Error::Auth),
    };
    if !token_domain_allowed(request.method(), request.uri().path(), supplied)
        || !confirm_token_domain_allowed(request.headers(), supplied)
    {
        return Err(Error::Forbidden);
    }
    Ok(next.run(request).await)
}

pub(super) fn fingerprints(cfg: &Config) -> Result<Vec<String>> {
    let hashes = cfg.strings("vessel_private_fingerprints");
    if hashes.len() > 4096 || hashes.iter().any(|h| !pow::sha256(h)) { return Err(Error::Invalid); }
    Ok(hashes)
}

pub(super) fn disabled_components(cfg: &Config) -> Result<Vec<ComponentId>> {
    let Some(raw) = cfg.get("vessel_disabled_components") else { return Ok(Vec::new()); };
    if raw.is_null() { return Ok(Vec::new()); }
    let Some(items) = raw.as_array() else { return Err(Error::Invalid); };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Some(name) = item.as_str() else { return Err(Error::Invalid); };
        let Some(id) = parse_component_id(name) else { return Err(Error::Invalid); };
        if !out.contains(&id) {
            out.push(id);
        }
    }
    Ok(out)
}

pub(crate) fn router(cfg: &Config, db: &Path, addr: SocketAddr, published_origin: Option<&str>,
    members: Arc<Members>, mock: Option<String>) -> Result<(Router, App)> {
    let hashes = fingerprints(cfg)?;
    let disabled = disabled_components(cfg)?;
    let radar_digest = cfg.str("vessel_radar_token_sha256").map(str::to_owned);
    if radar_digest.as_deref().is_some_and(|h| !pow::sha256(h)) { return Err(Error::Invalid); }
    let mut origins = cfg.strings("vessel_intel_origins");
    origins.extend(published_origin.map(str::to_owned));
    if !addr.ip().is_unspecified() {
        let host = if addr.port() == 80 {
            match addr.ip() { std::net::IpAddr::V4(ip) => ip.to_string(), std::net::IpAddr::V6(ip) => format!("[{ip}]") }
        } else { addr.to_string() };
        origins.push(format!("http://{host}"));
    }
    let access = Arc::new(Access { members, privacy: Privacy::new(hashes.clone()), radar_digest, mock_deepseek: mock.is_some() });
    let app = App::with_embedded_policy(Database::open(db)?, access.clone(), Privacy::new(hashes), origins, mock)?
        .with_disabled_components(&disabled)?
        .with_proof_verifier(Arc::new(NativeProof { db: db.to_owned(), access: access.clone(),
            git_root: cfg.vessel_git_root() }))?
        .with_knowledge_source(Arc::new(NativeKnowledge { access: access.clone(), git_root: cfg.vessel_git_root() }))?
        .with_task_factory(Arc::new(NativeTasks { db: db.to_owned(), access, git_root: cfg.vessel_git_root(),
            shared_root: cfg.vessel_shared_root() }))?;
    // 公共助手的每日一帖与每周自动汇总：起服务时就在运行时里。
    if !app.start_daily_posts() { eprintln!("每日一帖没起来：不在异步运行时里"); }
    if !app.start_weekly_rollups() { eprintln!("每周自动汇总没起来：不在异步运行时里"); }
    let router = vessel_intel::router(app.clone()).route_layer(middleware::from_fn(token_domain));
    Ok((router, app))
}

/// 知识库一次最多从仓库读多少：单个文件 256 KB，文件 1024 个，合计 32 MB。
const KNOWLEDGE_FILE: usize = 256 * 1024;
const KNOWLEDGE_FILES: usize = 1024;
const KNOWLEDGE_TOTAL: usize = 32 * 1024 * 1024;

/// 知识库跟着项目仓库走：从裸仓的默认分支直接读 docs/knowledge，不检出、不落盘。
struct NativeKnowledge {
    access: Arc<Access>,
    git_root: PathBuf,
}

impl NativeKnowledge {
    fn repo(&self, project: &str) -> Option<(String, pow::Repo)> {
        let name = self.access.project(project)?.repos.first()?.clone();
        if !valid_project(&name) || super::paths::sensitive_component(&name) {
            return None;
        }
        let repo = pow::Repo::open(&self.git_root.join(format!("{name}.git")))?;
        Some((name, repo))
    }
}

impl KnowledgeSource for NativeKnowledge {
    fn knowledge_tree(&self, project: &str) -> Option<(String, Option<String>)> {
        let (name, repo) = self.repo(project)?;
        Some((name, knowledge_tree(&repo)?))
    }

    fn knowledge_documents(&self, project: &str, tree: &str) -> Result<Vec<(String, String)>> {
        let (_, repo) = self.repo(project).ok_or(Error::Unavailable)?;
        knowledge_documents(&repo, tree)
    }
}

/// 默认分支上 docs/knowledge 的树号；没有这个目录（或它不是目录）是 Some(None)，读不出默认分支是 None。
fn knowledge_tree(repo: &pow::Repo) -> Option<Option<String>> {
    let head = repo.head(&repo.default_ref()?)?;
    let listed = repo.stdout(&["ls-tree", "-z", &head, "--", "docs/knowledge"])?;
    Some(listed.split('\0').find_map(|entry| {
        let (meta, path) = entry.split_once('\t')?;
        match meta.split(' ').collect::<Vec<_>>().as_slice() {
            ["040000", "tree", tree] if path == "docs/knowledge" && pow::oid(tree) => Some((*tree).to_owned()),
            _ => None,
        }
    }))
}

/// 那棵树里的 Markdown。只要普通文件：软链接（120000）、子模块都不读；太大、不是 UTF-8 的跳过。
fn knowledge_documents(repo: &pow::Repo, tree: &str) -> Result<Vec<(String, String)>> {
    if !pow::oid(tree) {
        return Err(Error::Invalid);
    }
    let listed = repo.stdout(&["ls-tree", "-r", "-z", tree]).ok_or(Error::Unavailable)?;
    let mut wanted = vec![];
    for entry in listed.split('\0').filter(|entry| !entry.is_empty()) {
        let Some((meta, path)) = entry.split_once('\t') else { continue };
        if let [mode, "blob", oid] = meta.split(' ').collect::<Vec<_>>().as_slice()
            && matches!(*mode, "100644" | "100755")
            && path.ends_with(".md")
            && pow::oid(oid)
        {
            wanted.push((path.to_owned(), (*oid).to_owned()));
        }
        if wanted.len() > KNOWLEDGE_FILES {
            return Err(Error::Invalid);
        }
    }
    let oids: Vec<&str> = wanted.iter().map(|(_, oid)| oid.as_str()).collect();
    let blobs = repo.blobs(&oids, KNOWLEDGE_FILE, KNOWLEDGE_TOTAL).ok_or(Error::Unavailable)?;
    Ok(wanted
        .into_iter()
        .zip(blobs)
        .filter_map(|((path, _), blob)| Some((path, String::from_utf8(blob?).ok()?)))
        .collect())
}

struct NativeProof {
    access: Arc<Access>,
    db: PathBuf,
    git_root: PathBuf,
}

#[derive(Deserialize)]
struct LockedTask {
    worker: String,
    command: Vec<String>,
    policy: pow::Policy,
    evidence: pow::Evidence,
}

impl ProofVerifier for NativeProof {
    fn verify(&self, scope: &ProofScope<'_>, proof: &Proof) -> Result<()> {
        let recheck = self.verify_for_receipt(scope, proof)?;
        recheck(&super::db::open(&self.db)?)
    }

    fn verify_for_receipt(&self, scope: &ProofScope<'_>, proof: &Proof) -> Result<ReceiptCheck<'_>> {
        // Keep the registry stable, then pin the Git ref before opening the receipt transaction.
        let member_lock = self.access.members.intel_write_lock().map_err(|_| Error::Unavailable)?;
        let conn = super::db::open(&self.db)?;
        let document = task_document(&conn, scope.project_id, scope.work_id)?.ok_or(Error::Forbidden)?;
        let task: LockedTask = serde_json::from_str(&document).map_err(|_| Error::Storage)?;
        let data = self.access.members.intel_registry().map_err(|_| Error::Unavailable)?;
        let project = self.access.describe(&data, scope.project_id).ok_or(Error::Forbidden)?;
        if !project.repos.iter().any(|repo| repo == scope.repo)
            || task.worker != scope.to_member || task.command != scope.criteria
            || task.policy.source_ref != format!("refs/heads/{}", scope.branch)
            || task.policy.base_sha != proof.base_sha || task.evidence.head_sha != proof.head_sha
            || !self.access.allows(&data, &task.worker, scope.project_id, Permission::Write)
            || !self.access.allows(&data, &task.policy.tester, scope.project_id, Permission::Read)
            || task.policy.reviewers.iter().any(|r| !self.access.allows(&data, &r.member, scope.project_id, Permission::Read))
        { return Err(Error::Forbidden); }
        let repo = pow::Repo::open(&self.git_root.join(format!("{}.git", scope.repo))).ok_or(Error::Unavailable)?;
        if !pow::verify(&repo, &task.policy, &task.evidence).pass() || !diff_matches(&repo, proof) {
            return Err(Error::Forbidden);
        }
        let source = task.policy.source_ref;
        let head = proof.head_sha.clone();
        let git_lock = repo.hold_head(&source, &head).ok_or(Error::Forbidden)?;
        let (project, work) = (scope.project_id.to_owned(), scope.work_id.to_owned());
        Ok(Box::new(move |tx| {
            let _held = (&member_lock, &git_lock);
            if task_document(tx, &project, &work)?.as_deref() != Some(document.as_str()) {
                return Err(Error::Conflict);
            }
            if repo.head(&source).as_deref() != Some(head.as_str()) {
                return Err(Error::Forbidden);
            }
            Ok(())
        }))
    }
}

/// 出卡时在任务板上锁定任务（自己的卡轻档，给别人的卡标准档），审查结论记进任务的证据。
struct NativeTasks {
    access: Arc<Access>,
    db: PathBuf,
    git_root: PathBuf,
    shared_root: PathBuf,
}

impl NativeTasks {
    fn pod(&self) -> super::pod::Pod<'_> {
        super::pod::Pod { db: &self.db, shared_root: &self.shared_root, git_root: &self.git_root }
    }
}

fn pod_error(err: super::pod::Error) -> Error {
    match err {
        super::pod::Error::Denied => Error::Forbidden,
        super::pod::Error::Invalid => Error::Invalid,
        super::pod::Error::Missing => Error::NotFound,
        super::pod::Error::Conflict => Error::Conflict,
        super::pod::Error::Unavailable => Error::Unavailable,
    }
}

impl TaskFactory for NativeTasks {
    fn create_card(&self, project: &str, issuer: &str, worker: &str, title: &str, command: Option<Vec<String>>,
        reviewer: Option<&str>) -> Result<NewTask> {
        let _member_lock = self.access.members.intel_write_lock().map_err(|_| Error::Unavailable)?;
        let data = self.access.members.intel_registry().map_err(|_| Error::Unavailable)?;
        let made = self.pod().create_card(&data, issuer, project, worker, title, command, reviewer, &self.access.privacy)
            .map_err(pod_error)?;
        let text = |key: &str| made[key].as_str().map(str::to_owned).ok_or(Error::Storage);
        let branch = text("source_ref")?.strip_prefix("refs/heads/").ok_or(Error::Storage)?.to_owned();
        let command = made["command"].as_array().ok_or(Error::Storage)?.iter()
            .map(|arg| arg.as_str().map(str::to_owned).ok_or(Error::Storage)).collect::<Result<Vec<_>>>()?;
        Ok(NewTask { work_id: text("work_id")?, repo: text("repo")?, branch, base_sha: text("base_sha")?, command })
    }

    fn review(&self, project: &str, reviewer: &str, work_id: &str, head_sha: &str, verdict: &str, report_sha256: &str,
        is_link: bool) -> Result<()> {
        let _member_lock = self.access.members.intel_write_lock().map_err(|_| Error::Unavailable)?;
        let data = self.access.members.intel_registry().map_err(|_| Error::Unavailable)?;
        self.pod().review_card(&data, reviewer, project, work_id, head_sha, verdict, report_sha256, is_link)
            .map_err(pod_error)
    }

    fn merged(&self, project: &str, work_id: &str) -> bool {
        self.access.members.intel_registry().is_ok_and(|data| self.pod().merged(&data, project, work_id))
    }

    fn waiting_reviews(&self, project: &str) -> Vec<(String, Vec<String>)> {
        self.access.members.intel_registry().map(|data| self.pod().waiting_reviews(&data, project)).unwrap_or_default()
    }
}

fn task_document(conn: &Connection, project: &str, work: &str) -> Result<Option<String>> {
    Ok(conn.query_row("SELECT document FROM vessel_pod_tasks WHERE project=?1 AND work_id=?2",
        [project, work], |row| row.get(0)).optional()?)
}

fn diff_matches(repo: &pow::Repo, proof: &Proof) -> bool {
    let Some(raw) = repo.stdout(&["diff", "--numstat", "-z", "--no-ext-diff", "--no-textconv", "--no-renames",
        &proof.base_sha, &proof.head_sha, "--"]) else { return false; };
    let count = |n: &str| if n == "-" { Some(0) } else { n.parse::<u32>().ok() };
    let parse = |row: &str| {
        let mut fields = row.splitn(3, '\t');
        Some(ProofDiff { insertions: count(fields.next()?)?, deletions: count(fields.next()?)?,
            path: fields.next()?.to_owned() })
    };
    let Some(mut got) = raw.trim_end_matches('\0').split('\0').map(parse).collect::<Option<Vec<_>>>() else { return false; };
    let mut expected = proof.diff_stat.clone();
    got.sort_by(|a, b| a.path.cmp(&b.path));
    expected.sort_by(|a, b| a.path.cmp(&b.path));
    got == expected
}

/// The rehearsal schema keeps source numbers; the member registry uses one canonical project key.
pub(crate) struct Migration {
    db: PathBuf,
    privacy: Privacy,
}

const MIGRATED_PREFIX: &str = "8092-";

fn source_key(id: &str) -> Option<&str> {
    let key = id.strip_prefix(MIGRATED_PREFIX)?;
    (!key.is_empty() && key.len() <= 18 && key.bytes().all(|b| b.is_ascii_digit())).then_some(key)
}

impl Migration {
    pub(crate) fn open(db: &Path, hashes: Vec<String>) -> Result<Option<Self>> {
        let mut conn = super::db::open(db)?;
        if !conn.query_row("SELECT EXISTS (SELECT 1 FROM sqlite_schema WHERE type='view' AND name='vessel_pods')",
            [], |r| r.get::<_, bool>(0))?
        { return Ok(None); }

        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let sources = {
            let mut query = tx.prepare("SELECT project_id FROM vessel_pods
                WHERE EXISTS (SELECT 1 FROM kb_sections WHERE kb_sections.project_id=vessel_pods.project_id) LIMIT 257")?;
            query.query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?
        };
        if sources.len() > 256 { return Err(Error::Storage); }
        for source in sources {
            let canonical = format!("{MIGRATED_PREFIX}{source}");
            if source_key(&canonical).is_none() { return Err(Error::Storage); }
            tx.execute("UPDATE kb_sections SET project_id=?1 WHERE project_id=?2", params![canonical, source])?;
            tx.execute("UPDATE kb_fts SET scope=?1 WHERE scope=?2",
                params![vessel_intel::digest(&canonical), vessel_intel::digest(&source)])?;
        }
        tx.commit()?;
        Ok(Some(Self { db: db.to_owned(), privacy: Privacy::new(hashes) }))
    }

    fn safe_text(&self, text: String, foreign: &[String], fallback: &str) -> String {
        if text.is_empty() || text.len() > 240 || text.chars().any(char::is_control)
            || self.privacy.check(&text, foreign).is_err()
        { fallback.to_owned() } else { text }
    }

    fn has_relation(conn: &Connection, name: &str) -> Result<bool> {
        Ok(conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM sqlite_schema WHERE type IN ('table','view') AND name=?1)",
            [name],
            |r| r.get::<_, bool>(0),
        )?)
    }

    fn count_relation(conn: &Connection, name: &str) -> Result<i64> {
        if !Self::has_relation(conn, name)? {
            return Ok(0);
        }
        let sql = match name {
            "vessel_pods" => "SELECT count(*) FROM vessel_pods",
            "vessel_guide_archive" => "SELECT count(*) FROM vessel_guide_archive",
            "vessel_knowledge_terms" => "SELECT count(*) FROM vessel_knowledge_terms",
            "vessel_ecc_registry" => "SELECT count(*) FROM vessel_ecc_registry",
            "vessel_workflow_registry" => "SELECT count(*) FROM vessel_workflow_registry",
            "vessel_weekly" => "SELECT count(*) FROM vessel_weekly",
            _ => return Ok(0),
        };
        Ok(conn.query_row(sql, [], |r| r.get(0))?)
    }

    fn project(&self, conn: &Connection, project: &str, data: &Value) -> Result<Option<Value>> {
        let Some(source) = source_key(project) else { return Ok(None); };
        let row: Option<(String, i64)> = conn.query_row(
            "SELECT COALESCE(name,''), (SELECT count(*) FROM vessel_pow_archive a WHERE a.project_id=p.project_id)
             FROM vessel_pods p WHERE p.project_id=?1", [source], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        let weekly_count = if Self::has_relation(conn, "vessel_weekly")? {
            conn.query_row(
                "SELECT count(*) FROM vessel_weekly WHERE project_id IN (?1, ?2)",
                params![source, project],
                |r| r.get::<_, i64>(0),
            )?
        } else {
            0
        };
        Ok(row.map(|(name, pow)| json!({
            "project_id": project,
            "source_project_id": source,
            "name": self.safe_text(name, &other_project_labels(data, Some(project)), "迁移项目"),
            "historical_pow_count": pow,
            "weekly_count": weekly_count,
        })))
    }

    /// Extend an already-authorized Pod projection. Source tasks have no project id and are owner-only.
    pub(crate) fn augment(&self, data: &Value, view: &mut Value) -> Result<()> {
        let conn = super::db::open(&self.db)?;
        if let Some(project) = view["project"]["project_id"].as_str() {
            if let Some(info) = self.project(&conn, project, data)? { view["migration"] = info; }
            return Ok(());
        }
        let mut projects = Vec::new();
        for row in view["projects"].as_array().ok_or(Error::Storage)? {
            let project = row["project_id"].as_str().ok_or(Error::Storage)?;
            if let Some(info) = self.project(&conn, project, data)? { projects.push(info); }
        }
        let mut result = json!({"projects":projects});
        if view["owner"] == true {
            let mut query = conn.prepare("SELECT CAST(id AS TEXT), COALESCE(title,''), COALESCE(status,'')
                FROM vessel_task_board ORDER BY id LIMIT 100")?;
            let source = query.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?;
            let mut tasks = Vec::new();
            for row in source {
                let (id, title, status) = row?;
                if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) { continue; }
                tasks.push(json!({"source_id":id,"title":self.safe_text(title, &[], "迁移任务"),
                    "status":self.safe_text(status, &[], "unknown")}));
            }
            result["unassigned_tasks"] = json!(tasks);
            view["migration_totals"] = json!({
                "projects": Self::count_relation(&conn, "vessel_pods")?,
                "guides": Self::count_relation(&conn, "vessel_guide_archive")?,
                "terms": Self::count_relation(&conn, "vessel_knowledge_terms")?,
                "skills": Self::count_relation(&conn, "vessel_ecc_registry")?,
                "workflows": Self::count_relation(&conn, "vessel_workflow_registry")?,
                "weekly": Self::count_relation(&conn, "vessel_weekly")?,
            });
        }
        view["migration"] = result;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_domain_enforces_bm_and_bvl_boundaries_for_v4_routes() {
        for (method, uri, bm_ok, bvl_ok, brf_ok) in [
            (Method::GET, "/v1/projects/alpha/recall/rc-0123456789abcdef", true, true, false),
            (Method::GET, "/v1/projects/alpha/handovers", true, true, false),
            (Method::POST, "/v1/projects/alpha/handovers", true, true, false),
            (Method::GET, "/v1/projects/alpha/handovers/wk-20261202-1200-abcd", true, true, false),
            (Method::POST, "/v1/projects/alpha/handovers/wk-20261202-1200-abcd/annotate", true, false, false),
            (Method::POST, "/v1/projects/alpha/handovers/wk-20261202-1200-abcd/decide", true, false, false),
            (Method::POST, "/v1/projects/alpha/handovers/wk-20261202-1200-abcd/finalize", true, false, false),
            (Method::GET, "/v1/projects/alpha/audit/calls", true, true, false),
            (Method::POST, "/v1/projects/alpha/audit/calls", true, true, false),
            (Method::POST, "/v1/radar/inbox", false, false, true),
            (Method::GET, "/v1/radar/digest", true, true, false),
            (Method::POST, "/v1/radar/digest", true, false, false),
            (Method::GET, "/v1/projects/alpha/cards", true, true, false),
            (Method::POST, "/v1/projects/alpha/cards", true, true, false),
            (Method::DELETE, "/v1/projects/alpha/cards", true, false, false),
            (Method::POST, "/v1/projects/alpha/cards/wk-20261204-1200-abcd/review", true, true, false),
            (Method::POST, "/v1/projects/alpha/cards/wk-20261204-1200-abcd/notes", true, true, false),
            (Method::GET, "/v1/projects/alpha/cards/wk-20261204-1200-abcd/notes", true, false, false),
            (Method::POST, "/v1/projects/alpha/cards/wk-20261204-1200-abcd/merge", true, false, false),
            (Method::GET, "/v1/projects/alpha/weekly", true, true, false),
            (Method::POST, "/v1/projects/alpha/weekly", true, false, false),
            (Method::PATCH, "/v1/projects/alpha/weekly/wkrep-20261204-0123456789ab", true, false, false),
            (Method::POST, "/v1/projects/alpha/weekly/rollup", true, false, false),
        ] {
            assert_eq!(token_domain_allowed(&method, uri, "bm"), bm_ok, "bm {method} {uri}");
            assert_eq!(token_domain_allowed(&method, uri, "bvl"), bvl_ok, "bvl {method} {uri}");
            assert_eq!(token_domain_allowed(&method, uri, "brf"), brf_ok, "brf {method} {uri}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn knowledge_is_read_from_the_default_branch_without_links_or_submodules() {
        use crate::{git_gate::receive::server_git, proc};
        let root = crate::platform::preferred_tmp_dir().join(format!("kb-follow-{}", sign::hex(&sign::random(8))));
        std::fs::create_dir(&root).unwrap();
        struct Fixture(PathBuf);
        impl Drop for Fixture { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
        let _fixture = Fixture(root.clone());
        let path = root.join("alpha.git");
        std::fs::create_dir(&path).unwrap();
        let git = |args: &[&str], data: &[u8]| {
            let result = proc::run_input(server_git().current_dir(&path)
                .args(["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid"]).args(args), data, 8)
                .unwrap().unwrap();
            assert!(result.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&result.err));
            String::from_utf8(result.out).unwrap().trim().to_owned()
        };
        git(&["init", "--bare", "-b", "main"], b"");
        let blob = |text: &[u8]| git(&["hash-object", "-w", "--stdin"], text);
        let (guide, deep, note, big) = (blob("# 指南\n先读这个。".as_bytes()), blob(b"# Deep\nok"), blob(b"plain"),
            blob(&vec![b'x'; KNOWLEDGE_FILE + 1]));
        let target = blob(b"../../secret.md");
        let sub = git(&["mktree"], format!("100644 blob {deep}\tb.md\n").as_bytes());
        // 子模块指向别的仓库里的提交，本仓里没有这个对象。
        let module = "1".repeat(40);
        let knowledge = git(&["mktree", "--missing"], format!(
            "100644 blob {guide}\ta.md\n040000 tree {sub}\tsub\n120000 blob {target}\tlink.md\n\
             100644 blob {note}\tnotes.txt\n100644 blob {big}\tbig.md\n\
             160000 commit {module}\tmodule.md\n").as_bytes());
        let docs = git(&["mktree"], format!("040000 tree {knowledge}\tknowledge\n").as_bytes());
        let top = git(&["mktree"], format!("040000 tree {docs}\tdocs\n").as_bytes());
        let commit = git(&["commit-tree", &top, "-m", "docs"], b"");
        git(&["update-ref", "refs/heads/main", &commit], b"");

        let repo = pow::Repo::open(&path).unwrap();
        let tree = knowledge_tree(&repo).unwrap().unwrap();
        assert_eq!(tree, knowledge);
        let found = knowledge_documents(&repo, &tree).unwrap();
        assert_eq!(found, vec![("a.md".to_owned(), "# 指南\n先读这个。".to_owned()), ("sub/b.md".to_owned(), "# Deep\nok".to_owned())]);
        assert!(knowledge_documents(&repo, "not-a-tree").is_err());

        // 默认分支上没有 docs/knowledge：树号是空的。
        let bare = git(&["mktree"], b"");
        let empty = git(&["commit-tree", &bare, "-p", &commit, "-m", "drop docs"], b"");
        git(&["update-ref", "refs/heads/main", &empty], b"");
        assert_eq!(knowledge_tree(&repo), Some(None));
        // 批量读：顺序照给的，太大的给 None，合计超限整个不读。
        let both = repo.blobs(&[&guide, &big, &guide], 64, 1024).unwrap();
        assert_eq!(both, vec![Some("# 指南\n先读这个。".as_bytes().to_vec()), None, Some("# 指南\n先读这个。".as_bytes().to_vec())]);
        assert!(repo.blobs(&[&guide], 64, 4).is_none());
        assert!(repo.blobs(&["zz"], 64, 1024).is_none());
    }

    #[test]
    fn token_domain_restricts_confirm_token_header_to_bvl_requests_with_bm_prefix() {
        let headers_with = |tokens: &[&str]| {
            let mut h = HeaderMap::new();
            for tok in tokens {
                h.append("x-bridge-confirm-token", tok.parse().unwrap());
            }
            h
        };
        let bvl = concat!("bvl_", "domain_fixture_0123456789abcdef01234567");
        let bm = concat!("bm_", "domain_fixture_0123456789abcdef012345678");
        assert!(confirm_token_domain_allowed(&headers_with(&[]), "bm"));
        assert!(confirm_token_domain_allowed(&headers_with(&[]), "bvl"));
        assert!(confirm_token_domain_allowed(&headers_with(&[bm]), "bvl"));
        assert!(!confirm_token_domain_allowed(&headers_with(&[bvl]), "bvl"));
        assert!(!confirm_token_domain_allowed(&headers_with(&[bm, bm]), "bvl"));
        assert!(!confirm_token_domain_allowed(&headers_with(&[bm]), "bm"));
        assert!(!confirm_token_domain_allowed(&headers_with(&[bm]), "brf"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn v4_cards_review_link_isolation_and_rebase_re_return_e2e() {
        use axum::body::Body;
        use http_body_util::BodyExt;
        use hyper_util::{client::legacy::Client, rt::TokioExecutor};
        use crate::{git_gate::receive::server_git, members::store::write_private, proc};

        let root = crate::platform::preferred_tmp_dir().join(format!("intel-e2e-{}", sign::hex(&sign::random(8))));
        std::fs::create_dir_all(root.join("members")).unwrap();
        std::fs::create_dir_all(root.join("shared")).unwrap();
        let git_root = root.join("git");
        let repo_dir = git_root.join("alpha.git");
        std::fs::create_dir_all(&repo_dir).unwrap();
        struct Fixture(PathBuf);
        impl Drop for Fixture { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
        let _fixture = Fixture(root.clone());

        let git = |args: &[&str], data: &[u8]| {
            let result = proc::run_input(server_git().current_dir(&repo_dir)
                .args(["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid"]).args(args), data, 8)
                .unwrap().unwrap();
            assert!(result.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&result.err));
            String::from_utf8(result.out).unwrap().trim().to_owned()
        };
        git(&["init", "--bare", "-b", "main"], b"");
        let b0 = git(&["hash-object", "-w", "--stdin"], b"[package]\n");
        let t0 = git(&["mktree"], format!("100644 blob {b0}\tCargo.toml\n").as_bytes());
        let base = git(&["commit-tree", &t0, "-m", "base"], b"");
        git(&["update-ref", "refs/heads/main", &base], b"");

        let alice_bm = concat!("bm_", "e2e_alice_member_token_0123456789abcdef0123");
        let alice_bvl = concat!("bvl_", "e2e_alice_link_token_0123456789abcdef012345");
        let rev1_bm = concat!("bm_", "e2e_rev1_member_token_0123456789abcdef01234");
        let rev1_bvl = concat!("bvl_", "e2e_rev1_link_token_0123456789abcdef0123456");
        let exp = sign::now() as f64 + 3600.0;
        let active = json!({"role": "member", "status": "active"});
        let members_json = json!({
            "projects": {"alpha": {"repo": "alpha", "public_engineering": true}},
            "members": {"alice": {"role": "owner", "status": "active"}, "bob": active, "rev1": active, "rev2": active},
            "grants": {"bob": {"alpha": "handback"}, "rev1": {"alpha": "merge"}, "rev2": {"alpha": "ro"}}
        });
        let sessions_json = json!({
            "sessions": {},
            "tokens": {
                vessel_intel::digest(alice_bm): {"id": "t1", "member": "alice", "label": "bm", "created": 1.0, "exp": exp},
                vessel_intel::digest(alice_bvl): {"id": "t2", "member": "alice", "label": "bvl", "device": "dev-a", "created": 1.0, "exp": exp},
                vessel_intel::digest(rev1_bm): {"id": "t3", "member": "rev1", "label": "bm", "created": 1.0, "exp": exp},
                vessel_intel::digest(rev1_bvl): {"id": "t4", "member": "rev1", "label": "bvl", "device": "dev-r1", "created": 1.0, "exp": exp},
            }
        });
        write_private(&root.join("members/members.json"), &members_json.to_string()).unwrap();
        write_private(&root.join("members/sessions.json"), &sessions_json.to_string()).unwrap();

        let db = root.join("vessel.db");
        crate::vessel::decisions::initialize(&db).unwrap();
        crate::vessel::pod::initialize(&db).unwrap();
        vessel_intel::guard::initialize(&db).unwrap();

        let mut raw = serde_json::Map::new();
        raw.insert("members_git_root".into(), json!(git_root.to_str().unwrap()));
        raw.insert("vessel_shared_root".into(), json!(root.join("shared").to_str().unwrap()));
        let cfg = Config { raw, app: root.clone() };
        let members = Arc::new(Members::new(&cfg, &root, db.clone(), None));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (app, _intel_app) = router(&cfg, &db, addr, None, members.clone(), None).unwrap();
        let server = tokio::spawn(async move { let _ = axum::serve(listener, app).await; });
        let client = Client::builder(TokioExecutor::new()).build_http::<Body>();

        let send = |method: Method, path: &str, token: &str, payload: Option<Value>| {
            let client = client.clone();
            let uri = format!("http://{addr}{path}");
            let token = token.to_owned();
            async move {
                let req = Request::builder()
                    .method(method)
                    .uri(&uri)
                    .header("authorization", format!("Bearer {token}"))
                    .header("x-bridge", "1")
                    .header("content-type", "application/json")
                    .body(payload.map_or_else(Body::empty, |v| Body::from(v.to_string())))
                    .unwrap();
                let resp = client.request(req).await.unwrap();
                let code = resp.status().as_u16();
                let bytes = resp.into_body().collect().await.unwrap().to_bytes();
                (code, serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null))
            }
        };

        let pod = crate::vessel::pod::Pod { db: &db, shared_root: &root.join("shared"), git_root: &git_root };
        let data = members.intel_registry().unwrap();

        // --- S-P1-4 端到端：bvl_ 不能借 /cards/{work}/review 写严格档任务审查证据 ---
        let strict = pod.create(&data, "alice", "alpha", json!({
            "title": "严格档任务", "worker": "bob", "tester": "alice",
            "command": ["cargo", "test", "--locked"], "paths": ["Cargo.toml"], "max_files": 2,
            "reviewers": [{"member": "rev1", "provider": "openai"}, {"member": "rev2", "provider": "anthropic"}]
        })).unwrap();
        let strict_w = strict["work_id"].as_str().unwrap().to_owned();
        let b1 = git(&["hash-object", "-w", "--stdin"], b"[package]\nname = \"strict\"\n");
        let t1 = git(&["mktree"], format!("100644 blob {b1}\tCargo.toml\n").as_bytes());
        let h_strict = git(&["commit-tree", &t1, "-p", &base, "-m", "strict commit"], b"");
        git(&["update-ref", &format!("refs/heads/handback/bob/{strict_w}"), &h_strict], b"");
        pod.evidence(&data, "bob", "alpha", &strict_w, json!({"type":"handback","head_sha":h_strict})).unwrap();
        assert_eq!(send(Method::POST, "/v1/projects/alpha/threads", alice_bm, Some(json!({"title":"Strict","request_id":"strict-1"}))).await.0, 201);
        assert_eq!(send(Method::POST, "/v1/projects/alpha/threads/1/help", alice_bm, Some(json!({
            "work_id": strict_w, "repo": "alpha", "branch": format!("handback/bob/{strict_w}"),
            "goal": "Strict work", "prompt": "Check", "criteria": ["cargo", "test", "--locked"], "to_member": "bob"
        }))).await.0, 201);

        let rev_payload = json!({"head_sha": h_strict, "verdict": "pass", "report": "严格档审查通过"});
        let (code, body) = send(Method::POST, &format!("/v1/projects/alpha/cards/{strict_w}/review"), rev1_bvl, Some(rev_payload.clone())).await;
        assert_eq!(code, 403, "{body}");
        let strict_doc: Value = serde_json::from_str(&task_document(&Connection::open(&db).unwrap(), "alpha", &strict_w).unwrap().unwrap()).unwrap();
        assert!(strict_doc["evidence"]["reviews"].as_object().unwrap().is_empty());

        let (code, body) = send(Method::POST, &format!("/v1/projects/alpha/cards/{strict_w}/review"), rev1_bm, Some(rev_payload)).await;
        assert_eq!(code, 200, "{body}");

        // 标准档卡片：bvl_ 可以正常审查。
        let (code, std_card) = send(Method::POST, "/v1/projects/alpha/cards", alice_bm, Some(json!({"goal":"标准档任务","to_member":"bob"}))).await;
        assert_eq!(code, 201, "{std_card}");
        let std_w = std_card["work_id"].as_str().unwrap().to_owned();
        git(&["update-ref", &format!("refs/heads/handback/bob/{std_w}"), &h_strict], b"");
        pod.evidence(&data, "bob", "alpha", &std_w, json!({"type":"handback","head_sha":h_strict})).unwrap();
        let (code, body) = send(Method::POST, &format!("/v1/projects/alpha/cards/{std_w}/review"), alice_bvl,
            Some(json!({"head_sha": h_strict, "verdict": "pass", "report": "标准档审查通过"}))).await;
        assert_eq!(code, 200, "{body}");

        // --- S-P1-5 端到端：轻档卡交回 H1 -> main 推进 -> rebase 重置 help_cards -> 重交 H2 不重复发回执 ---
        let (code, light_card) = send(Method::POST, "/v1/projects/alpha/cards", alice_bm, Some(json!({"goal":"轻档变基重交"}))).await;
        assert_eq!(code, 201, "{light_card}");
        let light_w = light_card["work_id"].as_str().unwrap().to_owned();
        let light_thread = light_card["thread_id"].as_i64().unwrap();
        let cmd_sha = pow::command_digest(&["cargo".into(), "test".into(), "--locked".into()]);

        let b_h1 = git(&["hash-object", "-w", "--stdin"], b"[package]\nname = \"h1\"\n");
        let t_h1 = git(&["mktree"], format!("100644 blob {b_h1}\tCargo.toml\n").as_bytes());
        let h1 = git(&["commit-tree", &t_h1, "-p", &base, "-m", "h1"], b"");
        git(&["update-ref", &format!("refs/heads/handback/alice/{light_w}"), &h1], b"");
        pod.evidence(&data, "alice", "alpha", &light_w, json!({"type":"handback","head_sha":h1})).unwrap();
        pod.evidence(&data, "alice", "alpha", &light_w, json!({"type":"test","head_sha":h1,"command_sha256":cmd_sha,
            "exit_code":0,"output_sha256":"a".repeat(64)})).unwrap();
        let (code, ret1) = send(Method::POST, &format!("/v1/projects/alpha/help/{light_w}/return"), alice_bvl, Some(json!({
            "base_sha": base, "head_sha": h1, "test_exit_code": 0,
            "diff_stat": [{"path": "Cargo.toml", "insertions": 1, "deletions": 0}],
            "review": "pass", "summary": "First return"
        }))).await;
        assert_eq!((code, ret1["status"].as_str()), (200, Some("returned")), "{ret1}");

        let b_main = git(&["hash-object", "-w", "--stdin"], b"readme\n");
        let t_main = git(&["mktree"], format!("100644 blob {b0}\tCargo.toml\n100644 blob {b_main}\tREADME.md\n").as_bytes());
        let ahead = git(&["commit-tree", &t_main, "-p", &base, "-m", "main moved"], b"");
        git(&["update-ref", "refs/heads/main", &ahead], b"");
        let rebased = pod.rebase(&data, "alice", "alpha", &light_w).unwrap();
        assert_eq!((&rebased["changed"], &rebased["base_sha"]), (&json!(true), &json!(ahead)));

        let t_h2 = git(&["mktree"], format!("100644 blob {b_h1}\tCargo.toml\n100644 blob {b_main}\tREADME.md\n").as_bytes());
        let h2 = git(&["commit-tree", &t_h2, "-p", &ahead, "-m", "h2"], b"");
        git(&["update-ref", &format!("refs/heads/handback/alice/{light_w}"), &h2], b"");
        pod.evidence(&data, "alice", "alpha", &light_w, json!({"type":"handback","head_sha":h2})).unwrap();
        pod.evidence(&data, "alice", "alpha", &light_w, json!({"type":"test","head_sha":h2,"command_sha256":cmd_sha,
            "exit_code":0,"output_sha256":"b".repeat(64)})).unwrap();
        let (code, ret2) = send(Method::POST, &format!("/v1/projects/alpha/help/{light_w}/return"), alice_bvl, Some(json!({
            "base_sha": ahead, "head_sha": h2, "test_exit_code": 0,
            "diff_stat": [{"path": "Cargo.toml", "insertions": 1, "deletions": 0}],
            "review": "pass", "summary": "Rebased return"
        }))).await;
        assert_eq!(code, 200, "{ret2}");
        assert_eq!((ret2["status"].as_str(), ret2["proof"]["head_sha"].as_str()), (Some("returned"), Some(h2.as_str())));
        let receipts: i64 = Connection::open(&db).unwrap().query_row(
            "SELECT count(*) FROM chat_messages WHERE project_id='alpha' AND thread_id=?1 AND kind='receipt'",
            params![light_thread],
            |r| r.get(0),
        ).unwrap();
        assert_eq!(receipts, 1);

        server.abort();
    }

    #[test]
    fn disabled_components_fails_closed_on_unknown_or_malformed_values() {
        let mut cfg = Config { raw: Default::default(), app: PathBuf::from("/fixture") };
        assert_eq!(disabled_components(&cfg), Ok(vec![]));
        cfg.raw.insert("vessel_disabled_components".into(), json!(["weekly", "radar", "weekly"]));
        assert_eq!(disabled_components(&cfg), Ok(vec![ComponentId::Weekly, ComponentId::Radar]));
        cfg.raw.insert("vessel_disabled_components".into(), json!(["weekly", "unknown_comp"]));
        assert_eq!(disabled_components(&cfg), Err(Error::Invalid));
        cfg.raw.insert("vessel_disabled_components".into(), json!("weekly"));
        assert_eq!(disabled_components(&cfg), Err(Error::Invalid));
        cfg.raw.insert("vessel_disabled_components".into(), json!([123]));
        assert_eq!(disabled_components(&cfg), Err(Error::Invalid));
    }

    #[test]
    fn migration_augment_adds_weekly_count_and_migration_totals() {
        let root = crate::platform::preferred_tmp_dir().join(format!("mig-totals-{}", sign::hex(&sign::random(6))));
        std::fs::create_dir_all(&root).unwrap();
        struct Temp(PathBuf);
        impl Drop for Temp { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
        let _tmp = Temp(root.clone());
        let db = root.join("mig.db");
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch("
            CREATE VIEW vessel_pods AS SELECT '7' AS project_id, 'Alpha' AS name;
            CREATE TABLE kb_sections(project_id TEXT);
            CREATE TABLE vessel_pow_archive(project_id TEXT);
            CREATE TABLE vessel_task_board(id INTEGER, title TEXT, status TEXT);
            CREATE TABLE vessel_guide_archive(path TEXT);
            INSERT INTO vessel_guide_archive VALUES ('a.md'), ('b.md');
            CREATE VIEW vessel_knowledge_terms AS SELECT '7' AS project_id, 't1' AS term;
            CREATE TABLE vessel_ecc_registry(name TEXT);
            INSERT INTO vessel_ecc_registry VALUES ('s1'), ('s2'), ('s3');
            CREATE VIEW vessel_workflow_registry AS SELECT 1 AS id, 'wf' AS title;
            CREATE VIEW vessel_weekly AS SELECT '7' AS project_id, 'entry' AS source, 1 AS source_id
                UNION ALL SELECT '8092-7', 'report', 2;
        ").unwrap();
        drop(conn);

        let migration = Migration::open(&db, vec![]).unwrap().unwrap();
        let data = json!({"projects": {"8092-7": {"repo": "alpha"}}, "members": {}});
        let mut owner_catalog = json!({"owner": true, "projects": [{"project_id": "8092-7"}]});
        migration.augment(&data, &mut owner_catalog).unwrap();
        assert_eq!(owner_catalog["migration_totals"], json!({
            "projects": 1, "guides": 2, "terms": 1, "skills": 3, "workflows": 1, "weekly": 2
        }));
        assert_eq!(owner_catalog["migration"]["projects"][0]["weekly_count"], 2);

        // 非管理员不得看到跨项目全局 migration_totals
        let mut member_catalog = json!({"owner": false, "projects": [{"project_id": "8092-7"}]});
        migration.augment(&data, &mut member_catalog).unwrap();
        assert!(member_catalog.get("migration_totals").is_none());
        assert_eq!(member_catalog["migration"]["projects"][0]["weekly_count"], 2);

        let mut detail = json!({"project": {"project_id": "8092-7"}});
        migration.augment(&data, &mut detail).unwrap();
        assert_eq!(detail["migration"]["weekly_count"], 2);
        assert_eq!(detail["migration"]["source_project_id"], "7");
    }
}
