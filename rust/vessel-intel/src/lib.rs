mod acl;
mod bot;
mod cards;
mod chat;
mod discussion;
mod children;
pub mod components;
mod daily;
mod execution;
pub mod guard;
mod help;
mod kb;
mod link;
mod mcp;
mod models;
mod outbound;
mod radar;
pub mod recall;
pub mod review;
pub mod weekly;

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::{Arc, Mutex, MutexGuard, RwLock},
    time::Duration,
};

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use rusqlite::Connection;
use serde_json::json;
use tokio::sync::{Semaphore, watch};

pub use acl::{
    AccessConfig, AccessPolicy, Identity, Permission, Privacy, Project,
    contains_static_outbound_secret, digest, scan_outbound_views, scan_static_credential_at,
};
pub use bot::ProjectContext;
pub use cards::{NewTask, PendingPodTask, TaskFactory};
pub use children::{check_child_reopen, check_children_for_merge};
pub use components::{ComponentId, ComponentInfo, parse_component_id};
pub use execution::{ExecutionSource, check_pod_execution};
pub use guard::ApiError;
pub use help::{EvidenceDirectory, Proof, ProofDiff, ProofScope, ProofVerifier, ReceiptCheck};
pub use kb::KnowledgeSource;
pub use link::{LinkClient, LinkEvent, LinkKind, announce_task_change};
pub use models::{LocalLlm, official_deepseek_endpoint, validate_deepseek_endpoint};
#[cfg(unix)]
pub use outbound::lookup_uid;
pub use outbound::{Outbound, parse_http_url, read_secret_env_file};

pub type Result<T> = std::result::Result<T, Error>;

/// Opaque request/response-extension guard attached by the outer egress guard on known large
/// routes (or acquired post-validation/pre-commit by mutating handlers via `LargeResponseReserver`)
/// so downstream `spawn_blocking` handlers and the outbound body scanner share one concurrency
/// slot & peak memory budget without double acquisition or slow-client slot starvation.
#[derive(Clone)]
pub struct LargeResponseHold {
    pub guard: Arc<dyn std::any::Any + Send + Sync>,
    pub reserved_bytes: usize,
}

impl LargeResponseHold {
    pub fn new(guard: Arc<dyn std::any::Any + Send + Sync>, reserved_bytes: usize) -> Self {
        Self {
            guard,
            reserved_bytes,
        }
    }
}

/// Deferred large-scan quota reserver injected into mutating requests by the outer egress guard
/// middleware. Handlers invoke `reserve(min_required_bytes).await` ONLY AFTER reading and
/// validating the request body (including auth, schema, privacy, and guard checks) and BEFORE
/// committing disk/SQLite writes, then attach the returned `LargeResponseHold` onto the outgoing
/// `Response` extensions.
#[derive(Clone)]
pub struct LargeResponseReserver(
    pub Arc<
        dyn Fn(
                usize,
            ) -> std::pin::Pin<
                Box<
                    dyn std::future::Future<Output = std::result::Result<LargeResponseHold, Response>>
                        + Send,
                >,
            > + Send
            + Sync,
    >,
);

impl LargeResponseReserver {
    pub async fn reserve(
        &self,
        min_required_bytes: usize,
    ) -> std::result::Result<LargeResponseHold, Response> {
        (self.0)(min_required_bytes).await
    }
}

/// Pre-commit outbound safety checker injected into mutating requests by the outer egress guard
/// middleware. Reuses the exact same static + per-request dynamic credential rules (auth headers,
/// cookies, and active plugin runtime tokens, raw and `%XX`-decoded) over BOTH the planned
/// response headers and final response bytes so write handlers reject unsafe responses BEFORE
/// committing SQLite/disk writes instead of committing and tripping an outbound 503 circuit breaker.
#[derive(Clone)]
pub struct EgressSafetyChecker(pub Arc<dyn Fn(&HeaderMap, &[u8]) -> bool + Send + Sync>);

