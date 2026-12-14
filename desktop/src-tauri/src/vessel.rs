mod card;
mod discussion;
mod launch;
mod projects;
mod template;
mod queue;
mod team;

pub use queue::TaskLookup;

pub use projects::{ProjectCheckout, ProjectEntry, Readiness};
pub use card::{Attention, CardBoard, CardView, HotHandover, ReturnPin, Tidied, TidyTarget, TidyView, ToolError, Verdict};
pub use team::{GivenCard, Team, TeamAsk};

#[cfg(test)]
mod join_tests;

use crate::{
    brain,
    desk::{CageRequest, Desk, TestView, desktop_model_url, read_config},
    egress::Egress,
    git,
    health::{DeviceAlert, HealthSummary, LocalVitals},
    local_clean::{CleanCard, CleanLink, Cleaner, Offer, Preview, Receipt, Settings},
    orca::{Partner, WorkRequest, Worktree},
    pow::{self, Suite},
    process::capture,
    vessel_client::{
        self as wire, CallAuditReport, CardState, Catalog, HandoverAnnotation, HandoverCreate,
        HandoverDecision, Help, HelpCard, HelpProof, LinkCursor, LinkError, PodEvidence,
        ReplyError, VesselClient,
    },
};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::watch,
    task::{JoinHandle, JoinSet},
};

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Connect {
    pub endpoint: String,
    #[serde(default)]
    pub intel_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<wire::Fallback>,
    pub token: String,
    #[serde(default)]
    pub member_token: Option<String>,
    #[serde(default)]
    pub clean_signing_key: Option<String>,
    #[serde(default)]
    pub projects: Vec<Project>,
    #[serde(default)]
    pub local_llm_url: Option<String>,
    #[serde(default)]
    pub local_llm_model: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    pub project_id: String,
    pub repo: String,
    #[serde(default)]
    pub path: Option<PathBuf>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct JoinBundle {
    pub schema: String,
    pub vessel_url: String,
    #[serde(default)]
    pub intel_url: Option<String>,
    #[serde(default)]
    pub local_llm_url: Option<String>,
    #[serde(default)]
    pub local_llm_model: Option<String>,
    #[serde(default)]
    pub clean_signing_key: Option<String>,
    pub projects: Vec<JoinProject>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct JoinProject {
    pub project_id: String,
    pub repo: String,
}

fn trim_optional(value: Option<String>) -> Option<String> {
    value.and_then(|raw| {
        let trimmed = raw.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    })
}

pub fn parse_join_bundle(raw: &str) -> Result<JoinBundle, String> {
    if raw.len() > 65_536 {
        return Err("入舰配置包太大".into());
    }
    let mut bundle: JoinBundle =
        serde_json::from_str(raw).map_err(|_| "入舰配置包字段无效或未知")?;
    if bundle.schema != "bridge-vessel-join-v1" {
        return Err("不支持的入舰配置包版本".into());
    }
    bundle.vessel_url = bundle.vessel_url.trim().to_owned();
    bundle.intel_url = trim_optional(bundle.intel_url);
    bundle.local_llm_url = trim_optional(bundle.local_llm_url);
    bundle.local_llm_model = trim_optional(bundle.local_llm_model);
    bundle.clean_signing_key = trim_optional(bundle.clean_signing_key);
    if let Some(key) = &bundle.clean_signing_key
        && (key.len() != 64 || !key.bytes().all(|byte| byte.is_ascii_hexdigit()))
    {
        return Err("舰艇清理公钥须为 64 位十六进制 Ed25519 公钥".into());
    }
    for raw in std::iter::once(bundle.vessel_url.as_str()).chain(bundle.intel_url.as_deref()) {
        if !wire::portable_bundle_url(raw, &wire::origin(raw)?) {
            return Err("入舰配置包地址不得包含凭证".into());
        }
    }
    if let Some(raw) = &bundle.local_llm_url
        && !wire::portable_bundle_url(raw, &brain::parse_model_url(raw)?)
    {
        return Err("入舰配置包模型地址不得包含查询、片段或凭证".into());
    }
    if let Some(name) = &bundle.local_llm_model {
        brain::parse_model_name(name)?;
    }
    let mut ids = BTreeSet::new();
    for project in &mut bundle.projects {
        project.project_id = project.project_id.trim().to_owned();
        project.repo = project.repo.trim().to_owned();
        wire::project_id(&project.project_id)?;
        if !wire::repo_id(&project.repo) || !ids.insert(project.project_id.clone()) {
            return Err("舰艇项目授权无效或重复".into());
        }
    }
    // 整包校验后只订阅前 16 个。项目页单独向舰艇查询完整的实时授权。
    bundle.projects.truncate(16);
    Ok(bundle)
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum HelpRunner {
    Orca { partner: Partner },
    Cage { fixed: Egress, exclusive: bool },
}

#[derive(Serialize)]
pub struct HelpLaunch {
    terminal: u32,
    worktrees: Vec<Worktree>,
}

#[derive(Clone, Default, Serialize)]
pub struct View {
    /// 同一舰艇、成员、设备的稳定标识。草稿和待核对的请求不能跨身份复用。
    scope: Option<String>,
    connected: bool,
    configured: bool,
    endpoint: Option<String>,
    projects: Vec<String>,
    sources: Vec<queue::Source>,
    revoked_projects: Vec<String>,
    auth_expired: bool,
    has_member_token: bool,
    lan_http_direct: bool,
    notice: Option<String>,
    help: Vec<Help>,
    accepted: Vec<(String, String)>,
    local_execution: bool,
    cleanup: Vec<Offer>,
    /// 还没人点「知道了」的设备告警（要成员令牌才收得到）。
    alerts: Vec<DeviceAlert>,
    /// 收不到设备告警时的原因。
    alerts_note: Option<String>,
    /// 你在舰艇上的成员 ID。
    member: Option<String>,
    /// 等你审查、等你合并的卡（第 4 步）。
    asks: Vec<TeamAsk>,
    /// 你出给别人的卡走到哪了。
    given: Vec<GivenCard>,
    /// 看不到审查和合并时的原因。
    team_note: Option<String>,
    /// 风向的最新几条（第 5 步）。
    radar: Vec<wire::RadarItem>,
    pub local_llm_url: Option<String>,
    pub local_llm_model: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct CardReceipt {
    project_id: String,
    work_id: String,
    to_member: String,
    status: CardState,
}

impl From<HelpCard> for CardReceipt {
    fn from(card: HelpCard) -> Self {
        Self {
            project_id: card.help.project_id,
            work_id: card.help.work_id,
            to_member: card.help.to_member,
            status: card.status,
        }
    }
}

#[derive(Default)]
struct Inbox {
    online: BTreeSet<String>,
    interrupted: BTreeSet<String>,
    partial: BTreeSet<String>,
    sources: BTreeMap<String, queue::Source>,
    dirty: BTreeSet<String>,
    revoked_projects: BTreeSet<String>,
    auth_expired: bool,
    help: BTreeMap<(String, String), Help>,
    accepted: BTreeSet<(String, String)>,
    cleanup: BTreeMap<String, CleanCard>,
    alerts: Vec<DeviceAlert>,
    alerts_error: Option<String>,
    /// 第 4 步：每个项目里和你有关的卡（看板和任务板）。
    team: BTreeMap<String, Team>,
    /// 第 5 步：风向的最新几条。
    radar: Vec<wire::RadarItem>,
}

#[derive(Clone, Default, Serialize)]
struct HealthStatus {
    enabled: bool,
    error: Option<String>,
    #[serde(skip)]
    preview: Option<HealthSummary>,
}

#[derive(Serialize)]
pub struct HealthView {
    #[serde(flatten)]
    status: HealthStatus,
    preview: HealthSummary,
    local: LocalVitals,
}

struct Session {
    endpoint: String,
    client: VesselClient,
    member: String,
    launch_binding: String,
    clean: CleanLink,
    clean_ops: tokio::sync::Mutex<()>,
    health: Mutex<HealthStatus>,
    health_request: tokio::sync::Mutex<()>,
    projects: BTreeMap<String, (String, Option<PathBuf>)>,
    inbox: Mutex<Inbox>,
    /// 马上再取一次看板和任务板：收到舰艇的事件、舰桥自己交了审查或合了卡。
    team_now: tokio::sync::Notify,
    auth_expired_tx: watch::Sender<bool>,
}

#[derive(Default)]
pub struct Vessel {
    runtime: Mutex<Option<(Arc<Session>, JoinHandle<()>)>>,
    generation: AtomicU64,
    accepting: tokio::sync::Mutex<()>,
    pulling: tokio::sync::Mutex<()>,
    connect_note: Mutex<Option<&'static str>>,
    launched: Mutex<BTreeMap<String, LocalApproval>>,
    config_dir: Option<PathBuf>,
    config: Mutex<VesselConfig>,
    /// 读不读用户配置目录里的入舰文件（`user_bridge_config_dir`）；隔离的测试版不读。
    user_config: bool,
}

const VESSEL_CONFIG: &str = "vessel-config.json";
const VESSEL_SESSION: &str = "vessel-session.json";

pub(crate) fn read_regular_nofollow(path: &Path, limit: u64, require_private: bool) -> Option<String> {
    use std::io::Read;
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = opts.open(path).ok()?;
    let meta = file.metadata().ok()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return None;
        }
    }
    if !meta.is_file() || meta.len() > limit {
        return None;
    }
    #[cfg(unix)]
    if require_private {
        use std::os::unix::fs::MetadataExt;
        let uid = unsafe { libc::geteuid() };
        if meta.uid() != uid || meta.mode() & 0o7777 != 0o600 {
            return None;
        }
    }
    let _ = require_private;
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(limit + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > limit {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn user_bridge_config_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA")
            .filter(|v| !v.is_empty())
            .map(|dir| PathBuf::from(dir).join("Bridge"))
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(|home| PathBuf::from(home).join(".config").join("bridge"))
    }
}

/// 本机的入舰文件。`user_config` 为假时（隔离的测试版）只认环境变量显式给的文件，
/// 不读用户配置目录：免得测试版自己连上你的正式舰艇（真机 P1-4）。
pub fn discover_local_join_bundle(user_config: bool) -> Option<JoinBundle> {
    let mut candidates = Vec::new();
    if let Some(explicit) = std::env::var_os("BRIDGE_VESSEL_JOIN_FILE").filter(|v| !v.is_empty()) {
        candidates.push(PathBuf::from(explicit));
    }
    if user_config && let Some(dir) = user_bridge_config_dir() {
        candidates.push(dir.join("join-bundle.json"));
    }
    if let Some(state) = std::env::var_os("BRIDGE_VESSEL_STATE").filter(|v| !v.is_empty()) {
        candidates.push(PathBuf::from(state).join("join-bundle.json"));
    }
    for path in candidates {
        if let Some(raw) = read_regular_nofollow(&path, 65_536, false)
            && let Ok(bundle) = parse_join_bundle(&raw)
        {
            return Some(bundle);
        }
    }
    None
}

fn discover_local_device_token(user_config: bool) -> Option<String> {
    let mut candidates = Vec::new();
    if let Some(explicit) = std::env::var_os("BRIDGE_VESSEL_TOKEN_FILE").filter(|v| !v.is_empty())
    {
        candidates.push(PathBuf::from(explicit));
    }
    if user_config && let Some(dir) = user_bridge_config_dir() {
        candidates.push(dir.join("vessel-token"));
    }
    for path in candidates {
        if let Some(raw) = read_regular_nofollow(&path, 512, true) {
            let token = raw.trim();
            if token.starts_with("bvl_") && (36..=84).contains(&token.len()) {
                return Some(token.to_owned());
            }
        }
    }
    None
}

#[derive(Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
struct VesselConfig {
    endpoint: Option<String>,
    local_llm_url: Option<String>,
    local_llm_model: Option<String>,
    /// 设备健康上报的开关：没写过算开（用户 12-04 定：入舰时默认开，关了要记住）。
    #[serde(skip_serializing_if = "Option::is_none")]
    health: Option<bool>,
}

struct LocalApproval {
    connection: String,
    card: Help,
    repo: PathBuf,
    terminal: u32,
    returned: Option<String>,
}

impl Vessel {
    pub fn open(dir: &Path) -> Self {
        let mut vessel = Self::open_isolated(dir);
        vessel.user_config = true;
        vessel
    }

    /// 设了 `BRIDGE_DESKTOP_STATE_DIR` 的测试版：数据只在那个目录里，不读用户配置目录里的入舰文件。
    pub fn open_isolated(dir: &Path) -> Self {
        let mut vessel = Self::default();
        vessel.config_dir = Some(dir.to_owned());
        *vessel.config.get_mut() = read_config(dir, VESSEL_CONFIG).unwrap_or_default();
        vessel
    }

    pub fn reads_user_config(&self) -> bool {
        self.user_config
    }

    pub fn local_llm_url(&self) -> Option<String> {
        self.config.lock().local_llm_url.clone()
    }

    pub fn local_llm_model(&self) -> Option<String> {
        self.config.lock().local_llm_model.clone()
    }

    /// 这台要不要把健康摘要报给舰艇：没设过就报。
    pub(crate) fn health_wanted(&self) -> bool {
        self.config.lock().health.unwrap_or(true)
    }

    pub async fn connect(
        &self,
        input: Connect,
        cleaner: Arc<Cleaner>,
        notify: impl Fn(bool) + Send + Sync + 'static,
    ) -> Result<(), String> {
        self.connect_checked(input, cleaner, notify, None).await
    }

    async fn connect_checked(
        &self,
        input: Connect,
        cleaner: Arc<Cleaner>,
        notify: impl Fn(bool) + Send + Sync + 'static,
        previous: Option<&Arc<Session>>,
    ) -> Result<(), String> {
        let _serial = self.accepting.lock().await;
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        if previous.is_some_and(|session| !self.still(session)) {
            return Err("连接已切换，请刷新项目列表".into());
        }
        if input.projects.len() > 16 {
            return Err("最多登记 16 个公开项目".into());
        }
        let local_llm_url = trim_optional(input.local_llm_url);
        let local_llm_model = trim_optional(input.local_llm_model);
        let mut intel_endpoint = trim_optional(input.intel_endpoint);
        let clean_signing_key = trim_optional(input.clean_signing_key);
        let member_token = trim_optional(input.member_token);
        let device_token = input.token.trim().to_owned();
        let mut model = match local_llm_url.as_deref() {
            Some(raw) => {
                let parsed = brain::parse_model_url(raw)?;
                if !wire::portable_bundle_url(raw, &parsed) {
                    return Err("本地模型地址不得包含查询、片段或凭证".into());
                }
                Some(parsed)
            }
            None => None,
        };
        let mut model_name = local_llm_model
            .as_deref()
            .map(brain::parse_model_name)
            .transpose()?;
        let endpoint = wire::origin(input.endpoint.trim())?.to_string();
        let mut client = VesselClient::with_intel(
            input.endpoint.trim(),
            intel_endpoint.as_deref(),
            device_token.clone(),
            member_token.clone(),
        )?;
        if let Some(fallback) = &input.fallback {
            client.configure_failover(fallback)?;
            client.refresh_failover().await;
        }
        let who = client.whoami().await?;
        let mut projects: BTreeMap<String, (String, Option<PathBuf>)> = BTreeMap::new();
        for project in input.projects {
            let project_id = project.project_id.trim().to_owned();
            let repo = project.repo.trim().to_owned();
            wire::project_id(&project_id)?;
            if !wire::repo_id(&repo) || projects.contains_key(&project_id) {
                return Err("舰艇项目授权无效或重复".into());
            }
            let root = match project
                .path
                .filter(|p| !p.as_os_str().to_string_lossy().trim().is_empty())
            {
                Some(path) => Some(git::project_root(&path).await?),
                None => None,
            };
            projects.insert(project_id, (repo, root));
        }
        let need_model = model.is_none()
            && self
                .config_dir
                .as_deref()
                .and_then(desktop_model_url)
                .is_none();
        if need_model || projects.is_empty() {
            if let Ok(advertised) = client.advertised_join().await {
                if need_model {
                    model = advertised.local_llm_url;
                    if model_name.is_none() {
                        model_name = advertised.local_llm_model;
                    }
                }
                if intel_endpoint.is_none() && input.fallback.is_none()
                    && let Some(intel) = advertised.intel_url
                    && let Ok(rebuilt) = VesselClient::with_intel(
                        &endpoint,
                        Some(&intel),
                        device_token.clone(),
                        member_token.clone(),
                    )
                {
                    intel_endpoint = Some(intel);
                    client = rebuilt;
                }
                if projects.is_empty() {
                    for (project_id, repo) in advertised.projects {
                        projects.insert(project_id, (repo, None));
                    }
                }
            }
        }
        let saved_projects: Vec<Project> = projects
            .iter()
            .map(|(project_id, (repo, path))| Project {
                project_id: project_id.clone(),
                repo: repo.clone(),
                path: path.clone(),
            })
            .collect();
        let member = who.member.clone();
        let launch_binding = client.help_binding(&who);
        if previous.is_some_and(|session| session.launch_binding != launch_binding) {
            return Err("设备身份已变更，请重新连接".into());
        }
        let clean = CleanLink::new(client.clone(), who, clean_signing_key.as_deref())?;
        let (auth_expired_tx, _) = watch::channel(false);
        let session = Arc::new(Session {
            endpoint: endpoint.clone(),
            member,
            launch_binding,
            clean,
            client,
            projects,
            clean_ops: Default::default(),
            health: Mutex::new(HealthStatus {
                enabled: self.health_wanted(),
                ..HealthStatus::default()
            }),
            health_request: Default::default(),
            inbox: Mutex::default(),
            team_now: Default::default(),
            auth_expired_tx,
        });
        let worker = session.clone();
        let mut runtime = self.runtime.lock();
        if self.generation.load(Ordering::SeqCst) != generation {
            return Err("舰艇连接已断开".into());
        }
        if let Some(prev) = previous {
            // 同一设备补登记项目时保留订阅状态，不能因重连暂时恢复已撤销的权限。
            let old = prev.inbox.lock();
            if old.auth_expired || old.revoked_projects.iter()
                .any(|id| prev.projects.get(id) != session.projects.get(id)) {
                return Err("项目权限已变更，请刷新项目列表".into());
            }
            let mut inbox = session.inbox.lock();
            inbox.online.clone_from(&old.online);
            inbox.interrupted.clone_from(&old.interrupted);
            inbox.revoked_projects.clone_from(&old.revoked_projects);
        }
        let model_url_str = model.map(|url| url.to_string());
        let health = self.config.lock().health;
        self.save_config(VesselConfig {
            endpoint: Some(endpoint.clone()),
            local_llm_url: model_url_str.clone(),
            local_llm_model: model_name.clone(),
            health,
        })?;
        self.save_session(&Connect {
            endpoint,
            intel_endpoint,
            fallback: input.fallback,
            token: device_token,
            member_token,
            clean_signing_key,
            projects: saved_projects,
            local_llm_url: model_url_str,
            local_llm_model: model_name,
        })?;
        if let Some((_, previous)) = runtime.take() {
            previous.abort();
        }
        let task = tokio::spawn(async move { worker.run(cleaner, Arc::new(notify)).await });
        *runtime = Some((session, task));
        *self.connect_note.lock() = None;
        Ok(())
    }

    pub fn load_auto_connect_request(&self) -> Option<Connect> {
        if let Some(dir) = &self.config_dir
            && let Some(raw) = read_regular_nofollow(&dir.join(VESSEL_SESSION), 65_536, true)
            && let Ok(saved) = serde_json::from_str::<Connect>(&raw)
        {
            return Some(saved);
        }
        let bundle = discover_local_join_bundle(self.user_config)?;
        let token = discover_local_device_token(self.user_config)?;
        Some(Connect {
            endpoint: bundle.vessel_url,
            intel_endpoint: bundle.intel_url,
            fallback: None,
            token,
            member_token: None,
            clean_signing_key: bundle.clean_signing_key,
            projects: bundle
                .projects
                .into_iter()
                .map(|p| Project {
                    project_id: p.project_id,
                    repo: p.repo,
                    path: None,
                })
                .collect(),
            local_llm_url: bundle.local_llm_url,
            local_llm_model: bundle.local_llm_model,
        })
    }

    pub async fn auto_connect(
        &self,
        cleaner: Arc<Cleaner>,
        notify: impl Fn(bool) + Send + Sync + 'static,
    ) -> bool {
        if self.session().is_ok() {
            return false;
        }
        let Some(request) = self.load_auto_connect_request() else {
            if self.user_config && user_bridge_config_dir().is_some_and(|dir| dir.join("join-bundle.json").is_file()) {
                *self.connect_note.lock() = Some("本机入舰配置或设备授权不可用，请在「本机」检查连接。");
                notify(false);
            }
            return false;
        };
        let notify = Arc::new(notify);
        let on_event = notify.clone();
        let result = self.connect(request, cleaner, move |gold| on_event(gold)).await;
        if result.as_ref().is_err_and(|err| err == "舰艇连接已断开") {
            return false;
        }
        *self.connect_note.lock() = result.as_ref().err().map(|message| match message.as_str() {
            "舰艇连接中断或超时" => "未能连接舰艇，请检查网络和舰艇地址。",
            "舰艇拒绝该请求（HTTP 401）" | "舰艇拒绝该请求（HTTP 403）" | "设备令牌身份无效" =>
                "舰艇拒绝了本机的设备授权，请重新连接。",
            "项目目录不可访问" | "请选择 Git 工作区根目录" | "Git 操作失败" =>
                "已登记的项目目录不可用，请在「本机」检查项目路径。",
            _ => "未能自动连接舰艇，请在「本机」检查入舰设置。",
        });
        notify(false);
        result.is_ok()
    }

    fn save_session(&self, session: &Connect) -> Result<(), String> {
        let Some(dir) = &self.config_dir else {
            return Ok(());
        };
        let mut temp = tempfile::NamedTempFile::new_in(dir).map_err(|_| "舰艇会话无法创建")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            temp.as_file()
                .set_permissions(std::fs::Permissions::from_mode(0o600))
                .map_err(|_| "舰艇会话权限设置失败")?;
        }
        serde_json::to_writer(&mut temp, session).map_err(|_| "舰艇会话无法编码")?;
        temp.as_file().sync_all().map_err(|_| "舰艇会话无法写入")?;
        temp.persist(dir.join(VESSEL_SESSION))
            .map_err(|_| "舰艇会话无法保存")?;
        Ok(())
    }

    fn save_config(&self, next: VesselConfig) -> Result<(), String> {
        let mut config = self.config.lock();
        if *config == next {
            return Ok(());
        }
        if let Some(dir) = &self.config_dir {
            let mut temp = tempfile::NamedTempFile::new_in(dir).map_err(|_| "舰艇配置无法创建")?;
            serde_json::to_writer(&mut temp, &next).map_err(|_| "舰艇配置无法编码")?;
            temp.as_file().sync_all().map_err(|_| "舰艇配置无法写入")?;
            temp.persist(dir.join(VESSEL_CONFIG))
                .map_err(|_| "舰艇配置无法保存")?;
        }
        *config = next;
        Ok(())
    }

    fn stop_runtime(&self) {
        let mut runtime = self.runtime.lock();
        self.generation.fetch_add(1, Ordering::SeqCst);
        if let Some((_, task)) = runtime.take() {
            task.abort();
        }
    }

    pub fn disconnect(&self) {
        self.stop_runtime();
        *self.connect_note.lock() = None;
        // 断开连接不改健康上报的开关：你关过，再入舰也还是关着。
        let health = self.config.lock().health;
        let _ = self.save_config(VesselConfig {
            health,
            ..VesselConfig::default()
        });
        if let Some(dir) = &self.config_dir {
            let _ = std::fs::remove_file(dir.join(VESSEL_SESSION));
        }
    }

    /// 舰艇网页「设备」页的地址：每台设备的状态和告警。
    pub fn devices_page(&self) -> Result<String, String> {
        let session = self.session()?;
        Ok(format!("{}/devices", session.endpoint.trim_end_matches('/')))
    }

    /// 点「知道了」：舰艇记下，这条从「等你拍板」里拿掉。
    pub async fn ack_alert(&self, id: &str) -> Result<(), String> {
        let session = self.session()?;
        session.client.ack_alert(id).await?;
        if self.still(&session) {
            session.inbox.lock().alerts.retain(|alert| alert.id != id);
        }
        Ok(())
    }

    /// 舰艇网页（项目舱）的地址。项目只认舰艇给你授权过的。
    pub fn web_page(&self, project: Option<&str>) -> Result<String, String> {
        let session = self.session()?;
        if project.is_some_and(|project| !session.projects.contains_key(project)) {
            return Err("这个项目不在舰艇给你的授权里".into());
        }
        Ok(web_url(&session.endpoint, project))
    }

    /// 只定位原卡。浏览器按自己登录的成员重新核对共享范围。
    pub fn card_page(&self, project: &str, work: &str, scope: &str) -> Result<String, String> {
        let session = self.authorized_session(project)?;
        if session.launch_binding != scope {
            return Err("登录身份已变化，请重新打开".into());
        }
        wire::project_id(project)?;
        if !git::is_work_id(work) {
            return Err("工作号无效".into());
        }
        let pod = web_url(&session.endpoint, Some(project));
        Ok(format!("{pod}&work_id={work}&tab=summary"))
    }

    pub fn project_paths(&self) -> Vec<PathBuf> {
        let Ok(session) = self.session() else {
            return Vec::new();
        };
        session
            .projects
            .values()
            .filter_map(|(_, path)| path.clone())
            .filter(|path| path.is_absolute() && !crate::discover::has_private_segment(path))
            .collect()
    }

    pub fn view(&self) -> View {
        let local_llm_url = self.local_llm_url();
        let local_llm_model = self.local_llm_model();
        let Ok(session) = self.session() else {
            return View {
                local_llm_url,
                local_llm_model,
                notice: self.connect_note.lock().map(str::to_owned),
                ..View::default()
            };
        };
        let approved = self.launched.lock();
        let inbox = session.inbox.lock();
        let auth_expired = inbox.auth_expired;
        let teams: Vec<Team> = inbox
            .team
            .iter()
            .filter(|(project, _)| !inbox.revoked_projects.contains(*project))
            .map(|(_, team)| team.clone())
            .collect();
        let revoked_projects: Vec<String> = inbox.revoked_projects.iter().cloned().collect();
        let projects: Vec<String> = if auth_expired {
            vec![]
        } else {
            session
                .projects
                .keys()
                .filter(|id| !inbox.revoked_projects.contains(*id))
                .cloned()
                .collect()
        };
        let notice = if auth_expired {
            Some("设备令牌已失效或撤销，已停止轮询，请重新签发 bvl_ 令牌后重连舰艇。".into())
        } else if !revoked_projects.is_empty() {
            Some(format!(
                "项目授权已变更，已停止后台轮询：{}。",
                revoked_projects.join("、")
            ))
        } else {
            None
        };
        View {
            scope: (!auth_expired).then(|| session.launch_binding.clone()),
            connected: !auth_expired && (session.projects.is_empty() || !inbox.online.is_empty()),
            configured: true,
            endpoint: Some(session.endpoint.clone()),
            sources: projects.iter().map(|id| inbox.source(id)).collect(),
            projects,
            revoked_projects,
            auth_expired,
            has_member_token: session.client.has_member_token(),
            lan_http_direct: session.client.is_lan_http(),
            notice,
            accepted: inbox.accepted.iter().cloned().collect(),
            local_execution: !cfg!(target_os = "macos"),
            help: inbox
                .help
                .values()
                .filter(|help| {
                    !approved
                        .get(&help.work_id)
                        .is_some_and(|saved| saved.card == **help)
                })
                .cloned()
                .collect(),
            cleanup: inbox
                .cleanup
                .values()
                .map(|card| card.offer.clone())
                .collect(),
            alerts: inbox.alerts.clone(),
            alerts_note: if session.client.has_member_token() {
                inbox.alerts_error.clone()
            } else {
                Some("要成员令牌（bm_）才收得到设备告警".into())
            },
            member: Some(session.member.clone()),
            asks: if auth_expired { Vec::new() } else { team::asks(&teams, &session.member) },
            given: if auth_expired { Vec::new() } else { team::given(&teams, &session.member) },
            team_note: teams.iter().find_map(|team| team.note.clone()),
            radar: if auth_expired { Vec::new() } else { inbox.radar.clone() },
            local_llm_url,
            local_llm_model,
        }
    }

    fn session(&self) -> Result<Arc<Session>, String> {
        self.runtime
            .lock()
            .as_ref()
            .map(|(session, _)| session.clone())
            .ok_or_else(|| "舰艇连接尚未配置".into())
    }

    fn still(&self, expected: &Arc<Session>) -> bool {
        self.session()
            .is_ok_and(|current| Arc::ptr_eq(&current, expected))
    }

    /// 你在舰艇上的成员 ID。
    fn member(&self) -> Option<String> {
        self.session().ok().map(|session| session.member.clone())
    }

    /// 一个项目里和你有关的卡（最近一次取到的）。
    fn team(&self, project: &str) -> Option<Team> {
        self.authorized_session(project).ok()?.inbox.lock().team.get(project).cloned()
    }

    /// 这个链接是不是现在风向里的一条：首页只打开这些。
    pub fn radar_link(&self, url: &str) -> bool {
        self.session()
            .is_ok_and(|session| session.inbox.lock().radar.iter().any(|item| item.url == url))
    }

    /// 马上再取一次看板和任务板。
    pub fn refresh_team_soon(&self, project: &str) {
        if let Ok(session) = self.session() {
            session.schedule(project);
        }
    }

    /// 在派卡、查回执前核对当前登录身份，不能把前一位成员的草稿发到新连接。
    async fn dispatch_session(&self, project: &str, scope: &str) -> Result<Arc<Session>, String> {
        let session = self.session()?;
        if session.launch_binding != scope {
            return Err("舰艇、成员或设备已变化，请刷新后重新核对收件人".into());
        }
        // 给别人出卡不占本机的 16 个接卡位置。
        if !self.entries(&session).await?.iter().any(|row| row.project_id == project) {
            return Err("项目不在当前授权列表中".into());
        }
        Ok(session)
    }

    pub async fn give_card(
        &self, project: &str, goal: &str, to: &str, check: Option<pow::CardCheck>,
        request: &str, scope: &str,
    ) -> Result<CardReceipt, String> {
        let session = self.dispatch_session(project, scope).await?;
        if to == session.member {
            return Err("出给自己不用写 @，直接写目标".into());
        }
        let card = session.client.create_card(project, goal, Some(to), check, request).await?;
        if !self.still(&session) {
            return Err("连接已变更，请在原登录身份下核对出卡结果".into());
        }
        session.schedule(project);
        Ok(card.into())
    }

    pub async fn card_lookup(
        &self, project: &str, request: &str, scope: &str,
    ) -> Result<Option<CardReceipt>, String> {
        let session = self.dispatch_session(project, scope).await?;
        let result = session.client.lookup_request(project, request).await?;
        if !self.still(&session) {
            return Err("连接已变更，请在原登录身份下核对出卡结果".into());
        }
        Ok(result.map(Into::into))
    }

    /// 只接单。即使目标仓库未关联、未安装 Orca，也不冒充已经开工。
    pub async fn accept_card(&self, project: &str, work: &str, scope: &str) -> Result<(), String> {
        let session = self.authorized_session(project)?;
        if session.launch_binding != scope { return Err("登录身份已变化，请重新打开".into()); }
        let row = session.client.find_card(project, work).await?.card;
        if !session.has_authorized_project(&row.help) || !session.kernel_card(&row.help)
            || row.status == CardState::Returned || !self.still(&session)
        { return Err("当前身份无法接下这张卡".into()); }
        if row.status == CardState::Offered { session.client.accept(&row.help).await?; }
        if !self.still(&session) { return Err("登录已变化，请在原身份下核对接单结果".into()); }
        let mut inbox = session.inbox.lock();
        if inbox.auth_expired || inbox.revoked_projects.contains(project) { return Err("项目授权已变化".into()); }
        inbox.accepted.insert((project.into(), work.into()));
        drop(inbox);
        session.schedule(project);
        Ok(())
    }

    /// 单独确认合并。核对初次显示的完整版本，不能取新发现的提交替用户作决定。
    pub async fn merge_card(&self, project: &str, scope: &str, pin: &wire::MergePin) -> Result<(), String> {
        let session = self.authorized_session(project)?;
        if session.launch_binding != scope { return Err("登录身份已变化，请刷新任务列表".into()); }
        let pod = session.client.task_for_work(project, &pin.work_id).await?;
        let task = wire::board_tasks(&pod).into_iter()
            .find(|task| pin.matches(task))
            .ok_or("提交、基线或验收已变化，请重新核对后再合并")?;
        if !task.merged {
            if task.merge_blocked { return Err("请在主卡汇总并核对所有必要回执后合并".into()); }
            if !task.ready || !task.commit || !task.test {
                return Err("当前版本没有通过验收，请先核对证据".into());
            }
            if !self.still(&session) || self.authorized_session(project)?.launch_binding != scope {
                return Err("登录身份已变化，请刷新任务列表".into());
            }
            session.client.merge_pinned(project, pin).await?;
        }
        session.schedule(project);
        Ok(())
    }

    pub async fn accept(
        &self,
        desk: &Desk,
        help: &Help,
        runner: HelpRunner,
        suite: Suite,
    ) -> Result<HelpLaunch, String> {
        self.accept_confirmed(desk, help, runner, suite, false).await
    }

    pub async fn accept_confirmed(
        &self,
        desk: &Desk,
        help: &Help,
        runner: HelpRunner,
        suite: Suite,
        confirm_guard: bool,
    ) -> Result<HelpLaunch, String> {
        let _serial = self
            .accepting
            .try_lock()
            .map_err(|_| "另一张金卡正在接单")?;
        let session = self.session()?;
        session.check_offer(help)?;
        let repo_path = session
            .authorized_project(help)
            .ok_or("请先在「舰艇已连接」设置中为该项目填写本机 Git 仓库目录后再接单")?;
        let repo = git::project_root(repo_path).await?;
        if self.launched.lock().contains_key(&help.work_id) {
            return Err("该工作编号已有本机任务".into());
        }
        if let HelpRunner::Cage { fixed, exclusive } = &runner {
            if !exclusive {
                return Err("请确认 Cage 专用于这张金卡".into());
            }
            fixed.validate()?;
        }
        let base = if session.kernel_card(help) {
            let pod = session.client.pod(Some(&help.project_id)).await?;
            let source = format!("refs/heads/{}", help.branch);
            let branch = if pod["branches"]
                .as_array()
                .is_some_and(|refs| refs.iter().any(|entry| entry["ref"] == source))
            {
                help.branch.as_str()
            } else {
                pod["project"]["default_ref"]
                    .as_str()
                    .and_then(|reference| reference.strip_prefix("refs/heads/"))
                    .ok_or("项目舱没有可验证的基准分支")?
            };
            fetch_base(&repo, branch).await?
        } else {
            fetch_base(&repo, &help.branch).await?
        };
        if !self.still(&session) {
            return Err("舰艇项目授权已变更".into());
        }
        session.check_offer(help)?;
        let mut claim =
            launch::LaunchRecord::open(&desk.help_launch_dir(), help, &session.launch_binding)?;
        session.client.accept_confirmed(help, confirm_guard).await?;
        if !self.still(&session) {
            return Err("舰艇连接已撤回，工作树未启动".into());
        }
        session
            .client
            .launch_confirmed(help, claim.key(), confirm_guard)
            .await?;
        if !self.still(&session) {
            return Err("舰艇连接已撤回，工作树未启动".into());
        }
        claim.consume()?;
        let prompt = format!(
            "任务目标：{}\n任务说明：{}\n验收条件：\n{}",
            help.goal,
            help.prompt,
            help.criteria.join("\n")
        );
        let launch = match runner {
            HelpRunner::Orca { partner } => {
                let worktrees = desk
                    .accept_help(
                        WorkRequest {
                            repo: repo.clone(),
                            base,
                            prompt,
                            partner,
                            scopes: Vec::new(),
                            suite,
                        },
                        &help.work_id,
                    )
                    .await?;
                let terminal = worktrees.first().ok_or("舰艇任务没有本机终端")?.session;
                HelpLaunch {
                    terminal,
                    worktrees,
                }
            }
            HelpRunner::Cage { fixed, exclusive } => {
                let terminal = desk
                    .cage_start_for(
                        CageRequest {
                            repo: repo.clone(),
                            base,
                            prompt,
                            suite,
                            fixed,
                            exclusive,
                        },
                        &help.work_id,
                    )
                    .await?;
                HelpLaunch {
                    terminal,
                    worktrees: vec![],
                }
            }
        };
        self.launched.lock().insert(
            help.work_id.clone(),
            LocalApproval {
                connection: session.client.binding().into(),
                card: help.clone(),
                repo,
                terminal: launch.terminal,
                returned: None,
            },
        );
        session
            .inbox
            .lock()
            .help
            .remove(&(help.project_id.clone(), help.work_id.clone()));
        Ok(launch)
    }

    pub async fn configure_clean(
        &self,
        cleaner: Arc<Cleaner>,
        settings: Settings,
    ) -> Result<(), String> {
        let enable = settings.enabled;
        let local = cleaner.clone();
        tokio::task::spawn_blocking(move || local.configure(settings))
            .await
            .map_err(|_| "清理设置处理失败")??;
        if let Ok(session) = self.session() {
            session.inbox.lock().cleanup.clear();
            let _lock = session.clean_ops.lock().await;
            if cleaner.settings().enabled != enable || !self.still(&session) {
                return Err("清理授权已变化".into());
            }
            if enable {
                session.clean.publish(&cleaner).await?;
            } else {
                session.clean.revoke(&cleaner).await?;
            }
        }
        Ok(())
    }

    pub fn preview_clean(&self, cleaner: &Cleaner, id: &str) -> Result<Preview, String> {
        let session = self.session()?;
        let offer = session
            .inbox
            .lock()
            .cleanup
            .get(id)
            .cloned()
            .ok_or("没有该清理金卡")?;
        session.clean.preview(cleaner, offer)
    }

    pub async fn finish_clean(&self, cleaner: &Cleaner, ticket: &str) -> Result<Receipt, String> {
        self.finish_clean_confirmed(cleaner, ticket, false).await
    }

    pub async fn finish_clean_confirmed(
        &self,
        cleaner: &Cleaner,
        ticket: &str,
        confirm_guard: bool,
    ) -> Result<Receipt, String> {
        let session = self.session()?;
        let _lock = session.clean_ops.lock().await;
        if !self.still(&session) {
            return Err("舰艇连接已撤回".into());
        }
        let result = session
            .clean
            .execute_confirmed(cleaner, ticket, confirm_guard)
            .await?;
        session.inbox.lock().cleanup.remove(&result.id);
        Ok(result)
    }

    fn approval(&self, session: &Session, terminal: u32, view: &mut TestView) -> Option<Help> {
        let list = self.launched.lock();
        let saved = list.get(&view.proof.work_id)?;
        if saved.connection != session.client.binding()
            || saved.terminal != terminal
            || session.authorized_project(&saved.card) != Some(&saved.repo)
        {
            return None;
        }
        view.proof.review = saved.returned.as_deref() == Some(&view.proof.commit);
        Some(saved.card.clone())
    }

    pub fn evidence(&self, desk: &Desk, id: u32) -> Option<(PathBuf, TestView, bool)> {
        let (path, mut view) = desk.evidence(id)?;
        let authorized = self
            .session()
            .is_ok_and(|session| self.approval(&session, id, &mut view).is_some());
        Some((path, view, authorized))
    }

    pub async fn send_proof(&self, desk: &Desk, id: u32, prepare: bool) -> Result<(), String> {
        self.send_proof_confirmed(desk, id, prepare, false).await
    }

    pub async fn send_proof_confirmed(
        &self,
        desk: &Desk,
        id: u32,
        prepare: bool,
        confirm_guard: bool,
    ) -> Result<(), String> {
        let session = self.session()?;
        let (path, mut view) = desk.evidence(id).ok_or("没有本机验收证据")?;
        let help = self
            .approval(&session, id, &mut view)
            .ok_or("当前终端未经舰艇任务授权")?;
        let proof = view.proof;
        if !proof.ancestry || !proof.scope || proof.exit_code != Some(0) {
            return Err("本机验收证据未齐全".into());
        }
        let diff_stat = pow::diff_files(&path, &proof.base, &proof.commit).await?;
        pow::require_head(&path, &proof.commit).await?;
        if !self.still(&session) {
            return Err("舰艇授权已变更".into());
        }
        let commit = proof.commit;
        if prepare {
            if !session.kernel_card(&help) {
                return Err("独立智力中枢在回交时验证证据".into());
            }
            let pod = session.client.pod(Some(&help.project_id)).await?;
            let refname = format!("refs/heads/{}", help.branch);
            if !pod["branches"].as_array().is_some_and(|refs| {
                refs.iter()
                    .any(|entry| entry["ref"] == refname && entry["head_sha"] == commit)
            }) {
                return Err(format!("请先把已验真的提交发布到任务分支 {}", help.branch));
            }
            if !self.still(&session) {
                return Err("舰艇授权已变更".into());
            }
            session
                .client
                .pod_evidence(
                    &help.project_id,
                    &PodEvidence::Handback {
                        work_id: help.work_id.clone(),
                        head_sha: commit,
                    },
                )
                .await?;
            return Ok(());
        }
        session
            .client
            .submit_pow_confirmed(
                &help,
                &HelpProof {
                    base_sha: proof.base,
                    head_sha: commit.clone(),
                    test_exit_code: 0,
                    diff_stat,
                    review: "pass".into(), // The server verifies independent evidence before posting the receipt.
                    summary: "本机预设测试通过".into(),
                },
                confirm_guard,
            )
            .await?;
        if let Some(saved) = self.launched.lock().get_mut(&help.work_id) {
            saved.returned = Some(commit);
        }
        Ok(())
    }

    pub async fn read_catalog(
        &self,
        kind: Catalog,
        project: &str,
        query: &str,
    ) -> Result<Value, String> {
        self.read_catalog_confirmed(kind, project, query, false)
            .await
    }

    pub async fn read_catalog_confirmed(
        &self,
        kind: Catalog,
        project: &str,
        query: &str,
        confirm_guard: bool,
    ) -> Result<Value, String> {
        let session = self.authorized_session(project)?;
        session
            .client
            .catalog_confirmed(kind, project, query, confirm_guard)
            .await
    }

    pub async fn recall(
        &self,
        project: &str,
        id: &str,
        offset: usize,
        limit: usize,
    ) -> Result<Value, String> {
        self.recall_confirmed(project, id, offset, limit, false)
            .await
    }

    pub async fn recall_confirmed(
        &self,
        project: &str,
        id: &str,
        offset: usize,
        limit: usize,
        confirm_guard: bool,
    ) -> Result<Value, String> {
        let session = self.authorized_session(project)?;
        session
            .client
            .recall_confirmed(project, id, offset, limit, confirm_guard)
            .await
    }

    pub async fn handover_list(&self, project: &str) -> Result<Value, String> {
        let session = self.authorized_session(project)?;
        session.client.handover_list(project).await
    }

    pub async fn handover_get(&self, project: &str, work_id: &str) -> Result<Value, String> {
        let session = self.authorized_session(project)?;
        session.client.handover_get(project, work_id).await
    }

    pub async fn handover_create(
        &self,
        project: &str,
        request: &HandoverCreate,
    ) -> Result<Value, String> {
        self.handover_create_confirmed(project, request, false)
            .await
    }

    pub async fn handover_create_confirmed(
        &self,
        project: &str,
        request: &HandoverCreate,
        confirm_guard: bool,
    ) -> Result<Value, String> {
        let session = self.authorized_session(project)?;
        session
            .client
            .handover_create_confirmed(project, request, confirm_guard)
            .await
    }

    pub async fn handover_annotate(
        &self,
        project: &str,
        work_id: &str,
        annotation: &HandoverAnnotation,
    ) -> Result<Value, String> {
        self.handover_annotate_confirmed(project, work_id, annotation, false)
            .await
    }

    pub async fn handover_annotate_confirmed(
        &self,
        project: &str,
        work_id: &str,
        annotation: &HandoverAnnotation,
        confirm_guard: bool,
    ) -> Result<Value, String> {
        let session = self.authorized_session(project)?;
        session
            .client
            .handover_annotate_confirmed(project, work_id, annotation, confirm_guard)
            .await
    }

    pub async fn handover_decide(
        &self,
        project: &str,
        work_id: &str,
        decisions: &[HandoverDecision],
    ) -> Result<Value, String> {
        self.handover_decide_confirmed(project, work_id, decisions, false)
            .await
    }

    pub async fn handover_decide_confirmed(
        &self,
        project: &str,
        work_id: &str,
        decisions: &[HandoverDecision],
        confirm_guard: bool,
    ) -> Result<Value, String> {
        let session = self.authorized_session(project)?;
        session
            .client
            .handover_decide_confirmed(project, work_id, decisions, confirm_guard)
            .await
    }

    pub async fn handover_finalize(&self, project: &str, work_id: &str) -> Result<Value, String> {
        self.handover_finalize_confirmed(project, work_id, false)
            .await
    }

    pub async fn handover_finalize_confirmed(
        &self,
        project: &str,
        work_id: &str,
        confirm_guard: bool,
    ) -> Result<Value, String> {
        let session = self.authorized_session(project)?;
        session
            .client
            .handover_finalize_confirmed(project, work_id, confirm_guard)
            .await
    }

    pub async fn calls_timeline(
        &self,
        project: &str,
        work_id: Option<&str>,
        limit: Option<usize>,
    ) -> Result<Value, String> {
        let session = self.authorized_session(project)?;
        session.client.calls_timeline(project, work_id, limit).await
    }

    pub async fn report_call_audit(
        &self,
        project: &str,
        event: &CallAuditReport,
    ) -> Result<Value, String> {
        let session = self.authorized_session(project)?;
        session.client.report_call_audit(project, event).await
    }

    fn authorized_session(&self, project: &str) -> Result<Arc<Session>, String> {
        let session = self.session()?;
        if !session.projects.contains_key(project) {
            return Err("该项目未登记在本机舰艇授权中".into());
        }
        let inbox = session.inbox.lock();
        if inbox.auth_expired {
            return Err("设备令牌已失效或撤销，请重新签发令牌后重连舰艇".into());
        }
        if inbox.revoked_projects.contains(project) {
            return Err("该项目授权已变更，请更新入舰配置".into());
        }
        drop(inbox);
        Ok(session)
    }

    pub fn health(&self) -> HealthView {
        let mut status = HealthStatus::default();
        if let Ok(session) = self.session() {
            let mut current = session.health.lock();
            if current.preview.is_none() || !current.enabled {
                current.preview = Some(HealthSummary::collect());
            }
            status = current.clone();
        }
        HealthView {
            preview: status
                .preview
                .clone()
                .unwrap_or_else(HealthSummary::collect),
            status,
            local: LocalVitals::collect(),
        }
    }

    pub async fn set_health(&self, enabled: bool) -> Result<(), String> {
        let session = self.session()?;
        let _guard = session.health_request.lock().await;
        if !self.still(&session) {
            return Err("舰艇连接已撤回".into());
        }
        {
            let mut state = session.health.lock();
            state.enabled = enabled;
            state.error = None;
        }
        let next = VesselConfig {
            health: Some(enabled),
            ..self.config.lock().clone()
        };
        self.save_config(next)?;
        if enabled {
            session.send_health(true).await?;
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn use_health_fixture(&self, preview: HealthSummary) {
        self.session().unwrap().health.lock().preview = Some(preview);
    }

    #[cfg(test)]
    pub(crate) async fn periodic_health_tick(&self) {
        self.session().unwrap().report_health(false).await.unwrap();
    }
}

impl Drop for Vessel {
    fn drop(&mut self) {
        self.stop_runtime();
    }
}

impl Inbox {
    // 仅暂时断线保留已确认过的本机会话。首次连接、撤权和令牌过期不能走这条路径。
    fn interrupt(&mut self, project: &str) -> bool {
        if !self.online.remove(project) { return false; }
        self.interrupted.insert(project.into());
        true
    }
}

impl Session {
    fn kernel_card(&self, help: &Help) -> bool {
        help.task != Some(false)
            && self.client.embedded_intel()
            && help.branch == format!("handback/{}/{}", help.to_member, help.work_id)
    }

    fn has_authorized_project(&self, help: &Help) -> bool {
        self.projects
            .get(&help.project_id)
            .is_some_and(|(repo, _)| {
                help.repo == *repo && help.to_member == self.member && help.validate()
            })
    }

    fn authorized_project(&self, help: &Help) -> Option<&PathBuf> {
        let (repo, path) = self.projects.get(&help.project_id)?;
        (help.repo == *repo && help.to_member == self.member && help.validate())
            .then_some(path.as_ref())
            .flatten()
    }

    fn check_offer(&self, expected: &Help) -> Result<(), String> {
        if self.has_authorized_project(expected)
            && self
                .inbox
                .lock()
                .help
                .get(&(expected.project_id.clone(), expected.work_id.clone()))
                == Some(expected)
        {
            Ok(())
        } else {
            Err("舰艇金卡已变化或离开授权，请重新查看并确认".into())
        }
    }

    fn save_cards(&self, project: &str, cards: Vec<HelpCard>) -> bool {
        let mut inbox = self.inbox.lock();
        if inbox.auth_expired || inbox.revoked_projects.contains(project) { return false; }
        let accepted = inbox.accepted.clone();
        inbox.accepted.retain(|(id, _)| id != project);
        let mut previous = std::mem::take(&mut inbox.help);
        let mut changed = false;
        for card in cards
            .into_iter()
            .filter(|card| card.status != CardState::Returned)
        {
            let help = card.help;
            if help.project_id != project || !self.has_authorized_project(&help) {
                continue;
            }
            let key = (help.project_id.clone(), help.work_id.clone());
            if card.status == CardState::Accepted { inbox.accepted.insert(key.clone()); }
            changed |= previous.remove(&key).as_ref() != Some(&help);
            inbox.help.insert(key, help);
        }
        changed |= previous.keys().any(|(id, _)| id == project);
        inbox
            .help
            .extend(previous.into_iter().filter(|((id, _), _)| id != project));
        changed || accepted != inbox.accepted
    }

    fn mark_project_revoked(&self, project: &str) {
        let mut inbox = self.inbox.lock();
        inbox.help.retain(|(id, _), _| id != project);
        inbox.accepted.retain(|(id, _)| id != project);
        inbox.team.remove(project);
        inbox.sources.remove(project);
        inbox.dirty.remove(project);
        inbox.partial.remove(project);
        inbox.online.remove(project);
        inbox.interrupted.remove(project);
        inbox.revoked_projects.insert(project.to_owned());
    }

    fn mark_auth_expired(&self) {
        let _ = self.auth_expired_tx.send(true);
        let mut inbox = self.inbox.lock();
        inbox.online.clear();
        inbox.interrupted.clear();
        inbox.help.clear();
        inbox.accepted.clear();
        inbox.cleanup.clear();
        inbox.alerts.clear();
        inbox.team.clear();
        inbox.radar.clear();
        inbox.auth_expired = true;
    }

    /// 风向（第 5 步）：连上取一次，之后每小时一次；取不到留着上次的，10 分钟后再试。
    async fn radar_loop(&self, notify: &(dyn Fn(bool) + Send + Sync)) {
        loop {
            if *self.auth_expired_tx.borrow() {
                return;
            }
            let wait = match self.client.radar_digest(3).await {
                Ok(items) => {
                    let changed = {
                        let mut inbox = self.inbox.lock();
                        let changed = inbox.radar != items;
                        inbox.radar = items;
                        changed
                    };
                    if changed {
                        notify(false);
                    }
                    3600
                }
                Err(_) => 600,
            };
            tokio::time::sleep(Duration::from_secs(wait)).await;
        }
    }

    /// 取一个项目的看板和任务板（第 4 步），只留和你有关的：你出的、给你的、等验收的。
    /// 返回有没有变。任务板要成员令牌；没有就只看看板，写明原因。
    async fn refresh_team(&self, project: &str) -> bool {
        let board = self.client.board_pages(project).await;
        if matches!(board, Err(LinkError::Unauthorized(_))) {
            self.mark_auth_expired();
            return true;
        }
        if matches!(board, Err(LinkError::Forbidden(_))) {
            self.mark_project_revoked(project);
            return true;
        }
        let pod = if self.client.has_member_token() {
            Some(self.client.task_pages(project).await)
        } else {
            None
        };
        if *self.auth_expired_tx.borrow() {
            return false;
        }
        let mut inbox = self.inbox.lock();
        if inbox.auth_expired || inbox.revoked_projects.contains(project) { return false; }
        let previous = inbox.team.get(project).cloned();
        let mut team = previous.clone().unwrap_or_else(|| Team {
            project: project.to_owned(),
            ..Team::default()
        });
        team.note = None;
        let complete = matches!(&board, Ok((_, true))) && matches!(&pod, Some(Ok((_, true))));
        let available = board.is_ok() && !matches!(pod, Some(Err(_)));
        match board {
            Ok((cards, _)) => {
                team.board = cards
                    .into_iter()
                    .filter(|card| {
                        card.from_member == self.member
                            || card.card.help.to_member == self.member
                            || card.stage == "verify"
                    })
                    .map(|card| team::TeamCard {
                        help: card.card.help,
                        from_member: card.from_member,
                        stage: card.stage,
                        progress: card.progress,
                        review: card.review,
                    })
                    .collect();
            }
            Err(error) => team.note = Some(format!("看板这次没取到：{}", error.message())),
        }
        match pod {
            Some(Ok((pod, _))) => {
                team.access = pod
                    .pointer("/project/access")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let kept: BTreeSet<String> = team.board.iter().map(|card| card.help.work_id.clone()).collect();
                team.tasks = wire::board_tasks(&pod)
                    .into_iter()
                    .filter(|task| kept.contains(&task.work_id))
                    .collect();
            }
            Some(Err(error)) => {
                if matches!(error, LinkError::Unauthorized(_) | LinkError::Forbidden(_)) {
                    team.tasks.clear();
                    team.access.clear();
                }
                team.note.get_or_insert(format!("任务板这次没取到：{}", error.message()));
            }
            None => {
                team.tasks.clear();
                team.note = Some("要成员令牌（bm_）才看得到审查和合并".into());
            }
        }
        let coverage_changed = inbox.record_source(project, available, complete, team.note.clone());
        let changed = coverage_changed || previous.as_ref() != Some(&team);
        inbox.team.insert(project.to_owned(), team);
        changed
    }

    fn team_asks(&self) -> BTreeSet<String> {
        let teams: Vec<Team> = self.inbox.lock().team.values().cloned().collect();
        team::asks(&teams, &self.member).iter().map(TeamAsk::key).collect()
    }

    /// 同项目的连续事件合并成一次刷新。每五分钟做一次完整核对。
    async fn team_loop(&self, notify: &(dyn Fn(bool) + Send + Sync)) {
        let period = Duration::from_secs(300);
        let mut next = tokio::time::Instant::now() + period;
        loop {
            if *self.auth_expired_tx.borrow() { return; }
            let all = tokio::select! {
                _ = self.team_now.notified() => {
                    tokio::time::sleep(Duration::from_millis(120)).await;
                    false
                }
                _ = tokio::time::sleep_until(next) => { next += period; true }
            };
            let pending = self.take_projects(all);
            let before = self.team_asks();
            for project in pending {
                if self.refresh_team(&project).await {
                    notify(self.team_asks().difference(&before).next().is_some());
                }
            }
        }
    }

    /// 连上就取一次设备告警，之后每 5 分钟一次；有新的一条就提醒你。取不到时留着上次的，说明原因。
    /// 不按分钟取：盘不会一分钟就满，离线要一刻钟才算；舰艇每次都给成员记一行「看过」的审计，取得太勤会把审计记满。
    async fn alerts_loop(&self, notify: &(dyn Fn(bool) + Send + Sync)) {
        loop {
            if *self.auth_expired_tx.borrow() {
                return;
            }
            let fetched = self.client.device_alerts().await;
            if *self.auth_expired_tx.borrow() {
                return;
            }
            let (changed, fresh) = {
                let mut inbox = self.inbox.lock();
                match fetched {
                    Ok(alerts) => {
                        let fresh = alerts
                            .iter()
                            .any(|alert| !inbox.alerts.iter().any(|known| known.id == alert.id));
                        let changed = inbox.alerts != alerts || inbox.alerts_error.is_some();
                        inbox.alerts = alerts;
                        inbox.alerts_error = None;
                        (changed, fresh)
                    }
                    Err(error) => {
                        let note = alerts_note(&error);
                        let changed = inbox.alerts_error.as_deref() != Some(note);
                        inbox.alerts_error = Some(note.into());
                        (changed, false)
                    }
                }
            };
            if changed {
                notify(fresh);
            }
            tokio::time::sleep(Duration::from_secs(300)).await;
        }
    }

    async fn run(
        self: Arc<Self>,
        cleaner: Arc<Cleaner>,
        notify: Arc<dyn Fn(bool) + Send + Sync>,
    ) {
        let mut stop = self.auth_expired_tx.subscribe();
        let mut workers = JoinSet::new();
        if self.client.has_failover() {
            let client = self.client.clone();
            workers.spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    client.refresh_failover().await;
                }
            });
        }
        for project in self.projects.keys() {
            let project = project.to_owned();
            let session = self.clone();
            let notify = notify.clone();
            workers.spawn(async move { session.project_loop(&project, &*notify).await });
        }
        let reporter = self.clone();
        workers.spawn(async move {
            // 连上就报一次，舰艇的「设备」页马上有这台；之后每分钟一次。关着时什么都不发。
            loop {
                if *reporter.auth_expired_tx.borrow() {
                    return;
                }
                let _ = reporter.report_health(false).await;
                tokio::time::sleep(Duration::from_secs(60)).await;
            }
        });
        if self.client.has_member_token() {
            let watcher = self.clone();
            let notify = notify.clone();
            workers.spawn(async move { watcher.alerts_loop(&*notify).await });
        }
        let team = self.clone();
        let notify_team = notify.clone();
        workers.spawn(async move { team.team_loop(&*notify_team).await });
        let radar = self.clone();
        let notify_radar = notify.clone();
        workers.spawn(async move { radar.radar_loop(&*notify_radar).await });
        loop {
            if *stop.borrow() {
                workers.abort_all();
                return;
            }
            let clean_tick = async {
                if let Ok(_guard) = self.clean_ops.try_lock() {
                    let _ = self.clean.flush(&cleaner).await;
                    let cards = self.clean.cards(&cleaner).await.unwrap_or_default();
                    if !*self.auth_expired_tx.borrow() {
                        self.inbox.lock().cleanup = cards
                            .into_iter()
                            .map(|card| (card.offer.id.clone(), card))
                            .collect();
                    }
                }
            };
            tokio::select! {
                biased;
                _ = stop.wait_for(|&expired| expired) => {
                    workers.abort_all();
                    return;
                }
                _ = clean_tick => {}
            }
            tokio::select! {
                biased;
                _ = stop.wait_for(|&expired| expired) => {
                    workers.abort_all();
                    return;
                }
                _ = tokio::time::sleep(Duration::from_secs(5)) => {}
            }
        }
    }

    async fn project_loop(&self, project: &str, notify: &(dyn Fn(bool) + Send + Sync)) {
        let mut cursor = LinkCursor::default();
        loop {
            if *self.auth_expired_tx.borrow() {
                return;
            }
            match self.client.help_pages(project).await {
                Ok((cards, complete)) => {
                    if *self.auth_expired_tx.borrow() {
                        return;
                    }
                    let became_online = self.mark_online(project, complete);
                    let new_cards = self.save_cards(project, cards);
                    if new_cards || became_online {
                        notify(new_cards);
                    }
                    // 卡有动静（交回、审查、进展）：看板和任务板也马上再取一次。
                    self.schedule(project);
                }
                Err(LinkError::Forbidden(_)) => {
                    self.mark_project_revoked(project);
                    notify(false);
                    return;
                }
                Err(LinkError::Unauthorized(_)) => {
                    self.mark_auth_expired();
                    notify(false);
                    return;
                }
                Err(LinkError::Other(_)) => {
                    if self.inbox.lock().interrupt(project) {
                        notify(false);
                    }
                }
            }
            let stream = self
                .client
                .stream_with_status(project, cursor.after(), |batch| {
                    !cursor
                        .consume(batch)
                        .iter()
                        .any(wire::LinkEvent::refreshes_help)
                })
                .await;
            match stream {
                Ok(()) => {}
                Err(LinkError::Forbidden(_)) => {
                    self.mark_project_revoked(project);
                    notify(false);
                    return;
                }
                Err(LinkError::Unauthorized(_)) => {
                    self.mark_auth_expired();
                    notify(false);
                    return;
                }
                Err(LinkError::Other(_)) => {
                    match self.client.poll_with_status(project, cursor.after(), 25).await {
                        Ok(batch) => {
                            cursor.consume(&batch);
                        }
                        Err(LinkError::Forbidden(_)) => {
                            self.mark_project_revoked(project);
                            notify(false);
                            return;
                        }
                        Err(LinkError::Unauthorized(_)) => {
                            self.mark_auth_expired();
                            notify(false);
                            return;
                        }
                        Err(LinkError::Other(_)) => {
                            if self.inbox.lock().interrupt(project) {
                                notify(false);
                            }
                            tokio::time::sleep(Duration::from_secs(2)).await;
                        }
                    }
                }
            }
        }
    }

    async fn report_health(&self, use_preview: bool) -> Result<(), String> {
        let _guard = self.health_request.lock().await;
        self.send_health(use_preview).await
    }

    async fn send_health(&self, use_preview: bool) -> Result<(), String> {
        let preview = {
            let mut status = self.health.lock();
            if !status.enabled {
                return Ok(());
            }
            if !use_preview || status.preview.is_none() {
                status.preview = Some(HealthSummary::collect());
            }
            status.preview.clone().expect("health sample initialized")
        };
        let result = self.client.report_health(&preview).await;
        let mut status = self.health.lock();
        if status.enabled {
            status.error = result.as_ref().err().cloned();
        }
        result
    }
}

async fn fetch_base(repo: &Path, branch: &str) -> Result<String, String> {
    if !wire::branch(branch) {
        return Err("舰艇参考分支无效".into());
    }
    let full = format!("refs/heads/{branch}");
    let (status, _) = capture(
        git::command(repo)
            .env("GIT_ALLOW_PROTOCOL", "ssh:https:file")
            .args([
                "fetch",
                "--quiet",
                "--no-tags",
                "--no-recurse-submodules",
                "origin",
                &full,
            ]),
        Duration::from_secs(60),
        16_384,
    )
    .await
    .map_err(|_| "未能拉取已授权项目的参考分支")?;
    if !status.success() {
        return Err("未能从本机项目 origin 拉取舰艇分支".into());
    }
    git::resolve(repo, "FETCH_HEAD").await
}

/// 收不到设备告警时给你看的一句话。
fn alerts_note(error: &ReplyError) -> &'static str {
    match error {
        ReplyError::Status(status) if matches!(status.as_u16(), 401 | 403) => {
            "成员令牌失效了，收不到设备告警"
        }
        ReplyError::Transport => "连不上舰艇，设备告警是上次取到的",
        _ => "舰艇这次没给设备告警",
    }
}

