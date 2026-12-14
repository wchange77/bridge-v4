use std::{net::{IpAddr, SocketAddr}, path::{Path, PathBuf}, sync::Arc};

use axum::{Router, extract::Request, middleware::{self, Next}, response::Response};
use http::{HeaderMap, Method};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Deserialize;
use serde_json::{Value, json};
use vessel_intel::{App, ComponentId, Database, EmbeddedAccess, Error, Identity, KnowledgeSource, NewTask, Outbound, Permission, Privacy, Project,
    Proof, ProofDiff, ProofScope, ProofVerifier, ReceiptCheck, Result, TaskFactory, parse_component_id, parse_http_url, read_secret_env_file};

use crate::{auth::bearer, config::Config, members::{Members, registry::{Level, level, map, repo_of, valid_project}}, pow, sign};

const SENSITIVE_LOOPBACK_PORTS: &[u16] = &[22, 445, 8091, 8790, 8791, 8792, 19527];
use vessel_intel::official_deepseek_endpoint;

struct Access {
    members: Arc<Members>,
    privacy: Privacy,
    radar_digest: Option<String>,
    mock_deepseek: bool,
    deepseek_outbound: bool,
}

impl Access {
    fn describe(&self, data: &Value, id: &str) -> Option<Project> {
        let repo = super::join::public_repo(data, id, &self.privacy)?;
        let project_approved = data["projects"]
            .get(id)
            .and_then(Value::as_object)
            .and_then(|row| row.get("allow_deepseek"))
            .and_then(Value::as_bool)
            == Some(true);
        let allow_deepseek = self.mock_deepseek || (self.deepseek_outbound && project_approved);
        Some(Project { public_engineering: true, allow_deepseek,
            repos: vec![repo.to_owned()], aliases: Vec::new() })
    }

    fn allows(&self, data: &Value, member: &str, project: &str, permission: Permission) -> bool {
        !service_actor(member) && self.describe(data, project).is_some()
            && level(data, member, project).is_some_and(|access| permission == Permission::Read || access != Level::Read)
    }
}

pub(super) fn service_actor(member: &str) -> bool { matches!(member, "vessel-bot" | "vessel-system") }