impl EgressSafetyChecker {
    pub fn is_safe(&self, headers: &HeaderMap, bytes: &[u8]) -> bool {
        (self.0)(headers, bytes)
    }
}

/// Canonical headers emitted for JSON write responses in `vessel-intel` (`review.rs` & `weekly.rs`),
/// matching `http_boundary` (`cache-control: no-store`, `x-content-type-options: nosniff`) plus
/// exact `content-type` and `content-length` so pre-commit egress checks inspect the identical
/// header set that reaches the outer egress guard middleware.
pub(crate) fn json_response_headers(body_len: usize) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("application/json"),
    );
    headers.insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    headers.insert(
        axum::http::header::X_CONTENT_TYPE_OPTIONS,
        axum::http::HeaderValue::from_static("nosniff"),
    );
    if let Ok(len_val) = axum::http::HeaderValue::from_str(&body_len.to_string()) {
        headers.insert(axum::http::header::CONTENT_LENGTH, len_val);
    }
    headers
}

pub(crate) fn json_bytes_response(
    status: StatusCode,
    bytes: Vec<u8>,
    hold: Option<LargeResponseHold>,
) -> Response {
    let headers = json_response_headers(bytes.len());
    let mut resp = (status, headers, bytes).into_response();
    if let Some(hold) = hold {
        resp.extensions_mut().insert(hold);
    }
    resp
}