fn web_url(endpoint: &str, project: Option<&str>) -> String {
    let mut url = format!("{}/vessel.html", endpoint.trim_end_matches('/'));
    if let Some(project) = project {
        url.push_str("#pod?project=");
        url.push_str(project);
    }
    url
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_isolated_bridge_never_reads_the_users_join_files() {
        let dir = tempfile::tempdir().unwrap();
        let isolated = Vessel::open_isolated(dir.path());
        assert!(!isolated.reads_user_config());
        let explicit = ["BRIDGE_VESSEL_JOIN_FILE", "BRIDGE_VESSEL_TOKEN_FILE", "BRIDGE_VESSEL_STATE"]
            .iter()
            .any(|name| std::env::var_os(name).is_some());
        if !explicit {
            // 这台的用户配置目录里有没有入舰文件都一样：测试版不读。
            assert!(isolated.load_auto_connect_request().is_none());
            assert!(discover_local_join_bundle(false).is_none());
        }
        assert!(Vessel::open(dir.path()).reads_user_config());
    }

    #[test]
    fn the_web_page_is_the_pod_on_the_vessel_origin() {
        assert_eq!(web_url("vessel.test:8790/", None), "vessel.test:8790/vessel.html");
        assert_eq!(
            web_url("vessel.test", Some("alpha")),
            "vessel.test/vessel.html#pod?project=alpha"
        );
    }

    fn help() -> Help {
        Help {
            task: None,
            project_id: "alpha".into(),
            work_id: "wk-20261201-2100-1234".into(),
            repo: "team/project".into(),
            branch: "main".into(),
            goal: "public goal".into(),
            prompt: "check".into(),
            criteria: vec!["pass".into()],
            to_member: "owner".into(),
        }
    }

    #[tokio::test]
    async fn enforces_project_and_member_and_rejects_replaced_confirmation() {
        use axum::{Json, Router, routing::get};
        let tcp = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let client = VesselClient::new(
            &format!("http://{}", tcp.local_addr().unwrap()),
            "bvl_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".into(),
        )
        .unwrap();
        let server = tokio::spawn(async move {
            let app = Router::new().route("/api/vessel/link/whoami", get(|| async {
                Json(serde_json::json!({"ok":true,"who":"node","member":"owner","device":"desk"}))
            }));
            axum::serve(tcp, app).await.unwrap()
        });
        let session = Session {
            endpoint: String::new(),
            member: "owner".into(),
            launch_binding: "0".repeat(64),
            clean: CleanLink::new(client.clone(), client.whoami().await.unwrap(), None).unwrap(),
            client,
            projects: BTreeMap::from([(
                "alpha".into(),
                ("team/project".into(), Some(PathBuf::from("fixture"))),
            )]),
            inbox: Default::default(),
            team_now: Default::default(),
            clean_ops: Default::default(),
            health: Default::default(),
            health_request: Default::default(),
            auth_expired_tx: watch::channel(false).0,
        };
        let offered = |help| HelpCard {
            help,
            status: CardState::Offered,
        };
        let valid = help();
        assert!(!session.save_cards(
            "alpha",
            vec![
                offered(Help {
                    to_member: "other".into(),
                    ..valid.clone()
                }),
                offered(Help {
                    repo: "team/outside".into(),
                    ..valid.clone()
                }),
                offered(Help {
                    project_id: "beta".into(),
                    ..valid.clone()
                }),
            ]
        ));
        assert!(session.check_offer(&valid).is_err());
        assert!(session.save_cards("alpha", vec![offered(valid.clone())]));
        assert!(session.check_offer(&valid).is_ok());
        let revised = Help {
            prompt: "updated confirmation".into(),
            ..valid.clone()
        };
        assert!(session.save_cards("alpha", vec![offered(revised.clone())]));
        assert!(session.check_offer(&valid).is_err());
        assert!(session.check_offer(&revised).is_ok());
        server.abort();
    }

    #[tokio::test]
    async fn project_loop_stops_single_project_on_403_and_whole_session_on_401() {
        use axum::{Json, Router, http::StatusCode, response::IntoResponse, routing::get};
        use std::sync::atomic::AtomicUsize;

        let alpha_hits = Arc::new(AtomicUsize::new(0));
        let beta_hits = Arc::new(AtomicUsize::new(0));
        let force_401 = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let a_hits = alpha_hits.clone();
        let b_hits = beta_hits.clone();
        let f401_help = force_401.clone();
        let f401_sse = force_401.clone();

        let tcp = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let endpoint = format!("http://{}", tcp.local_addr().unwrap());
        let app = Router::new()
            .route(
                "/api/vessel/link/whoami",
                get(|| async {
                    Json(serde_json::json!({"ok":true,"who":"node","member":"owner","device":"desk"}))
                }),
            )
            .route(
                "/v1/projects/alpha/help",
                get(move || {
                    let hits = a_hits.clone();
                    let expired = f401_help.clone();
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        if expired.load(Ordering::SeqCst) {
                            StatusCode::UNAUTHORIZED.into_response()
                        } else {
                            Json(serde_json::json!([])).into_response()
                        }
                    }
                }),
            )
            .route(
                "/v1/projects/alpha/link/events",
                get(move || {
                    let expired = f401_sse.clone();
                    async move {
                        if expired.load(Ordering::SeqCst) {
                            StatusCode::UNAUTHORIZED.into_response()
                        } else {
                            // Keep SSE open briefly then close so loop can observe 401 flip when triggered.
                            tokio::time::sleep(Duration::from_millis(80)).await;
                            StatusCode::SERVICE_UNAVAILABLE.into_response()
                        }
                    }
                }),
            )
            .route(
                "/v1/projects/alpha/link",
                get(|| async { Json(serde_json::json!([])) }),
            )
            .route(
                "/v1/projects/beta/help",
                get(move || {
                    let hits = b_hits.clone();
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        StatusCode::FORBIDDEN
                    }
                }),
            );
        let server = tokio::spawn(async move { axum::serve(tcp, app).await.unwrap() });

        let temp = tempfile::tempdir().unwrap();
        let cleaner = Arc::new(Cleaner::open(temp.path().join("clean")).unwrap());
        let client = VesselClient::new(&endpoint, format!("bvl_{}", "A".repeat(43))).unwrap();
        let who = client.whoami().await.unwrap();
        let (auth_expired_tx, _) = watch::channel(false);
        let session = Arc::new(Session {
            endpoint: endpoint.clone(),
            member: who.member.clone(),
            launch_binding: client.help_binding(&who),
            clean: CleanLink::new(client.clone(), who, None).unwrap(),
            client,
            projects: BTreeMap::from([
                (
                    "alpha".into(),
                    ("team/alpha".into(), Some(temp.path().to_owned())),
                ),
                (
                    "beta".into(),
                    ("team/beta".into(), Some(temp.path().to_owned())),
                ),
            ]),
            clean_ops: Default::default(),
            health: Default::default(),
            health_request: Default::default(),
            inbox: Default::default(),
            team_now: Default::default(),
            auth_expired_tx,
        });
        let vessel = Vessel::default();
        let runner = session.clone();
        let task = tokio::spawn(async move { runner.run(cleaner, Arc::new(|_| {})).await });
        *vessel.runtime.lock() = Some((session, task));

        // 1) Wait until alpha is online and beta is marked revoked (403).
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            let v = vessel.view();
            if v.connected && v.revoked_projects == vec!["beta".to_owned()] {
                assert_eq!(v.projects, vec!["alpha".to_owned()]);
                assert!(!v.auth_expired);
                assert!(v.notice.as_deref().is_some_and(|n| n.contains("beta")));
                break;
            }
            assert!(tokio::time::Instant::now() < deadline, "timed out waiting for 403 revocation state");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // beta must never be polled again after its single 403.
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(beta_hits.load(Ordering::SeqCst), 1);
        assert!(vessel.authorized_session("beta").is_err());
        assert!(vessel.authorized_session("alpha").is_ok());

        // 2) Trigger 401 on alpha -> entire session stops polling and marks auth_expired.
        force_401.store(true, Ordering::SeqCst);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            let v = vessel.view();
            if v.auth_expired {
                assert!(!v.connected);
                assert!(v.projects.is_empty());
                assert!(v.notice.as_deref().is_some_and(|n| n.contains("令牌")));
                break;
            }
            assert!(tokio::time::Instant::now() < deadline, "timed out waiting for 401 stop");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let stopped_alpha = alpha_hits.load(Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(250)).await;
        assert_eq!(alpha_hits.load(Ordering::SeqCst), stopped_alpha);
        assert_eq!(beta_hits.load(Ordering::SeqCst), 1);

        vessel.disconnect();
        server.abort();
    }
}