impl EmbeddedAccess for Access {
    fn link_device(&self, headers: &HeaderMap, member: &str) -> Result<String> {
        self.members.intel_link_device(headers, member)
    }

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
        ["", "v1", "projects", _, "help", _, "execution"] if matches!(*method, Method::GET | Method::POST) => supplied == "bvl",
        ["", "v1", "projects", _, "help"] if *method == Method::GET => matches!(supplied, "bm" | "bvl"),
        ["", "v1", "projects", _, "cards"] if matches!(*method, Method::GET | Method::POST) => matches!(supplied, "bm" | "bvl"),
        ["", "v1", "projects", _, "cards" | "card-requests", _] if *method == Method::GET => matches!(supplied, "bm" | "bvl"),
        ["", "v1", "projects", _, "cards", _, "notes"] if *method == Method::GET => matches!(supplied, "bm" | "bvl"),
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

pub(super) async fn token_domain(request: Request, next: Next) -> std::result::Result<Response, Error> {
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
    let is_link_sse = *request.method() == Method::GET
        && matches!(
            request.uri().path().split('/').collect::<Vec<_>>().as_slice(),
            ["", "v1", "projects", _, "link", "events"]
        );
    let mut response = next.run(request).await;
    if is_link_sse
        && response.status().is_success()
        && response
            .headers()
            .get(http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.split(';').next())
            .map(str::trim)
            .is_some_and(|mt| mt.eq_ignore_ascii_case("text/event-stream"))
    {
        response
            .extensions_mut()
            .insert(super::egress_guard::TrustedStreamingResponse::VesselSse);
    }
    Ok(response)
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

fn validate_embedded_karpo_url(raw: &str) -> Result<()> {
    if raw.contains('%') {
        return Err(Error::Invalid);
    }
    let url = parse_http_url(raw)?;
    if url.scheme() != "http"
        || url.query().is_some()
        || url.path() != "/v1/systemone"
    {
        return Err(Error::Invalid);
    }
    let host = url.host_str().ok_or(Error::Invalid)?;
    let ip: IpAddr = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host)
        .parse()
        .map_err(|_| Error::Invalid)?;
    if !super::join::is_cleartext_allowed_ip(ip) {
        return Err(Error::Invalid);
    }
    if !url
        .port_or_known_default()
        .is_some_and(|p| p >= 1024 && !SENSITIVE_LOOPBACK_PORTS.contains(&p))
    {
        return Err(Error::Invalid);
    }
    Ok(())
}

pub(crate) fn embedded_outbound_with<F>(mut env: F) -> Result<Outbound>
where
    F: FnMut(&str) -> Option<String>,
{
    let non_empty = |val: Option<String>| val.filter(|s| !s.trim().is_empty());
    let mut outbound = Outbound::default();

    let egress_socket = non_empty(env("VESSEL_EGRESS_SOCKET"));
    let egress_peer_user = non_empty(env("VESSEL_EGRESS_PEER_USER"));
    let egress_peer_uid = non_empty(env("VESSEL_EGRESS_PEER_UID"));
    let ds_env_file = non_empty(env("VESSEL_DEEPSEEK_ENV_FILE"));
    let egress_token_file = non_empty(env("VESSEL_EGRESS_TOKEN_FILE"));
    let karpo_url = non_empty(env("VESSEL_LOCAL_LLM_URL"));
    let karpo_model = non_empty(env("VESSEL_LOCAL_LLM_MODEL"));
    let ds_model = non_empty(env("VESSEL_DEEPSEEK_MODEL"));
    let ds_proxy = non_empty(env("VESSEL_DEEPSEEK_PROXY_URL"));
    let ds_base = non_empty(env("DEEPSEEK_BASE_URL"));
    let ds_key = non_empty(env("DEEPSEEK_API_KEY"));

    // Legacy loopback HTTP DeepSeek proxy is permanently rejected: controlled proxies must use
    // SO_PEERCRED-verified Unix sockets, and real DeepSeek keys may only go to official TLS endpoints.
    if ds_proxy.is_some() {
        return Err(Error::Invalid);
    }

    if let Some(sock_raw) = egress_socket {
        #[cfg(not(unix))]
        {
            let _ = (sock_raw, egress_peer_user, egress_peer_uid);
            return Err(Error::Invalid);
        }
        #[cfg(unix)]
        {
            // B-tier Unix socket mode forbids mixing with HTTP/direct URLs or real DeepSeek keys.
            if karpo_url.is_some()
                || ds_base.is_some()
                || ds_key.is_some()
                || ds_env_file.is_some()
                || (karpo_model.is_none() && ds_model.is_none())
            {
                return Err(Error::Invalid);
            }
            let expected_peer_uid = match (egress_peer_user, egress_peer_uid) {
                (Some(user), None) => vessel_intel::lookup_uid(&user)?,
                (None, Some(uid_raw)) => uid_raw.trim().parse::<u32>().map_err(|_| Error::Invalid)?,
                _ => return Err(Error::Invalid),
            };
            let auth_path = egress_token_file.ok_or(Error::Forbidden)?;
            let egress_auth = read_secret_env_file(Path::new(&auth_path), &["VESSEL_EGRESS_TOKEN"])?;
            let sock = Path::new(&sock_raw);
            if let Some(model) = karpo_model {
                outbound = outbound.with_unix_local_llm(sock, expected_peer_uid, &model, egress_auth.clone())?;
            }
            if let Some(model) = ds_model {
                outbound = outbound.with_unix_deepseek(sock, expected_peer_uid, model, egress_auth)?;
            }
            return Ok(outbound);
        }
    }

    if egress_peer_user.is_some() || egress_peer_uid.is_some() || egress_token_file.is_some() {
        return Err(Error::Invalid);
    }

    match (karpo_url, karpo_model) {
        (Some(url), Some(model)) => {
            validate_embedded_karpo_url(&url)?;
            outbound = outbound.with_local_llm(&url, &model)?;
        }
        (None, None) => {}
        _ => return Err(Error::Invalid),
    }

    let any_ds = ds_model.is_some() || ds_base.is_some() || ds_env_file.is_some();
    if any_ds {
        let model = ds_model.ok_or(Error::Invalid)?;
        let endpoint = ds_base.unwrap_or_else(official_deepseek_endpoint);
        let secret = match ds_env_file {
            Some(path) => read_secret_env_file(Path::new(&path), &["DEEPSEEK_API_KEY"])?,
            None => ds_key.ok_or(Error::Forbidden)?,
        };
        outbound = outbound.with_deepseek_endpoint(&endpoint, model, secret)?;
    }

    Ok(outbound)
}

fn embedded_outbound_from_env() -> Result<Outbound> {
    embedded_outbound_with(|key| std::env::var(key).ok())
}

pub(crate) fn router(cfg: &Config, db: &Path, addrs: &[SocketAddr], published_origin: Option<&str>,
    members: Arc<Members>, mock: Option<String>) -> Result<(Router, App)> {
    let outbound = if mock.is_some() {
        Outbound::default()
    } else {
        embedded_outbound_from_env()?
    };
    router_with_outbound(cfg, db, addrs, published_origin, members, mock, outbound)
}

pub(crate) fn router_with_outbound(cfg: &Config, db: &Path, addrs: &[SocketAddr], published_origin: Option<&str>,
    members: Arc<Members>, mock: Option<String>, outbound: Outbound) -> Result<(Router, App)> {
    let hashes = fingerprints(cfg)?;
    let disabled = disabled_components(cfg)?;
    let radar_digest = cfg.str("vessel_radar_token_sha256").map(str::to_owned);
    if radar_digest.as_deref().is_some_and(|h| !pow::sha256(h)) { return Err(Error::Invalid); }
    let mut origins = cfg.strings("vessel_intel_origins");
    origins.extend(published_origin.map(str::to_owned));
    for addr in addrs {
        if !addr.ip().is_unspecified() {
            let host = if addr.port() == 80 {
                match addr.ip() { IpAddr::V4(ip) => ip.to_string(), IpAddr::V6(ip) => format!("[{ip}]") }
            } else { addr.to_string() };
            let origin = format!("http://{host}");
            if !origins.iter().any(|existing| existing == &origin) {
                origins.push(origin);
            }
        }
    }
    let mock_deepseek = mock.is_some();
    let deepseek_outbound = outbound.has_deepseek();
    let access = Arc::new(Access {
        members,
        privacy: Privacy::new(hashes.clone()),
        radar_digest,
        mock_deepseek,
        deepseek_outbound,
    });
    let app = App::with_embedded_outbound(Database::open(db)?, access.clone(), Privacy::new(hashes), origins, mock, outbound)?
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
    work_id: String,
    worker: String,
    command: Vec<String>,
    policy: pow::Policy,
    evidence: pow::Evidence,
}

impl LockedTask {
    fn matches(&self, scope: &ProofScope<'_>) -> bool {
        self.work_id == scope.work_id && self.worker == scope.to_member && self.command == scope.criteria
            && pow::command_digest(&self.command) == self.policy.command_sha256
            && self.policy.source_ref.strip_prefix("refs/heads/") == Some(scope.branch)
    }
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
            || !task.matches(scope)
            || task.policy.base_sha != proof.base_sha || task.evidence.head_sha != proof.head_sha
            || !self.access.allows(&data, &task.worker, scope.project_id, Permission::Write)
            || !self.access.allows(&data, &task.policy.tester, scope.project_id, Permission::Read)
            || task.policy.reviewers.iter().any(|r| !self.access.allows(&data, &r.member, scope.project_id, Permission::Read))
        { return Err(Error::Forbidden); }
        let repo = pow::Repo::open(&self.git_root.join(format!("{}.git", scope.repo))).ok_or(Error::Unavailable)?;
        if let (Some(command), Some(output)) = (&proof.command_sha256, &proof.output_sha256)
            && task.evidence.test.as_ref().is_none_or(|test| &test.command_sha256 != command || &test.output_sha256 != output)
        { return Err(Error::Conflict); }
        if !pow::verify(&repo, &task.policy, &task.evidence).pass() || !diff_matches(&repo, proof) {
            return Err(Error::Forbidden);
        }
        let source = task.policy.source_ref;
        let head = proof.head_sha.clone();
        let git_lock = repo.hold_head(&source, &head).ok_or(Error::Forbidden)?;
        let target = repo.head(&task.policy.target_ref).ok_or(Error::Conflict)?;
        if target != task.policy.base_sha && target != head
            && !(pow::merged(&repo, scope.project_id, scope.work_id).as_deref() == Some(&head) && repo.ancestry(&head, &target))
        { return Err(Error::Conflict); }
        let target_lock = repo.hold_head(&task.policy.target_ref, &target).ok_or(Error::Conflict)?;
        let (project, work) = (scope.project_id.to_owned(), scope.work_id.to_owned());
        Ok(Box::new(move |tx| {
            let _held = (&member_lock, &git_lock, &target_lock);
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
    fn execution_source(&self, scope: &ProofScope<'_>) -> Result<vessel_intel::ExecutionSource<'_>> {
        // 与回执同一锁顺序，成员表 -> Git -> SQLite。Git 引用不存在时也要锁住“不存在”。
        let member_lock = self.access.members.intel_write_lock().map_err(|_| Error::Unavailable)?;
        let data = self.access.members.intel_registry().map_err(|_| Error::Unavailable)?;
        let project = self.access.describe(&data, scope.project_id).ok_or(Error::Forbidden)?;
        let document = task_document(&super::db::open(&self.db)?, scope.project_id, scope.work_id)?.ok_or(Error::Conflict)?;
        let task: LockedTask = serde_json::from_str(&document).map_err(|_| Error::Storage)?;
        if !project.repos.iter().any(|repo| repo == scope.repo) || !task.matches(scope)
            || !self.access.allows(&data, scope.to_member, scope.project_id, Permission::Write)
        { return Err(Error::Forbidden); }
        let repo = pow::Repo::open(&self.git_root.join(format!("{}.git", scope.repo))).ok_or(Error::Unavailable)?;
        if pow::merged(&repo, scope.project_id, scope.work_id).is_some() { return Err(Error::Conflict); }
        let base = task.policy.base_sha;
        let source = task.policy.source_ref;
        let branch = repo.head(&source);
        let expected = branch.clone().unwrap_or_else(|| "0".repeat(base.len()));
        let git_lock = repo.hold_head(&source, &expected).ok_or(Error::Conflict)?;
        if branch.is_none() && !task.evidence.head_sha.is_empty() { return Err(Error::Conflict); }
        let head = branch.unwrap_or_else(|| base.clone());
        if !repo.ancestry(&base, &head) { return Err(Error::Conflict); }
        let (project, work) = (scope.project_id.to_owned(), scope.work_id.to_owned());
        Ok(vessel_intel::ExecutionSource { base_sha: base, head_sha: head, paths: task.policy.paths, recheck: Box::new(move |tx| {
            let _held = (&member_lock, &git_lock);
            if task_document(tx, &project, &work)?.as_deref() != Some(document.as_str()) {
                return Err(Error::Conflict);
            }
            Ok(())
        }) })
    }

    fn scope_child(&self, task: &mut vessel_intel::PendingPodTask, paths: &[String], base: &str) -> Result<()> {
        super::pod::scope_child(task, paths, base).map_err(pod_error)
    }

    fn card_task(&self, db: &Connection, scope: &ProofScope<'_>) -> Option<bool> {
        let Some(doc) = task_document(db, scope.project_id, scope.work_id).ok()? else { return Some(false) };
        let task: LockedTask = serde_json::from_str(&doc).ok()?;
        Some(task.matches(scope))
    }


    fn create_card(&self, project: &str, issuer: &str, worker: &str, title: &str, command: Option<Vec<String>>,
        reviewer: Option<&str>) -> Result<NewTask> {
        let _member_lock = self.access.members.intel_write_lock().map_err(|_| Error::Unavailable)?;
        let data = self.access.members.intel_registry().map_err(|_| Error::Unavailable)?;
        let prepared = self.pod().prepare_card(&data, issuer, project, worker, title, command, reviewer, &self.access.privacy)
            .map_err(pod_error)?;
        let branch = prepared.source_ref.strip_prefix("refs/heads/").ok_or(Error::Storage)?.to_owned();
        let pending = vessel_intel::PendingPodTask {
            project: prepared.project,
            work_id: prepared.work_id.clone(),
            document: prepared.document,
            source_ref: prepared.source_ref,
        };
        Ok(NewTask {
            work_id: prepared.work_id,
            repo: prepared.repo,
            branch,
            base_sha: prepared.base_sha,
            command: prepared.command,
            pending_pod_task: Some(pending),
        })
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

    fn merged_work_ids(&self, project: &str) -> Option<std::collections::BTreeSet<String>> {
        self.access.members.intel_registry().ok().map(|data| self.pod().merged_work_ids(&data, project))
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
            (Method::GET, "/v1/projects/alpha/help/wk-20261204-1200-abcd/execution", false, true, false),
            (Method::POST, "/v1/projects/alpha/help/wk-20261204-1200-abcd/execution", false, true, false),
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
            (Method::GET, "/v1/projects/alpha/cards/wk-20261204-1200-abcd", true, true, false),
            (Method::GET, "/v1/projects/alpha/card-requests/reconnect-01", true, true, false),
            (Method::POST, "/v1/projects/alpha/card-requests/reconnect-01", true, false, false),
            (Method::POST, "/v1/projects/alpha/cards", true, true, false),
            (Method::DELETE, "/v1/projects/alpha/cards", true, false, false),
            (Method::POST, "/v1/projects/alpha/cards/wk-20261204-1200-abcd/review", true, true, false),
            (Method::POST, "/v1/projects/alpha/cards/wk-20261204-1200-abcd/notes", true, true, false),
            (Method::GET, "/v1/projects/alpha/cards/wk-20261204-1200-abcd/notes", true, true, false),
            (Method::GET, "/v1/projects/alpha/cards/wk-20261204-1200-abcd/discussion", true, false, false),
            (Method::POST, "/v1/projects/alpha/cards/wk-20261204-1200-abcd/discussion", true, false, false),
            (Method::GET, "/v1/projects/alpha/card-decisions", true, false, false),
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
        let other = concat!("bvl_", "e2e_alice_link_other_0123456789abcdef012345");
        let third = concat!("bvl_", "e2e_alice_link_third_0123456789abcdef012345");
        let bob_link = concat!("bvl_", "e2e_bob_link_device_0123456789abcdef0123456");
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
                vessel_intel::digest(other): {"id": "t5", "member": "alice", "device": "dev-b", "created": 1.0, "exp": exp},
                vessel_intel::digest(bob_link): {"id": "t7", "member": "bob", "device": "dev-worker", "created": 1.0, "exp": exp},
                vessel_intel::digest(third): {"id": "t6", "member": "alice", "device": "dev-c", "created": 1.0, "exp": exp},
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
        let (app, _intel_app) = router(&cfg, &db, &[addr], None, members.clone(), None).unwrap();
        let server = tokio::spawn(async move { let _ = axum::serve(listener, app).await; });
        let client = Client::builder(TokioExecutor::new()).build_http::<Body>();

        let send_at = |method: Method, path: &str, token: &str, payload: Option<Value>, round: Option<i64>| {
            let client = client.clone();
            let uri = format!("http://{addr}{path}");
            let token = token.to_owned();
            async move {
                let mut req = Request::builder().method(method).uri(&uri);
                if let Some(round) = round { req = req.header("x-bridge-execution-round", round.to_string()); }
                let req = req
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

        let send = |method, path: &str, token: &str, payload| send_at(method, path, token, payload, None);
        let pod = crate::vessel::pod::Pod { db: &db, shared_root: &root.join("shared"), git_root: &git_root };
        let data = members.intel_registry().unwrap();

        let metadata = super::super::join::Metadata::configured(&cfg, &[addr], Privacy::default()).unwrap();
        let join = |path: &str, token: &str| {
            let req = Request::builder().uri(path).header("authorization", format!("Bearer {token}")).body(Body::empty()).unwrap();
            metadata.response(&members, &req)
        };
        let response = join("/api/vessel/join-info?project=alpha", alice_bvl);
        assert_eq!(response.status(), 200);
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let grant: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(grant["projects"][0]["access"], "owner");
        assert_eq!(grant["projects"][0]["recipients"], json!([{"member":"alice","access":"owner"},
            {"member":"bob","access":"handback"},{"member":"rev1","access":"merge"}]));
        assert_eq!(join("/api/vessel/join-info?project=alpha&project=alpha", alice_bm).status(), 400);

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
        let (code, std_card) = send(Method::POST, "/v1/projects/alpha/cards", alice_bm, Some(json!({"goal":"标准档任务","to_member":"bob","request_id":"project-dispatch-01"}))).await;
        assert_eq!(code, 201, "{std_card}");
        let std_w = std_card["work_id"].as_str().unwrap().to_owned();
        assert_eq!(std_card["task"], true);
        let (_, located) = send(Method::GET, &format!("/v1/projects/alpha/cards/{std_w}"), alice_bvl, None).await;
        assert_eq!(located["task"], true);
        let (_, recovered) = send(Method::GET, "/v1/projects/alpha/card-requests/project-dispatch-01", alice_bvl, None).await;
        assert_eq!(recovered, std_card);
        assert_eq!(send(Method::GET, "/v1/projects/alpha/card-requests/project-dispatch-01", rev1_bvl, None).await.0, 404);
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

        let guard = |task: &Value| json!({"work_id":light_w,"head_sha":task["head_sha"],
            "base_sha":task["base_sha"],"acceptance_sha256":task["acceptance_sha256"]});
        let current = || pod.view(&data, "alice", "alpha", Some(&light_w), 0).unwrap()["tasks"][0].clone();
        let first = guard(&current());
        assert_eq!(first["head_sha"], h1);
        assert_eq!(ret1["task"], true);
        let discussion = format!("/v1/projects/alpha/cards/{light_w}/discussion");
        let decisions = "/v1/projects/alpha/card-decisions";
        for route in [discussion.as_str(),decisions] {
            assert_eq!(send(Method::GET, route, alice_bvl, None).await.0, 403);
        }
        let (code, catalog) = send(Method::GET, decisions, alice_bm, None).await;
        assert_eq!(code, 200, "{catalog}");
        let original = &catalog["sources"][0];
        assert_eq!(original["work_id"],light_w);
        assert_eq!(original["kind"],"receipt");
        assert_eq!(original["summary"],"First return");
        assert_eq!(original["sha256"],vessel_intel::digest("First return"));
        assert!(original["at"].is_i64());
        let (_,talk) = send(Method::GET,&discussion,alice_bm,None).await;
        assert_eq!(&talk["sources"][1],original);
        let question = json!({"expected_member":"alice","thread_id":light_thread,"request_id":"ask-receipt-1",
            "target_id":original["source_id"],"target_sha256":original["sha256"],"text":"这次验收覆盖哪些改动？"});
        // 同一基线重交不应沿用第一次回执。原样重放保持有效，变更时完整保留旧证据。
        let single = format!("/v1/projects/alpha/cards/{light_w}");
        let back = format!("/v1/projects/alpha/help/{light_w}/return");
        pod.evidence(&data, "alice", "alpha", &light_w, json!({"type":"handback","head_sha":h1})).unwrap();
        assert_eq!(send(Method::GET, &single, alice_bvl, None).await.1["proof"], ret1["proof"]);
        let revised = git(&["commit-tree", &t_h1, "-p", &base, "-m", "replacement"], b"");
        git(&["update-ref", &format!("refs/heads/handback/alice/{light_w}"), &revised], b"");
        pod.evidence(&data, "alice", "alpha", &light_w, json!({"type":"handback","head_sha":revised})).unwrap();
        let (_, reopened) = send(Method::GET, &single, alice_bvl, None).await;
        assert_eq!(reopened["status"], "accepted");
        assert_eq!(reopened["proof"], Value::Null);
        assert_eq!(send(Method::GET,decisions,alice_bm,None).await.1["sources"],json!([]));
        assert_eq!(send(Method::POST,&discussion,alice_bm,Some(question.clone())).await.0,409);
        let saved: (String, String) = Connection::open(&db).unwrap().query_row(
            "SELECT document,proof FROM vessel_pod_receipts WHERE project='alpha' AND work_id=?1",
            [&light_w], |row| Ok((row.get(0)?, row.get(1)?))).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&saved.0).unwrap()["evidence"]["head_sha"], h1);
        assert_eq!(serde_json::from_str::<Value>(&saved.1).unwrap(), ret1["proof"]);
        assert_ne!(send(Method::POST, &back, alice_bvl, Some(ret1["proof"].clone())).await.0, 200);
        let mut proof = ret1["proof"].clone();
        proof["head_sha"] = json!(revised);
        proof["command_sha256"] = json!(cmd_sha);
        assert_eq!(send(Method::POST, &back, alice_bvl, Some(proof.clone())).await.0, 400);
        proof["output_sha256"] = json!("c".repeat(64));
        assert_eq!(send(Method::POST, &back, alice_bvl, Some(proof.clone())).await.0, 409);
        pod.evidence(&data, "alice", "alpha", &light_w, json!({"type":"test","head_sha":revised,"command_sha256":cmd_sha,
            "exit_code":0,"output_sha256":"c".repeat(64)})).unwrap();
        for key in ["command_sha256", "output_sha256"] {
            let mut stale = proof.clone();
            stale[key] = json!("d".repeat(64));
            assert_eq!(send(Method::POST, &back, alice_bvl, Some(stale)).await.0, 409);
        }
        let (code, receipt) = send(Method::POST, &back, alice_bvl, Some(proof.clone())).await;
        assert_eq!(code, 200);
        assert_eq!(receipt["proof"], proof);
        assert_eq!(send(Method::POST, &back, alice_bvl, Some(proof)).await.1, receipt);

        // 交回 B 与 A 的文字相同，旧引用仍然必须失效。
        let (_,fresh) = send(Method::GET,decisions,alice_bm,None).await;
        assert_eq!(fresh["sources"][0]["sha256"],original["sha256"]);
        assert_ne!(fresh["sources"][0]["source_id"],original["source_id"]);
        assert_eq!(send(Method::POST,&discussion,alice_bm,Some(question)).await.0,409);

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
        assert!(matches!(pod.merge(&data,"alice","alpha",first.clone()), Err(super::super::pod::Error::Conflict)));
        assert_eq!(git(&["rev-parse","main"], b""), ahead);
        assert_ne!(send(Method::POST, &format!("/v1/projects/alpha/help/{light_w}/return"), alice_bvl,
            Some(ret1["proof"].clone())).await.0, 200);
        let (_, unchanged) = send(Method::GET, &format!("/v1/projects/alpha/cards/{light_w}"), alice_bvl, None).await;
        assert_eq!(unchanged["status"], "accepted");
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
        let archived: i64 = Connection::open(&db).unwrap().query_row(
            "SELECT count(*) FROM vessel_pod_receipts WHERE project='alpha' AND work_id=?1",
            [&light_w], |row| row.get(0)).unwrap();
        assert_eq!(archived, 2);
        let second = guard(&current());
        assert_eq!(second["head_sha"], h2);
        assert_ne!(second["acceptance_sha256"], first["acceptance_sha256"]);
        let merged = pod.merge(&data,"alice","alpha",second.clone()).unwrap();
        assert_eq!(merged["merged_sha"], h2);
        assert_eq!(guard(&current()), second);
        assert!(matches!(pod.merge(&data,"alice","alpha",first), Err(super::super::pod::Error::Conflict)));

        // 同分支命名的讨论帮忙卡没有工程任务，单卡、看板、收件箱都须明确区分。
        let fake_work = "wk-20261204-0100-dead";
        let (status, help) = send(Method::POST, "/v1/projects/alpha/threads/1/help", alice_bm, Some(json!({
            "work_id":fake_work,"repo":"alpha","branch":format!("handback/bob/{fake_work}"),"goal":"看看日期",
            "prompt":"看看日期","criteria":["cargo","test","--locked"],"to_member":"bob"
        }))).await;
        assert_eq!(status, 201);
        assert_eq!(help["task"], false);
        for endpoint in ["cards","help"] {
            let (code, page) = send(Method::GET,&format!("/v1/projects/alpha/{endpoint}?offset=0"),alice_bvl,None).await;
            assert_eq!(code, 200);
            let rows = page["items"].as_array().unwrap();
            let task = |id: &str| rows.iter().find(|r| r["work_id"] == id).unwrap()["task"].clone();
            assert_eq!(task(fake_work), false);
            assert_eq!(task(&std_w), true);
        }

        // 三台机器同一接卡人。先试设备冒认、丢失回执、原机未停、并发预检与显式撤回。
        let (code, handoff) = send(Method::POST, "/v1/projects/alpha/cards", alice_bm, Some(json!({"goal":"换机测试"}))).await;
        assert_eq!(code, 201, "{handoff}");
        let work = handoff["work_id"].as_str().unwrap();
        let grant = format!("/v1/projects/alpha/help/{work}/launch");
        let run = format!("/v1/projects/alpha/help/{work}/execution");
        let notes = format!("/v1/projects/alpha/cards/{work}/notes");
        let back = format!("/v1/projects/alpha/help/{work}/return");
        let old_key = "a".repeat(32);
        let key = "b".repeat(32);
        let initial = json!({"launch_key":old_key});
        let change = |token: &str, input: Value| send(Method::POST, &run, token, Some(input));
        let get = |token: &str| send(Method::GET, &run, token, None);
        assert_eq!(get(alice_bvl).await.0, 404);
        for _ in 0..2 {
            let (code, response) = send(Method::POST, &grant, alice_bvl, Some(initial.clone())).await;
            assert_eq!(code, 200, "{response}");
        }
        assert_eq!(send(Method::POST, &grant, other, Some(initial.clone())).await.0, 403);
        assert_eq!(get(alice_bm).await.0, 403);
        assert_eq!(get(rev1_bvl).await.0, 403);
        let (code, state) = get(other).await;
        assert_eq!(code, 200, "{state}");
        assert_eq!(state["owner_device"], "dev-a");
        assert_eq!(state["device"], "dev-b");
        assert_eq!(state["can_write"], false);
        assert_eq!(state["round"], 1);
        assert_eq!(state["head_sha"], h2);
        let prepare = |head: &str| json!({"action":"prepare","round":1,"head_sha":head,"launch_key":key});
        let release = |head: &str, id: &str| json!({"action":"release","round":1,"head_sha":head,
            "target_device":"dev-b","clean":true,"stopped":true,"transfer_id":id});
        let claim = |head: &str, id: &str| json!({"action":"claim","round":1,"head_sha":head,"launch_key":key,"transfer_id":id});
        let cancel = |head: &str, target: &str, id: &str| json!({"action":"cancel","round":1,"head_sha":head,
            "target_device":target,"transfer_id":id});
        let mut spoof = prepare(&h2);
        spoof["device"] = json!("dev-b");
        assert_eq!(change(alice_bvl, spoof).await.0, 400);
        assert_eq!(change(alice_bvl, prepare(&h2)).await.0, 409);
        assert_eq!(change(other, prepare(&h1)).await.0, 409);
        assert_eq!(change(other, claim(&h2,"stale")).await.0, 409);
        let (b, c) = tokio::join!(change(other, prepare(&h2)), change(third, prepare(&h2)));
        assert!(matches!((b.0,c.0),(200,409)|(409,200)), "{b:?} {c:?}");
        let owner = get(alice_bvl).await.1;
        assert_eq!(owner["phase"], "prepared");
        assert_eq!(owner["can_write"], true);
        let target = owner["target_device"].as_str().unwrap();
        let previous = owner["transfer_id"].as_str().unwrap();
        assert_eq!(change(alice_bvl, cancel(&h2,target,previous)).await.0, 200);
        let first = change(other, prepare(&h2)).await.1;
        let first_id = first["transfer_id"].as_str().unwrap();
        assert_ne!(first_id, previous);
        assert_eq!(change(other, prepare(&h2)).await.1, first);
        assert_eq!(change(alice_bvl, cancel(&h2,"dev-b",first_id)).await.0, 200);
        // 完全相同的预检在撤回后迟到，原机必须重新确认。
        let retried = change(other, prepare(&h2)).await.1;
        let id = retried["transfer_id"].as_str().unwrap();
        assert_eq!(id.len(),32);
        assert_ne!(id,first_id);
        assert_eq!(change(alice_bvl, release(&h2,first_id)).await.0, 409);
        assert_eq!(change(alice_bvl, cancel(&h2,"dev-b",first_id)).await.0, 409);
        for dirty in ["clean", "stopped"] {
            let mut denied = release(&h2,id);
            denied[dirty] = json!(false);
            assert_eq!(change(alice_bvl, denied).await.0, 409);
        }
        assert_eq!(change(other, release(&h2,id)).await.0, 409);
        assert_eq!(change(other, claim(&h2,id)).await.0, 409);
        let frozen = change(alice_bvl, release(&h2,id)).await.1;
        assert_eq!(change(other, claim(&h2,first_id)).await.0, 409);
        assert_eq!(frozen["phase"], "released");
        assert_eq!(frozen["can_write"], false);
        assert_eq!(get(other).await.1["can_write"], false);
        assert!(matches!(pod.rebase(&data,"alice","alpha",work), Err(super::super::pod::Error::Conflict)));
        assert_eq!(send(Method::POST, &grant, alice_bvl, Some(initial.clone())).await.0, 409);
        assert_eq!(change(third, claim(&h2,id)).await.0, 409);
        let text = json!({"kind":"progress","text":"继续","request_id":"work-note-01"});
        assert_eq!(send(Method::POST, &notes, alice_bvl, Some(text.clone())).await.0, 409);

        // 门卫分支已经变化，旧预检无效。即使目标已失联，原机仍可明确撤回未领取的那一轮。
        let moved = git(&["commit-tree", &t_main, "-p", &h2, "-m", "handoff"], b"");
        git(&["update-ref", &format!("refs/heads/handback/alice/{work}"), &moved], b"");
        assert_eq!(change(other, claim(&h2,id)).await.0, 409);
        assert_eq!(change(other, claim(&moved,id)).await.0, 409);
        assert_eq!(change(other, cancel(&h2,"dev-b",id)).await.0, 409);
        let resumed = change(alice_bvl, cancel(&h2,"dev-b",id)).await.1;
        assert_eq!(resumed["can_write"], true);
        assert_eq!(resumed["head_sha"], moved);
        let fresh = change(other, prepare(&moved)).await.1;
        let id = fresh["transfer_id"].as_str().unwrap();
        assert_eq!(change(alice_bvl, release(&moved,id)).await.0, 200);
        let mut stale = claim(&moved,id);
        stale["launch_key"] = json!(old_key);
        assert_eq!(change(other, stale).await.0, 409);
        let (a,b) = tokio::join!(change(other, claim(&moved,id)),change(other, claim(&moved,id)));
        assert!(matches!((a.0,b.0),(200,409)|(409,200)), "{a:?} {b:?}");
        let adopted = get(other).await.1;
        assert_eq!(adopted["round"], 2);
        assert_eq!(adopted["owner_device"], "dev-b");
        assert_eq!(adopted["can_write"], true);
        assert_eq!(adopted["phase"], "active");
        assert!(!adopted.to_string().contains(&key));
        assert_eq!(get(alice_bvl).await.1["can_write"], false);
        assert_eq!(change(alice_bvl, cancel(&moved,"dev-b",id)).await.0, 409);
        // 旧会话、旧轮次和没有执行键的成员请求都不能写，原有的独立审核权限不受影响。
        assert_eq!(send(Method::POST, &grant, alice_bvl, Some(initial)).await.0, 409);
        let active = json!({"launch_key":key});
        assert_eq!(send(Method::POST, &grant, other, Some(active.clone())).await.0, 409);
        assert_eq!(send_at(Method::POST, &grant, other, Some(active), Some(2)).await.0, 200);
        for (device, round, code) in [(alice_bvl,Some(2),403),(other,None,409),(other,Some(1),409),(other,Some(2),201)] {
            let (response, body) = send_at(Method::POST, &notes, device, Some(text.clone()), round).await;
            assert_eq!(response, code, "{body}");
        }
        let request = format!("{notes}?request_id=work-note-01");
        let (code, found) = send(Method::GET,&request,other,None).await;
        assert_eq!(code,200,"{found}");
        assert_eq!(found["work_id"],work);
        assert_eq!(found["round"],2);
        assert_eq!(found["text_sha256"],vessel_intel::digest("继续"));
        assert_eq!(send(Method::GET,&request,alice_bm,None).await.1,found);
        assert_eq!(send(Method::GET,&request,bob_link,None).await.0,404);
        let submission = json!({"type":"handback","head_sha":moved});
        assert!(matches!(pod.evidence(&data,"alice","alpha",work,submission.clone()), Err(super::super::pod::Error::Conflict)));
        let mut headers = HeaderMap::new();
        headers.insert("x-bridge-execution-round", "2".parse().unwrap());
        headers.insert("x-bridge-launch-key", old_key.parse().unwrap());
        assert!(matches!(pod.rebase_from(&data,"alice","alpha",work,&headers), Err(super::super::pod::Error::Denied)));
        headers.insert("x-bridge-launch-key", key.parse().unwrap());
        assert_eq!(pod.rebase_from(&data,"alice","alpha",work,&headers).unwrap()["changed"], false);
        pod.evidence_from(&data,"alice","alpha",work,submission,&headers).unwrap();
        pod.evidence_from(&data,"alice","alpha",work,json!({"type":"test","head_sha":moved,"command_sha256":cmd_sha,
            "exit_code":0,"output_sha256":"e".repeat(64)}),&headers).unwrap();
        let proof = json!({"base_sha":h2,"head_sha":moved,"test_exit_code":0,
            "diff_stat":[{"path":"Cargo.toml","insertions":0,"deletions":1}],"review":"pass","summary":"新端验证完成"});
        for (device, round, code) in [(alice_bvl,Some(2),403),(other,None,409),(other,Some(2),200),(alice_bvl,Some(2),403)] {
            let (response, body) = send_at(Method::POST, &back, device, Some(proof.clone()), round).await;
            assert_eq!(response, code, "{body}");
        }
        assert_eq!(get(other).await.1["can_write"], false);

        // 升级前已被使用的键没有设备身份，原卡可读、同键也不能冒领。
        let (_, legacy) = send(Method::POST, "/v1/projects/alpha/cards", alice_bm, Some(json!({"goal":"验证老卡"}))).await;
        let old = legacy["work_id"].as_str().unwrap();
        super::super::db::open(&db).unwrap().execute(
            "INSERT INTO help_launches(project_id,work_id,launch_key) VALUES('alpha',?1,?2)",params![old,old_key],
        ).unwrap();
        let old_launch = format!("/v1/projects/alpha/help/{old}/launch");
        let old_state = format!("/v1/projects/alpha/help/{old}/execution");
        assert_eq!(send(Method::GET, &old_state, alice_bvl, None).await.0, 409);
        assert_eq!(send(Method::POST, &old_launch, alice_bvl, Some(json!({"launch_key":old_key}))).await.0, 409);
        assert_eq!(send(Method::POST, &old_state, other, Some(prepare(&h2))).await.0, 409);
        assert_eq!(send(Method::GET, &format!("/v1/projects/alpha/cards/{old}"),alice_bvl,None).await.0,200);

        let updated = git(&["hash-object","-w","--stdin"],b"readme\nsecond\n");
        let tree = git(&["mktree"],format!("100644 blob {b_h1}\tCargo.toml\n100644 blob {updated}\tREADME.md\n").as_bytes());
        let readme = git(&["commit-tree",&tree,"-p",&h2,"-m","second work"],b"");
        child_cards(&send_at,&git,&pod,&data,[alice_bvl,other,bob_link,alice_bm],[&h2,&moved,&readme]).await;
        server.abort();
    }

    #[cfg(unix)]
    async fn child_cards<F>(
        send: &impl Fn(Method, &str, &str, Option<Value>, Option<i64>) -> F,
        git: &impl Fn(&[&str], &[u8]) -> String,
        pod: &crate::vessel::pod::Pod<'_>, data: &Value, actors: [&str; 4], commits: [&str; 3],
    ) where F: std::future::Future<Output=(u16,Value)> {
        use crate::vessel::pod::Error as PodError;
        let [owner, other, worker, member] = actors;
        let [base, cargo, readme] = commits;
        let cards = "/v1/projects/alpha/cards";
        let make = |token: &str, body| send(Method::POST,cards,token,Some(body),None);
        let get = |token: &str, work: &str| send(Method::GET,&format!("{cards}/{work}"),token,None,None);
        let post = |token: &str, work: &str, action: &str, body, round| {
            send(Method::POST,&format!("/v1/projects/alpha/help/{work}/{action}"),token,Some(body),round)
        };
        let launch = |token: &str, work: &str, key: &str| post(token,work,"launch",json!({"agent":"codex","launch_key":key}),None);
        let (code,root) = make(owner,json!({"goal":"汇总本轮修改"})).await;
        assert_eq!(code,201,"{root}");
        let root = root["work_id"].as_str().unwrap();
        let draft = |name: &str, path: &str| json!({
            "goal":format!("核对文件 {name}"),"request_id":format!("subtask-{name}"),
            "parent":{"work_id":root,"round":1,"head_sha":base,"paths":[path],"depends_on":[],"required":true,"agent":"codex"}
        });
        let first = draft("first","Cargo.toml");
        assert_eq!(make(owner,first.clone()).await.0,409);
        assert_eq!(post(owner,root,"launch",json!({"launch_key":"primary"}),None).await.0,200);
        assert_eq!(make(member,first.clone()).await.0,403);
        assert_eq!(make(other,first.clone()).await.0,403);
        assert_eq!(make(worker,first.clone()).await.0,403);
        let mut missing = first.clone();
        missing["request_id"] = Value::Null;
        assert_eq!(make(owner,missing).await.0,400);
        for (field,value,expected) in [
            ("round",json!(2),409),("head_sha",json!(cargo),409),("agent",json!("other"),400),
            ("paths",json!(["../src"]),400),("paths",json!(["auth.json"]),403),
            ("depends_on",json!([root]),409),
        ] {
            let mut changed = first.clone();
            changed["parent"][field] = value;
            let (code,body) = make(owner,changed).await;
            assert_eq!(code,expected,"{field} {body}");
        }

        // 临时仓库中，主线先行，父卡还在原基线。不能派出永远交不回的子卡。
        git(&["update-ref","refs/heads/main",readme,base], b"");
        let moved_base = make(owner,draft("moved-base","README.md")).await.0;
        git(&["update-ref","refs/heads/main",base,readme], b"");
        assert_eq!(moved_base,409);
        let (a1,a2) = tokio::join!(make(owner,first.clone()),make(owner,first.clone()));
        assert!(matches!((a1.0,a2.0),(201,200|409)|(200|409,201)),"{a1:?} {a2:?}");
        let (code,replay) = make(owner,first.clone()).await;
        assert_eq!(code,200);
        let a = replay["work_id"].as_str().unwrap();
        assert_eq!(send(Method::GET,"/v1/projects/alpha/card-requests/subtask-first",owner,None,None).await.1,replay);
        let mut different = first.clone();
        different["parent"]["paths"] = json!(["README.md"]);
        assert_eq!(make(owner,different).await.0,409);
        let mut second = draft("second","README.md");
        second["to_member"] = json!("bob");
        let (code,b) = make(owner,second).await;
        assert_eq!(code,201,"{b}");
        let b = b["work_id"].as_str().unwrap();
        let mut dependent = draft("dependent","Cargo.toml");
        dependent["parent"]["depends_on"] = json!([a]);
        let (_,c) = make(owner,dependent).await;
        let c = c["work_id"].as_str().unwrap();
        let mut overlapping = draft("overlap","CARGO.TOML");
        overlapping["parent"]["required"] = json!(false);
        let (_,d) = make(owner,overlapping).await;
        let d = d["work_id"].as_str().unwrap();
        let mut optional = draft("optional","docs");
        optional["parent"]["required"] = json!(false);
        let (_,e) = make(owner,optional).await;
        let e = e["work_id"].as_str().unwrap();
        let (code,single) = get(worker,b).await;
        assert_eq!(code,200,"{single}");
        assert_eq!(single["parent"]["work_id"],root);
        assert_eq!(single["parent"]["paths"],json!(["README.md"]));
        assert_eq!(single["phase"],"queued");
        assert_eq!(get(worker,root).await.1["children"].as_array().unwrap().len(),5);
        assert_eq!(get(owner,a).await.1["parent"],first["parent"]);
        assert_eq!(post(worker,b,"accept",json!({}),None).await.0,200);
        assert_eq!(post(owner,a,"launch",json!({"launch_key":"solo"}),None).await.0,403);
        assert_eq!(post(owner,a,"launch",json!({"launch_key":"solo","agent":"other"}),None).await.0,403);
        assert_eq!(launch(owner,c,"child-c").await.0,409);
        assert!(matches!(pod.rebase(data,"alice","alpha",a),Err(PodError::Conflict)));
        assert_eq!(launch(owner,a,"child-a").await.0,200);
        let mut nested = draft("nested","src");
        nested["parent"]["work_id"] = json!(a);
        assert_eq!(make(owner,nested.clone()).await.0,403); // 超越父卡的授权文件范围。
        nested["parent"]["paths"] = json!(["Cargo.toml"]);
        assert_eq!(make(owner,nested).await.0,409); // 同一范围也不能从子卡继续派孙卡。
        assert_eq!(launch(owner,d,"child-d").await.0,409);
        assert_eq!(launch(worker,b,"child-b").await.0,200);
        assert_eq!(launch(owner,e,"child-e").await.0,409);
        let root_view = get(owner,root).await.1;
        let children = root_view["children"].as_array().unwrap();
        assert_eq!(children.iter().filter(|row|row["phase"]=="running").count(),2);

        let empty = HeaderMap::new();
        let command = pow::command_digest(&["cargo".into(),"test".into(),"--locked".into()]);
        let publish = |id: &str, work: &str, head: &str, headers: &HeaderMap| {
            git(&["update-ref",&format!("refs/heads/handback/{id}/{work}"),head],b"");
            pod.evidence_from(data,id,"alpha",work,json!({"type":"handback","head_sha":head}),headers).unwrap();
            pod.evidence_from(data,id,"alpha",work,json!({"type":"test","head_sha":head,
                "command_sha256":command,"exit_code":0,"output_sha256":"d".repeat(64)}),headers).unwrap();
        };
        let proof = |head: &str| {
            let file = if head == cargo { "Cargo.toml" } else { "README.md" };
            json!({"base_sha":base,"head_sha":head,"test_exit_code":0,"review":"pass","summary":"改动已核验",
                "diff_stat":[{"path":file,"insertions":i32::from(head!=cargo),"deletions":i32::from(head==cargo)}]})
        };
        let fail = |head: &str| json!({"action":"fail","round":1,"head_sha":head,"stopped":true});
        let fresh = "f".repeat(32);
        let retry = json!({"action":"retry","round":1,"head_sha":readme,"launch_key":fresh});
        // 与主卡本身的证据是否齐全无关。子项未过也不能汇总，直接调用合并同样会被拒绝。
        publish("alice",root,cargo,&empty);
        let mut moved_head = draft("moved-head","README.md");
        moved_head["parent"]["head_sha"] = json!(cargo);
        moved_head["parent"]["required"] = json!(false);
        let (status, extra) = make(owner,moved_head).await;
        assert_eq!(status,201,"{extra}");
        let extra = extra["work_id"].as_str().unwrap();
        let row = pod.view(data,"alice","alpha",Some(extra),0).unwrap();
        assert_eq!(row["tasks"][0]["base_sha"],base);
        assert_eq!(get(owner,extra).await.1["parent"]["head_sha"],cargo);
        let merge = || pod.merge(data,"alice","alpha",json!({"work_id":root,"head_sha":cargo}));
        assert!(matches!(merge(),Err(PodError::Conflict)));
        assert_eq!(post(owner,root,"return",proof(cargo),None).await.0,409);
        assert_eq!(post(owner,root,"execution",fail(cargo),None).await.0,409);

        // 只准改 Cargo.toml，实际提交改了 README。即使测试通过也不能交回。
        publish("alice",a,readme,&empty);
        assert_eq!(post(owner,a,"return",proof(readme),None).await.0,403);
        let mut still_running = fail(readme);
        still_running["stopped"] = json!(false);
        assert_eq!(post(owner,a,"execution",still_running,None).await.0,409);
        let failed = post(owner,a,"execution",fail(readme),None).await.1;
        assert_eq!(failed["phase"],"failed");
        assert_eq!(failed["can_write"],false);
        assert_eq!(get(worker,a).await.1["phase"],"failed");
        assert_eq!(make(owner,first.clone()).await.1["work_id"],a);
        assert_eq!(launch(owner,a,"child-a").await.0,409);
        assert!(matches!(pod.rebase(data,"alice","alpha",a),Err(PodError::Conflict)));
        assert_eq!(launch(owner,c,"child-c").await.0,409);
        assert_eq!(launch(owner,e,"child-e").await.0,200);
        assert_eq!(post(owner,a,"execution",retry.clone(),None).await.0,409);
        assert_eq!(post(owner,e,"execution",fail(base),None).await.0,200);
        assert_eq!(post(other,a,"execution",retry.clone(),None).await.0,409);
        let resumed = post(owner,a,"execution",retry.clone(),None).await.1;
        assert_eq!(resumed["round"],2);
        assert_eq!(resumed["can_write"],true);
        assert_eq!(post(owner,a,"execution",retry,None).await.0,409);
        assert_eq!(launch(owner,a,"child-a").await.0,409);
        assert_eq!(post(owner,a,"execution",fail(readme),None).await.0,409);
        let mut headers = HeaderMap::new();
        headers.insert("x-bridge-execution-round","2".parse().unwrap());
        headers.insert("x-bridge-launch-key",fresh.parse().unwrap());
        publish("alice",a,cargo,&headers);
        let (code,receipt) = post(owner,a,"return",proof(cargo),Some(2)).await;
        assert_eq!(code,200,"{receipt}");
        // 子项只交回给父卡，即使已收回执也不能代替父卡直接合入主线。
        assert!(matches!(pod.merge(data,"alice","alpha",json!({"work_id":a,"head_sha":cargo})),Err(PodError::Conflict)));
        assert_eq!(git(&["rev-parse","refs/heads/main"],b""),base);
        assert_eq!(pod.view(data,"alice","alpha",Some(a),0).unwrap()["tasks"][0]["merge_blocked"],true);
        assert_eq!(launch(owner,c,"child-c").await.0,200);
        publish("alice",c,cargo,&empty);
        assert_eq!(post(owner,c,"return",proof(cargo),None).await.0,200);
        // 已被依赖项使用的回执不允许被新的证据悄悄替换。
        assert!(matches!(pod.evidence_from(data,"alice","alpha",a,json!({"type":"test","head_sha":cargo,
            "command_sha256":command,"exit_code":0,"output_sha256":"e".repeat(64)}),&headers),Err(PodError::Conflict)));
        assert_eq!(post(owner,root,"return",proof(cargo),None).await.0,409);
        publish("bob",b,readme,&empty);
        let review = json!({"head_sha":readme,"verdict":"pass","report":"范围与结果均已核实"});
        assert_eq!(send(Method::POST,&format!("{cards}/{b}/review"),owner,Some(review),None).await.0,200);
        assert_eq!(post(worker,b,"return",proof(readme),None).await.0,200);
        // 父卡已改 Cargo.toml，子卡从自己锁定的基线只改 README.md，仍能按范围交回。
        assert_eq!(launch(owner,extra,"child-extra").await.0,200);
        publish("alice",extra,readme,&empty);
        assert_eq!(post(owner,extra,"return",proof(readme),None).await.0,200);
        let board = get(worker,root).await.1;
        let rows = board["children"].as_array().unwrap();
        assert_eq!(rows.iter().filter(|r|r["required"]==true && r["phase"]=="returned").count(),3);
        assert!(rows.iter().any(|r|r["work_id"]==e && r["phase"]=="failed" && r["required"]==false));
        assert_eq!(post(owner,root,"return",proof(cargo),None).await.0,200);
        let mut late = draft("late","docs");
        late["parent"]["head_sha"] = json!(cargo);
        assert_eq!(make(owner,late).await.0,409);
        assert_eq!(make(owner,first).await.1["work_id"],a);
        assert_eq!(launch(owner,d,"child-d").await.0,409);
        assert_eq!(merge().unwrap()["merged_sha"],cargo);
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

    #[test]
    fn embedded_outbound_defaults_to_zero_and_rejects_untrusted_endpoints() {
        let empty = embedded_outbound_with(|_| None).unwrap();
        assert!(empty.is_empty());

        // Partial Karpo config rejected
        assert_eq!(
            embedded_outbound_with(|k| (k == "VESSEL_LOCAL_LLM_URL").then(|| "http://127.0.0.1:18795/karpo/v1/systemone".into())).err(),
            Some(Error::Invalid)
        );
        // Invalid Karpo endpoints rejected (including loopback HTTP proxy path /karpo/v1/systemone)
        let lan = IpAddr::from([172, 19, 42, 5]);
        let link_local = IpAddr::from([169, 254, 42, 6]);
        for bad_karpo in [
            "https://evil.example/v1/systemone",
            "http://evil.example/v1/systemone",
            &format!("http://{link_local}/v1/systemone"),
            "http://127.0.0.1/v1/systemone",
            "http://127.0.0.1:8790/v1/systemone",
            &format!("http://{lan}:8790/v1/systemone"),
            "http://127.0.0.1:18795/karpo/v1/systemone",
            &format!("http://{lan}:18795/karpo/v1/systemone"),
            "http://127.0.0.1:8791/v1/systemone",
            "http://127.0.0.1:8091/v1/systemone",
            "http://127.0.0.1:18795/admin",
            "http://127.0.0.1:18795/v1/systemone?x=1",
        ] {
            let res = embedded_outbound_with(|k| match k {
                "VESSEL_LOCAL_LLM_URL" => Some(bad_karpo.into()),
                "VESSEL_LOCAL_LLM_MODEL" => Some("local-model".into()),
                _ => None,
            });
            assert_eq!(res.err(), Some(Error::Invalid), "karpo={bad_karpo}");
        }

        // Legacy VESSEL_DEEPSEEK_PROXY_URL and non-official DeepSeek endpoints are rejected
        let fixture_ds = ["fixture", "ds", "val", "12345"].join("-");
        assert_eq!(
            embedded_outbound_with(|k| match k {
                "VESSEL_DEEPSEEK_MODEL" => Some("deepseek-chat".into()),
                "VESSEL_DEEPSEEK_PROXY_URL" => Some("http://127.0.0.1:18795/deepseek/chat/completions".into()),
                "DEEPSEEK_API_KEY" => Some(fixture_ds.clone()),
                _ => None,
            }).err(),
            Some(Error::Invalid)
        );
        for bad_ds in [
            "https://evil.example/chat/completions",
            &official_deepseek_endpoint().replacen("https:", "http:", 1),
            "http://127.0.0.1:18795/deepseek/chat/completions",
            &format!("http://{lan}:18795/deepseek/chat/completions"),
            "http://127.0.0.1:8790/deepseek/chat/completions",
            "http://127.0.0.1:18795/other",
        ] {
            let res = embedded_outbound_with(|k| match k {
                "VESSEL_DEEPSEEK_MODEL" => Some("deepseek-chat".into()),
                "DEEPSEEK_BASE_URL" => Some(bad_ds.into()),
                "DEEPSEEK_API_KEY" => Some(fixture_ds.clone()),
                _ => None,
            });
            assert_eq!(res.err(), Some(Error::Invalid), "deepseek={bad_ds}");
        }

        // Dangling VESSEL_EGRESS_TOKEN_FILE without VESSEL_EGRESS_SOCKET rejected
        assert_eq!(
            embedded_outbound_with(|k| match k {
                "VESSEL_EGRESS_TOKEN_FILE" => Some("/tmp/egress.token".into()),
                _ => None,
            }).err(),
            Some(Error::Invalid)
        );

        // Direct local Karpo (/v1/systemone, no bearer) + official TLS DeepSeek accepted
        let ok = embedded_outbound_with(|k| match k {
            "VESSEL_LOCAL_LLM_URL" => Some(format!("http://{lan}:8009/v1/systemone")),
            "VESSEL_LOCAL_LLM_MODEL" => Some("local-model".into()),
            "VESSEL_DEEPSEEK_MODEL" => Some("deepseek-chat".into()),
            "DEEPSEEK_BASE_URL" => Some(official_deepseek_endpoint()),
            "DEEPSEEK_API_KEY" => Some(fixture_ds.clone()),
            _ => None,
        }).unwrap();
        assert!(ok.has_local_llm() && ok.has_deepseek());

        // Unix socket egress validation (fail closed on missing peer identity, unknown user, mixed URLs, or dangling peer vars)
        #[cfg(unix)]
        {
            assert_eq!(
                embedded_outbound_with(|k| match k {
                    "VESSEL_EGRESS_PEER_USER" => Some("root".into()),
                    _ => None,
                }).err(),
                Some(Error::Invalid)
            );
            assert_eq!(
                embedded_outbound_with(|k| match k {
                    "VESSEL_EGRESS_SOCKET" => Some("/run/bridge-co-egress/egress.sock".into()),
                    "VESSEL_LOCAL_LLM_MODEL" => Some("local-model".into()),
                    _ => None,
                }).err(),
                Some(Error::Invalid)
            );
            assert_eq!(
                embedded_outbound_with(|k| match k {
                    "VESSEL_EGRESS_SOCKET" => Some("/run/bridge-co-egress/egress.sock".into()),
                    "VESSEL_EGRESS_PEER_USER" => Some("nonexistent-egress-user-xyz".into()),
                    "VESSEL_LOCAL_LLM_MODEL" => Some("local-model".into()),
                    _ => None,
                }).err(),
                Some(Error::Invalid)
            );
            assert_eq!(
                embedded_outbound_with(|k| match k {
                    "VESSEL_EGRESS_SOCKET" => Some("/run/bridge-co-egress/egress.sock".into()),
                    "VESSEL_EGRESS_PEER_UID" => Some("0".into()),
                    "VESSEL_LOCAL_LLM_URL" => Some("http://127.0.0.1:18795/karpo/v1/systemone".into()),
                    "VESSEL_LOCAL_LLM_MODEL" => Some("local-model".into()),
                    _ => None,
                }).err(),
                Some(Error::Invalid)
            );
            assert_eq!(
                embedded_outbound_with(|k| match k {
                    "VESSEL_EGRESS_SOCKET" => Some("/run/bridge-co-egress/egress.sock".into()),
                    "VESSEL_EGRESS_PEER_UID" => Some("0".into()),
                    "VESSEL_LOCAL_LLM_MODEL" => Some("local-model".into()),
                    _ => None,
                }).err(),
                Some(Error::Forbidden)
            );
        }
    }

    #[tokio::test]
    async fn embedded_bot_routes_via_controlled_proxy_and_stays_closed_when_unconfigured() {
        use axum::body::Body;
        use http_body_util::BodyExt;
        use hyper_util::{client::legacy::Client, rt::TokioExecutor};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let root = crate::platform::preferred_tmp_dir().join(format!("intel-bot-{}", sign::hex(&sign::random(6))));
        let git_root = root.join("git");
        std::fs::create_dir_all(root.join("members")).unwrap();
        std::fs::create_dir_all(&git_root).unwrap();
        std::fs::create_dir_all(root.join("shared")).unwrap();
        struct Temp(PathBuf);
        impl Drop for Temp { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
        let _tmp = Temp(root.clone());

        let alice_bm = concat!("bm_", "bot_e2e_alice_token_0123456789abcdef0123");
        let exp = sign::now() as f64 + 3600.0;
        #[cfg(unix)]
        let write_private = |path: &Path, body: &str| {
            crate::platform::publish_private(path, body.as_bytes(), true)
        };
        #[cfg(windows)]
        use crate::members::store::write_private;
        let members_json = json!({
            "version": 1,
            "members": { "alice": {"name": "Alice", "role": "owner", "status": "active"} },
            "projects": {
                "alpha": {"repo": "alpha", "allow_deepseek": true},
                "nods": {"repo": "nods", "allow_deepseek": false},
                "missingds": {"repo": "missingds"},
                "strds": {"repo": "strds", "allow_deepseek": "true"},
                "numds": {"repo": "numds", "allow_deepseek": 1}
            },
            "grants": {
                "alice": {
                    "alpha": "merge",
                    "nods": "merge",
                    "missingds": "merge",
                    "strds": "merge",
                    "numds": "merge"
                }
            }
        });
        let sessions_json = json!({
            "version": 1,
            "sessions": {},
            "tokens": {
                vessel_intel::digest(alice_bm): {"id": "t1", "member": "alice", "label": "bm", "created": 1.0, "exp": exp}
            }
        });
        write_private(&root.join("members/members.json"), &members_json.to_string()).unwrap();
        write_private(&root.join("members/sessions.json"), &sessions_json.to_string()).unwrap();

        let db_unconf = root.join("unconf.db");
        crate::vessel::decisions::initialize(&db_unconf).unwrap();
        crate::vessel::pod::initialize(&db_unconf).unwrap();
        vessel_intel::guard::initialize(&db_unconf).unwrap();
        let mut raw = serde_json::Map::new();
        raw.insert("members_git_root".into(), json!(git_root.to_str().unwrap()));
        raw.insert("vessel_shared_root".into(), json!(root.join("shared").to_str().unwrap()));
        let cfg = Config { raw, app: root.clone() };
        let members = Arc::new(Members::new(&cfg, &root, db_unconf.clone(), None));
        let client = Client::builder(TokioExecutor::new()).build_http::<Body>();

        let post_json = |addr: SocketAddr, path: &str, payload: Value| {
            let client = client.clone();
            let uri = format!("http://{addr}{path}");
            async move {
                let req = Request::builder()
                    .method(Method::POST)
                    .uri(&uri)
                    .header("authorization", format!("Bearer {alice_bm}"))
                    .header("x-bridge", "1")
                    .header("content-type", "application/json")
                    .body(Body::from(payload.to_string()))
                    .unwrap();
                let resp = client.request(req).await.unwrap();
                let code = resp.status().as_u16();
                let bytes = resp.into_body().collect().await.unwrap().to_bytes();
                (code, serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null))
            }
        };

        // 1. Default unconfigured embedded vessel: zero outbound (karpo -> 503, deepseek -> 403)
        let listener0 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr0 = listener0.local_addr().unwrap();
        let (app0, _) = router_with_outbound(&cfg, &db_unconf, &[addr0], None, members.clone(), None, Outbound::default()).unwrap();
        let srv0 = tokio::spawn(async move { let _ = axum::serve(listener0, app0).await; });
        assert_eq!(post_json(addr0, "/v1/projects/alpha/threads", json!({"title":"Zero","request_id":"z0"})).await.0, 201);
        let (_, msg0) = post_json(addr0, "/v1/projects/alpha/threads/1/messages", json!({"text":"@bot ping","request_id":"m0"})).await;
        assert_eq!(post_json(addr0, "/v1/projects/alpha/threads/1/bot", json!({"provider":"karpo","message_id":msg0["id"]})).await.0, 503);
        assert_eq!(post_json(addr0, "/v1/projects/alpha/threads/1/bot", json!({"provider":"deepseek","message_id":msg0["id"]})).await.0, 403);
        srv0.abort();

        // 2. Controlled Unix socket proxy with SO_PEERCRED + 0600 token file
        #[cfg(unix)]
        {
            let egress_auth = ["egress", "unix", "fixture", "012345"].join("-");
            let auth_expected = format!("authorization: Bearer {egress_auth}");
            let auth_file = root.join("egress.token");
            write_private(&auth_file, &format!("VESSEL_EGRESS_TOKEN={egress_auth}\n")).unwrap();

            let sock_path = root.join("egress.sock");
            let uds = tokio::net::UnixListener::bind(&sock_path).unwrap();
            let received_requests = Arc::new(AtomicUsize::new(0));
            let uds_srv = tokio::spawn({
                let received_requests = received_requests.clone();
                let auth_expected = auth_expected.to_ascii_lowercase();
                async move {
                    while let Ok((mut stream, _)) = uds.accept().await {
                        let received = received_requests.clone();
                        let auth_expected = auth_expected.clone();
                        tokio::spawn(async move {
                            let mut buf = vec![0u8; 65_536];
                            let n = stream.read(&mut buf).await.unwrap_or(0);
                            if n == 0 {
                                return;
                            }
                            received.fetch_add(1, Ordering::SeqCst);
                            let raw_req = String::from_utf8_lossy(&buf[..n]);
                            assert!(raw_req.to_ascii_lowercase().contains(&auth_expected), "missing bearer auth");
                            let resp_body = if raw_req.starts_with("POST /karpo/v1/systemone ") {
                                json!({"answers":{"recommendation":{"choice":"validation"}}}).to_string()
                            } else if raw_req.starts_with("POST /deepseek/chat/completions ") {
                                json!({"choices":[{"finish_reason":"stop","message":{"content":"Controlled unix proxy reply ok."}}]}).to_string()
                            } else {
                                json!({"error":"not_found"}).to_string()
                            };
                            let reply = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                resp_body.len(),
                                resp_body
                            );
                            let _ = stream.write_all(reply.as_bytes()).await;
                        });
                    }
                }
            });

            let my_uid = unsafe { libc::geteuid() };
            let outbound = embedded_outbound_with(|k| match k {
                "VESSEL_EGRESS_SOCKET" => Some(sock_path.to_string_lossy().into_owned()),
                "VESSEL_EGRESS_PEER_UID" => Some(my_uid.to_string()),
                "VESSEL_EGRESS_TOKEN_FILE" => Some(auth_file.to_string_lossy().into_owned()),
                "VESSEL_LOCAL_LLM_MODEL" => Some("local-model".into()),
                "VESSEL_DEEPSEEK_MODEL" => Some("deepseek-chat".into()),
                _ => None,
            }).unwrap();

            let db_conf = root.join("conf.db");
            crate::vessel::decisions::initialize(&db_conf).unwrap();
            crate::vessel::pod::initialize(&db_conf).unwrap();
            vessel_intel::guard::initialize(&db_conf).unwrap();
            let listener1 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr1 = listener1.local_addr().unwrap();
            let (app1, _) = router_with_outbound(&cfg, &db_conf, &[addr1], None, members.clone(), None, outbound).unwrap();
            let srv1 = tokio::spawn(async move { let _ = axum::serve(listener1, app1).await; });

            // Explicit allow_deepseek: true succeeds for both Karpo and DeepSeek
            assert_eq!(post_json(addr1, "/v1/projects/alpha/threads", json!({"title":"Bot","request_id":"t1"})).await.0, 201);
            let (_, m_karpo) = post_json(addr1, "/v1/projects/alpha/threads/1/messages", json!({"text":"@bot karpo check","request_id":"mk"})).await;
            let (code_k, body_k) = post_json(addr1, "/v1/projects/alpha/threads/1/bot", json!({"provider":"karpo","message_id":m_karpo["id"]})).await;
            assert_eq!(code_k, 200, "{body_k}");
            assert!(body_k["text"].as_str().unwrap_or("").contains("本地模型建议"));

            let (_, m_ds) = post_json(addr1, "/v1/projects/alpha/threads/1/messages", json!({"text":"@bot deepseek check","request_id":"md"})).await;
            let (code_d, body_d) = post_json(addr1, "/v1/projects/alpha/threads/1/bot", json!({"provider":"deepseek","message_id":m_ds["id"]})).await;
            assert_eq!(code_d, 200, "{body_d}");
            assert_eq!(body_d["text"], "Controlled unix proxy reply ok.");
            let calls_after_alpha = received_requests.load(Ordering::SeqCst);
            assert_eq!(calls_after_alpha, 2);

            // Per-project strict opt-in: missing, string "true", number 1, and explicit false are ALL rejected (403) without calling proxy
            for proj in ["missingds", "strds", "numds", "nods"] {
                let (ct, t_body) = post_json(addr1, &format!("/v1/projects/{proj}/threads"), json!({"title":proj,"request_id":format!("t-{proj}")})).await;
                assert_eq!(ct, 201, "create thread for {proj}");
                let tid = t_body["id"].as_i64().unwrap();
                let (cm, msg) = post_json(addr1, &format!("/v1/projects/{proj}/threads/{tid}/messages"), json!({"text":"@bot deny me","request_id":format!("m-{proj}")})).await;
                assert_eq!(cm, 201, "create message for {proj}");
                let (cd, _) = post_json(addr1, &format!("/v1/projects/{proj}/threads/{tid}/bot"), json!({"provider":"deepseek","message_id":msg["id"]})).await;
                assert_eq!(cd, 403, "project {proj} must not be approved for DeepSeek");
            }
            assert_eq!(received_requests.load(Ordering::SeqCst), calls_after_alpha, "denied projects must not contact proxy");
            srv1.abort();

            // 3. Peer UID mismatch closes model egress completely with 0 requests sent to rogue socket listener
            let bad_outbound = embedded_outbound_with(|k| match k {
                "VESSEL_EGRESS_SOCKET" => Some(sock_path.to_string_lossy().into_owned()),
                "VESSEL_EGRESS_PEER_UID" => Some(my_uid.wrapping_add(1).to_string()),
                "VESSEL_EGRESS_TOKEN_FILE" => Some(auth_file.to_string_lossy().into_owned()),
                "VESSEL_LOCAL_LLM_MODEL" => Some("local-model".into()),
                "VESSEL_DEEPSEEK_MODEL" => Some("deepseek-chat".into()),
                _ => None,
            }).unwrap();
            let db_bad = root.join("badpeer.db");
            crate::vessel::decisions::initialize(&db_bad).unwrap();
            crate::vessel::pod::initialize(&db_bad).unwrap();
            vessel_intel::guard::initialize(&db_bad).unwrap();
            let listener2 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr2 = listener2.local_addr().unwrap();
            let (app2, _) = router_with_outbound(&cfg, &db_bad, &[addr2], None, members.clone(), None, bad_outbound).unwrap();
            let srv2 = tokio::spawn(async move { let _ = axum::serve(listener2, app2).await; });
            assert_eq!(post_json(addr2, "/v1/projects/alpha/threads", json!({"title":"BadPeer","request_id":"bp1"})).await.0, 201);
            let (_, m_bp) = post_json(addr2, "/v1/projects/alpha/threads/1/messages", json!({"text":"@bot verify peer","request_id":"bp2"})).await;
            assert_eq!(post_json(addr2, "/v1/projects/alpha/threads/1/bot", json!({"provider":"karpo","message_id":m_bp["id"]})).await.0, 503);
            assert_eq!(post_json(addr2, "/v1/projects/alpha/threads/1/bot", json!({"provider":"deepseek","message_id":m_bp["id"]})).await.0, 503);
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
            assert_eq!(received_requests.load(Ordering::SeqCst), calls_after_alpha, "peer UID mismatch must send 0 bytes to socket");
            srv2.abort();
            uds_srv.abort();
        }
    }
}