pub(crate) fn egress_json_response_safe(
    checker: Option<&EgressSafetyChecker>,
    bytes: &[u8],
) -> Result<()> {
    let headers = json_response_headers(bytes.len());
    let safe = match checker {
        Some(c) => c.is_safe(&headers, bytes),
        None => {
            headers
                .values()
                .all(|v| !contains_static_outbound_secret(v.as_bytes()))
                && !contains_static_outbound_secret(bytes)
        }
    };
    if safe {
        Ok(())
    } else {
        Err(Error::Forbidden)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Auth,
    Forbidden,
    Invalid,
    NotFound,
    Conflict,
    Unavailable,
    Storage,
}

impl Error {
    pub(crate) fn status(self) -> StatusCode {
        match self {
            Self::Auth => StatusCode::UNAUTHORIZED,
            Self::Forbidden => StatusCode::FORBIDDEN,
            Self::Invalid => StatusCode::BAD_REQUEST,
            Self::NotFound => StatusCode::NOT_FOUND,
            Self::Conflict => StatusCode::CONFLICT,
            Self::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
            Self::Storage => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }
}

impl From<rusqlite::Error> for Error {
    fn from(_: rusqlite::Error) -> Self {
        Self::Storage
    }
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let status = self.status();
        let mut response =
            (status, Json(json!({"error": status.canonical_reason()}))).into_response();
        if self == Self::Auth {
            response
                .headers_mut()
                .insert("www-authenticate", "Bearer".parse().unwrap());
        }
        response
    }
}

pub struct Database(Mutex<Connection>);

#[cfg(test)]
#[path = "../tests/support/range_rng.rs"]
mod range_rng;

impl Database {
    pub fn open(path: &Path) -> Result<Self> {
        Self::init(guard::open_db(path, true)?)
    }

    pub fn memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Self> {
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.execute_batch("PRAGMA foreign_keys=ON;")?;
        guard::enable_wal(&conn)?;
        // Keep the WAL transition outside SQL transactions. The base tables, indexes and
        // audit schema are a single unit. Each following migration owns its transaction.
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute_batch(include_str!("schema.sql"))?;
        guard::ensure_schema(&tx)?;
        tx.commit()?;
        kb::migrate_page_index(&mut conn)?;
        recall::migrate(&mut conn)?;
        bot::migrate_delivery(&mut conn)?;
        help::migrate_launch_key(&mut conn)?;
        cards::migrate_card_requests(&mut conn)?;
        Ok(Self(Mutex::new(conn)))
    }

    pub(crate) fn lock(&self) -> Result<MutexGuard<'_, Connection>> {
        // 某个请求持锁时 panic 会让锁中毒：原来之后每个请求都回 Storage（500），直到重启。
        // rusqlite 的事务在 panic 展开时 Drop 即回滚，连接本身可以接着用，所以直接取回。
        Ok(self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
    }
}

#[derive(Clone)]
pub struct App(Arc<Core>);

/// Live host policy. Decisions are resolved again on long-poll wakeups and before writes.
pub trait EmbeddedAccess: Send + Sync {
    /// 仅宿主可把当前有效的设备令牌解析成成员名下的设备。独立服务不支持换机。
    fn link_device(&self, _headers: &HeaderMap, _member: &str) -> Result<String> { Err(Error::Forbidden) }
    fn authenticate(&self, headers: &HeaderMap) -> Result<Identity>;
    fn project(&self, project: &str) -> Option<Project>;
    fn permits(&self, member: &str, project: &str, permission: Permission) -> bool;
    fn projects(&self) -> Vec<String>;
    fn members(&self, project: &str) -> Vec<String>;
    fn other_project_labels(&self, project: Option<&str>) -> Result<Vec<String>>;
}

enum Policy {
    Standalone(Arc<dyn AccessPolicy>),
    Embedded(Arc<dyn EmbeddedAccess>),
}

impl Policy {
    fn project(&self, project: &str) -> Option<Cow<'_, Project>> {
        match self {
            Self::Standalone(p) => p.project(project).map(Cow::Borrowed),
            Self::Embedded(p) => p.project(project).map(Cow::Owned),
        }
    }

    fn permits(&self, member: &str, project: &str, permission: Permission) -> bool {
        match self {
            Self::Standalone(p) => p.permits(member, project, permission),
            Self::Embedded(p) => p.permits(member, project, permission),
        }
    }

    fn projects(&self) -> Vec<String> {
        match self {
            Self::Standalone(p) => p.projects(),
            Self::Embedded(p) => p.projects(),
        }
    }

    fn members(&self, project: &str) -> Vec<String> {
        match self {
            Self::Standalone(p) => p.members(project),
            Self::Embedded(p) => p.members(project),
        }
    }

    fn authorized(&self, who: &Identity, project: &str, permission: Permission) -> bool {
        match self {
            Self::Standalone(p) => p.authorized(who, project, permission),
            Self::Embedded(p) => acl::slug(project)
                && p.project(project).is_some_and(|info| info.public_engineering)
                && who.member().is_some_and(|member| p.permits(member, project, permission)),
        }
    }
}

enum Models {
    Standalone(Outbound),
    Embedded { deepseek_fixture: Option<String> },
}

impl Models {
    fn embedding_source(&self) -> Option<(&str, &str)> {
        match self {
            Self::Standalone(outbound) => outbound.embedding_source(),
            Self::Embedded { .. } => None,
        }
    }

    fn configured(&self, provider: models::Provider) -> bool {
        match self {
            Self::Standalone(outbound) => outbound.configured(provider),
            Self::Embedded { deepseek_fixture } => {
                provider == models::Provider::Deepseek && deepseek_fixture.is_some()
            }
        }
    }

    async fn answer(&self, provider: models::Provider, context: serde_json::Value) -> Result<String> {
        match self {
            Self::Standalone(outbound) => outbound.answer(provider, context).await,
            Self::Embedded { deepseek_fixture } => {
                deepseek_fixture.clone().filter(|_| self.configured(provider)).ok_or(Error::Unavailable)
            }
        }
    }

    async fn embed(&self, chunks: &[String]) -> Option<Vec<Vec<f32>>> {
        match self {
            Self::Standalone(outbound) => outbound.embed(chunks).await,
            Self::Embedded { .. } => None,
        }
    }
}

#[derive(Default)]
pub(crate) struct EmbedBackoff {
    consecutive_failures: u32,
    retry_after: Option<std::time::Instant>,
    /// Foreground query-only slow-path cooldown (set ONLY when the 500ms foreground query wait
    /// budget expires). Keeps repeated foreground queries snappy without stalling background
    /// backfill (which runs with the full 2s client timeout) on healthy-but-slower servers.
    fg_query_slow_until: Option<std::time::Instant>,
    #[cfg(test)]
    test_retry_override: Option<std::time::Duration>,
}

impl EmbedBackoff {
    pub(crate) fn is_cooling_down(&self) -> bool {
        self.cooldown_remaining().is_some()
    }

    pub(crate) fn is_fg_query_cooling_down(&self) -> bool {
        self.is_cooling_down()
            || self
                .fg_query_slow_until
                .is_some_and(|until| until > std::time::Instant::now())
    }

    pub(crate) fn cooldown_remaining(&self) -> Option<std::time::Duration> {
        self.retry_after
            .and_then(|until| until.checked_duration_since(std::time::Instant::now()))
            .filter(|d| !d.is_zero())
    }

    pub(crate) fn note_failure(&mut self) {
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        #[cfg(test)]
        if let Some(delay) = self.test_retry_override {
            self.retry_after = Some(std::time::Instant::now() + delay);
            return;
        }
        let secs = match self.consecutive_failures {
            1 => 5,
            2 => 15,
            3 => 30,
            _ => 60,
        };
        self.retry_after = Some(std::time::Instant::now() + std::time::Duration::from_secs(secs));
    }

    pub(crate) fn note_fg_query_timeout(&mut self) {
        self.fg_query_slow_until =
            Some(std::time::Instant::now() + std::time::Duration::from_secs(10));
    }

    pub(crate) fn note_fg_query_success(&mut self) {
        self.note_success();
        self.fg_query_slow_until = None;
    }

    pub(crate) fn note_success(&mut self) {
        self.consecutive_failures = 0;
        self.retry_after = None;
    }

    #[cfg(test)]
    pub(crate) fn set_test_retry_override(&mut self, delay: Option<std::time::Duration>) {
        self.test_retry_override = delay;
    }
}

struct Core {
    database: Database,
    access: Policy,
    privacy: Privacy,
    origins: Vec<String>,
    outbound: Models,
    link_changed: watch::Sender<()>,
    link_slots: Arc<Semaphore>,
    model_slots: Arc<Semaphore>,
    proof: Option<Arc<dyn ProofVerifier>>,
    tasks: Option<Arc<dyn TaskFactory>>,
    /// 项目仓库里的 docs/knowledge；接上了，知识库就跟着仓库的默认分支走。
    knowledge: Option<Arc<dyn KnowledgeSource>>,
    /// 按项目隔离的仓库同步锁：单项目慢同步或嵌入故障绝不阻塞其他项目查询。
    kb_follow_locks: std::sync::Mutex<BTreeMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// 按项目原子追踪后台补建在途状态与重跑请求（absent=空闲，`false`=在途，`true`=在途且收到新树续跑请求）。
    kb_backfill_state: std::sync::Mutex<BTreeMap<String, bool>>,
    /// 嵌入退避解除或新树续跑登记时用于及时唤醒冷却等待中的后台补建任务。
    kb_backfill_wake: Arc<tokio::sync::Notify>,
    #[cfg(test)]
    kb_backfill_after_retryable_fail: std::sync::Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    #[cfg(test)]
    blocking_rollup_entered: std::sync::Mutex<Option<Arc<tokio::sync::Notify>>>,
    #[cfg(test)]
    rollup_after_gather_hook: std::sync::Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    /// 嵌入服务退避状态：首次故障后按指数退避跳过阻塞重试。
    embed_backoff: std::sync::Mutex<EmbedBackoff>,
    /// 启动时硬关的内置组件集合（运行中不可重新开启）。
    disabled_components: BTreeSet<ComponentId>,
    /// 内置组件运行开关内存缓存（与 SQLite `vessel_components` 同步持久化，读路径零库锁）。
    component_states: RwLock<BTreeMap<ComponentId, bool>>,
}

impl App {
    pub fn new(database: Database, policy: AccessConfig, outbound: Outbound) -> Result<Self> {
        let (privacy, origins) = policy.settings()?;
        Self::with_policy(database, Arc::new(policy), privacy, origins, outbound)
    }

    pub fn with_policy(
        database: Database,
        access: Arc<dyn AccessPolicy>,
        privacy: Privacy,
        origins: Vec<String>,
        outbound: Outbound,
    ) -> Result<Self> {
        Self::with_runtime(database, Policy::Standalone(access), privacy, origins, Models::Standalone(outbound))
    }

    /// Embedded vessels never create outbound model or embedding connections.
    pub fn with_embedded_policy(
        database: Database,
        access: Arc<dyn EmbeddedAccess>,
        privacy: Privacy,
        origins: Vec<String>,
        deepseek_fixture: Option<String>,
    ) -> Result<Self> {
        Self::with_runtime(database, Policy::Embedded(access), privacy, origins, Models::Embedded { deepseek_fixture })
    }

    /// Embedded vessel with explicitly configured outbound model endpoints.
    /// Defaults to `Models::Embedded` (zero outbound) when `outbound` is empty or a test fixture is active.
    pub fn with_embedded_outbound(
        database: Database,
        access: Arc<dyn EmbeddedAccess>,
        privacy: Privacy,
        origins: Vec<String>,
        deepseek_fixture: Option<String>,
        outbound: Outbound,
    ) -> Result<Self> {
        let models = if deepseek_fixture.is_some() || outbound.is_empty() {
            Models::Embedded { deepseek_fixture }
        } else {
            Models::Standalone(outbound)
        };
        Self::with_runtime(database, Policy::Embedded(access), privacy, origins, models)
    }

    fn with_runtime(
        database: Database,
        access: Policy,
        privacy: Privacy,
        origins: Vec<String>,
        outbound: Models,
    ) -> Result<Self> {
        if origins.iter().any(|origin| !acl::valid_origin(origin)) {
            return Err(Error::Invalid);
        }
        let component_states = components::load_states(&database)?;
        Ok(Self(Arc::new(Core {
            database,
            access,
            privacy,
            origins,
            outbound,
            link_changed: watch::channel(()).0,
            link_slots: Arc::new(Semaphore::new(64)),
            model_slots: Arc::new(Semaphore::new(2)),
            proof: None,
            tasks: None,
            knowledge: None,
            kb_follow_locks: std::sync::Mutex::new(BTreeMap::new()),
            kb_backfill_state: std::sync::Mutex::new(BTreeMap::new()),
            kb_backfill_wake: Arc::new(tokio::sync::Notify::new()),
            #[cfg(test)]
            kb_backfill_after_retryable_fail: std::sync::Mutex::new(None),
            #[cfg(test)]
            blocking_rollup_entered: std::sync::Mutex::new(None),
            #[cfg(test)]
            rollup_after_gather_hook: std::sync::Mutex::new(None),
            embed_backoff: std::sync::Mutex::new(EmbedBackoff::default()),
            disabled_components: BTreeSet::new(),
            component_states: RwLock::new(component_states),
        })))
    }

    pub fn with_proof_verifier(mut self, verifier: Arc<dyn ProofVerifier>) -> Result<Self> {
        Arc::get_mut(&mut self.0).ok_or(Error::Invalid)?.proof = Some(verifier);
        Ok(self)
    }

    /// 知识库跟着项目仓库默认分支上的 docs/knowledge 走：查知识前发现换了内容就重建。
    pub fn with_knowledge_source(mut self, source: Arc<dyn KnowledgeSource>) -> Result<Self> {
        Arc::get_mut(&mut self.0).ok_or(Error::Invalid)?.knowledge = Some(source);
        Ok(self)
    }

    /// 出卡要宿主先在任务板上锁定任务；没有接上时出卡接口回 503。
    pub fn with_task_factory(mut self, tasks: Arc<dyn TaskFactory>) -> Result<Self> {
        Arc::get_mut(&mut self.0).ok_or(Error::Invalid)?.tasks = Some(tasks);
        Ok(self)
    }

    fn project(
        &self,
        headers: &HeaderMap,
        project: &str,
        permission: Permission,
    ) -> Result<Identity> {
        let caller = self.identity(headers)?;
        if !self.0.access.authorized(&caller, project, permission) {
            return Err(Error::Forbidden);
        }
        Ok(caller)
    }

    fn identity(&self, headers: &HeaderMap) -> Result<Identity> {
        let access = match &self.0.access {
            Policy::Standalone(access) => access,
            Policy::Embedded(access) => return access.authenticate(headers),
        };
        let token = headers
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
            .ok_or(Error::Auth)?;
        access.authenticate(token).ok_or(Error::Auth)
    }

    fn safe(&self, project: Option<&str>, text: &str) -> Result<()> {
        self.0.privacy.check(text, &self.other_project_labels(project)?)
    }

    fn other_project_labels(&self, project: Option<&str>) -> Result<Vec<String>> {
        Ok(match &self.0.access {
            Policy::Standalone(access) => access.other_project_labels(project),
            Policy::Embedded(access) => access.other_project_labels(project)?,
        })
    }
}

fn write_intent(headers: &HeaderMap) -> Result<()> {
    if headers.get("x-bridge").is_some_and(|value| value == "1") {
        Ok(())
    } else {
        Err(Error::Forbidden)
    }
}

async fn http_boundary(
    State(app): State<App>,
    request: axum::extract::Request,
    next: Next,
) -> Response {
    if request.headers().get_all("origin").iter().any(|origin| {
        !origin
            .to_str()
            .ok()
            .is_some_and(|origin| app.0.origins.iter().any(|allowed| allowed == origin))
    }) {
        return Error::Forbidden.into_response();
    }
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert("cache-control", "no-store".parse().unwrap());
    response
        .headers_mut()
        .insert("x-content-type-options", "nosniff".parse().unwrap());
    response
}

fn gated(app: &App, component: ComponentId, routes: Router<App>) -> Router<App> {
    routes.route_layer(middleware::from_fn_with_state(
        (app.clone(), component),
        components::gate,
    ))
}

pub fn router(app: App) -> Router {
    Router::new()
        .merge(gated(&app, ComponentId::Knowledge, recall::routes()))
        .merge(gated(&app, ComponentId::Weekly, weekly::routes()))
        .merge(gated(&app, ComponentId::Radar, radar::routes()))
        .merge(gated(&app, ComponentId::Chat, chat::routes().merge(bot::routes())))
        .merge(gated(
            &app,
            ComponentId::Cards,
            cards::routes().merge(help::routes()).merge(review::routes())
                .merge(gated(&app, ComponentId::Chat, discussion::routes())),
        ))
        // `/mcp` 在模块内部按资源与工具所属组件做细粒度门禁，关闭 Knowledge 不误伤 Cards/Chat。
        .merge(mcp::routes())
        .merge(link::routes())
        .merge(guard::routes())
        .layer(DefaultBodyLimit::max(128 * 1024))
        .layer(middleware::from_fn_with_state(app.clone(), http_boundary))
        .with_state(app)
}

fn decode<T: serde::de::DeserializeOwned>(value: serde_json::Value) -> Result<T> {
    serde_json::from_value(value).map_err(|_| Error::Invalid)
}

fn now_sql() -> i64 {
    acl::unix_time() as i64
}
