mod launch;

#[cfg(test)]
mod join_tests;

use crate::{
    brain,
    desk::{CageRequest, Desk, TestView, desktop_model_url, read_config},
    egress::Egress,
    git,
    health::{HealthSummary, LocalVitals},
    local_clean::{CleanCard, CleanLink, Cleaner, Offer, Preview, Receipt, Settings},
    orca::{Partner, WorkRequest, Worktree},
    pow::{self, Suite},
    process::capture,
    vessel_client::{
        self as wire, CallAuditReport, CardState, Catalog, HandoverAnnotation, HandoverCreate,
        HandoverDecision, Help, HelpCard, HelpProof, LinkCursor, PodEvidence, VesselClient,
    },
};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::task::{JoinHandle, JoinSet};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Connect {
    pub endpoint: String,
    pub intel_endpoint: Option<String>,
    pub token: String,
    pub member_token: Option<String>,
    pub clean_signing_key: Option<String>,
    pub projects: Vec<Project>,
    #[serde(default)]
    pub local_llm_url: Option<String>,
    #[serde(default)]
    pub local_llm_model: Option<String>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    pub project_id: String,
    pub repo: String,
    pub path: PathBuf,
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

pub fn parse_join_bundle(raw: &str) -> Result<JoinBundle, String> {
    if raw.len() > 65_536 {
        return Err("入舰配置包太大".into());
    }
    let bundle: JoinBundle = serde_json::from_str(raw).map_err(|_| "入舰配置包字段无效或未知")?;
    if bundle.schema != "bridge-vessel-join-v1" {
        return Err("不支持的入舰配置包版本".into());
    }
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
    if bundle.projects.len() > 16 {
        return Err("最多登记 16 个公开项目".into());
    }
    let mut ids = BTreeSet::new();
    for project in &bundle.projects {
        wire::project_id(&project.project_id)?;
        if !wire::repo_id(&project.repo) || !ids.insert(&project.project_id) {
            return Err("舰艇项目授权无效或重复".into());
        }
    }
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
    connected: bool,
    configured: bool,
    projects: Vec<String>,
    help: Vec<Help>,
    cleanup: Vec<Offer>,
    pub local_llm_url: Option<String>,
    pub local_llm_model: Option<String>,
}

#[derive(Default)]
struct Inbox {
    online: BTreeSet<String>,
    help: BTreeMap<(String, String), Help>,
    cleanup: BTreeMap<String, CleanCard>,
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
    client: VesselClient,
    member: String,
    launch_binding: String,
    clean: CleanLink,
    clean_ops: tokio::sync::Mutex<()>,
    health: Mutex<HealthStatus>,
    health_request: tokio::sync::Mutex<()>,
    projects: BTreeMap<String, (String, PathBuf)>,
    inbox: Mutex<Inbox>,
}

#[derive(Default)]
pub struct Vessel {
    runtime: Mutex<Option<(Arc<Session>, JoinHandle<()>)>>,
    accepting: tokio::sync::Mutex<()>,
    launched: Mutex<BTreeMap<String, LocalApproval>>,
    config_dir: Option<PathBuf>,
    config: Mutex<VesselConfig>,
}

const VESSEL_CONFIG: &str = "vessel-config.json";

#[derive(Default, Deserialize, Serialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
struct VesselConfig {
    endpoint: Option<String>,
    local_llm_url: Option<String>,
    local_llm_model: Option<String>,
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
        let mut vessel = Self::default();
        vessel.config_dir = Some(dir.to_owned());
        *vessel.config.get_mut() = read_config(dir, VESSEL_CONFIG).unwrap_or_default();
        vessel
    }

    pub fn local_llm_url(&self) -> Option<String> {
        self.config.lock().local_llm_url.clone()
    }

    pub fn local_llm_model(&self) -> Option<String> {
        self.config.lock().local_llm_model.clone()
    }

    pub async fn connect(
        &self,
        input: Connect,
        cleaner: Arc<Cleaner>,
        notify: impl Fn() + Send + Sync + 'static,
    ) -> Result<(), String> {
        let _serial = self.accepting.lock().await;
        if input.projects.len() > 16 {
            return Err("最多登记 16 个公开项目".into());
        }
        let mut model = match input.local_llm_url.as_deref() {
            Some(raw) => {
                let parsed = brain::parse_model_url(raw)?;
                if !wire::portable_bundle_url(raw, &parsed) {
                    return Err("本地模型地址不得包含查询、片段或凭证".into());
                }
                Some(parsed)
            }
            None => None,
        };
        let mut model_name = input
            .local_llm_model
            .as_deref()
            .map(brain::parse_model_name)
            .transpose()?;
        let endpoint = wire::origin(&input.endpoint)?.to_string();
        let client = VesselClient::with_intel(
            &input.endpoint,
            input.intel_endpoint.as_deref(),
            input.token,
            input.member_token,
        )?;
        let who = client.whoami().await?;
        let mut projects = BTreeMap::new();
        for project in input.projects {
            wire::project_id(&project.project_id)?;
            if !wire::repo_id(&project.repo) || projects.contains_key(&project.project_id) {
                return Err("舰艇项目授权无效或重复".into());
            }
            let root = git::project_root(&project.path).await?;
            projects.insert(project.project_id, (project.repo, root));
        }
        let member = who.member.clone();
        let launch_binding = client.help_binding(&who);
        let clean = CleanLink::new(client.clone(), who, input.clean_signing_key.as_deref())?;
        if model.is_none() {
            let config = self.config.lock();
            if config.endpoint.as_deref() == Some(endpoint.as_str()) {
                model = config
                    .local_llm_url
                    .as_deref()
                    .and_then(|url| brain::parse_model_url(url).ok());
                if model_name.is_none() {
                    model_name = config
                        .local_llm_model
                        .as_deref()
                        .and_then(|name| brain::parse_model_name(name).ok());
                }
            }
        }
        if model.is_none()
            && self
                .config_dir
                .as_deref()
                .and_then(desktop_model_url)
                .is_none()
        {
            if let Ok((advertised_url, advertised_name)) = client.advertised_model().await {
                model = advertised_url;
                if model_name.is_none() {
                    model_name = advertised_name;
                }
            }
        }
        self.save_config(VesselConfig {
            endpoint: Some(endpoint),
            local_llm_url: model.map(|url| url.to_string()),
            local_llm_model: model_name,
        })?;
        let session = Arc::new(Session {
            member,
            launch_binding,
            clean,
            client,
            projects,
            clean_ops: Default::default(),
            health: Default::default(),
            health_request: Default::default(),
            inbox: Mutex::default(),
        });
        let worker = session.clone();
        let mut runtime = self.runtime.lock();
        if let Some((_, previous)) = runtime.take() {
            previous.abort();
        }
        let task = tokio::spawn(async move { worker.run(cleaner, Arc::new(notify)).await });
        *runtime = Some((session, task));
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

    pub fn disconnect(&self) {
        if let Some((_, task)) = self.runtime.lock().take() {
            task.abort();
        }
        let _ = self.save_config(VesselConfig::default());
    }

    pub fn view(&self) -> View {
        let local_llm_url = self.local_llm_url();
        let local_llm_model = self.local_llm_model();
        let Ok(session) = self.session() else {
            return View {
                local_llm_url,
                local_llm_model,
                ..View::default()
            };
        };
        let approved = self.launched.lock();
        let inbox = session.inbox.lock();
        View {
            connected: session.projects.is_empty() || !inbox.online.is_empty(),
            configured: true,
            projects: session.projects.keys().cloned().collect(),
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

    pub async fn accept(
        &self,
        desk: &Desk,
        help: &Help,
        runner: HelpRunner,
        suite: Suite,
    ) -> Result<HelpLaunch, String> {
        let _serial = self
            .accepting
            .try_lock()
            .map_err(|_| "另一张金卡正在接单")?;
        let session = self.session()?;
        session.check_offer(help)?;
        let repo =
            git::project_root(session.authorized_project(help).ok_or("该项目未授权")?).await?;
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
        session.client.accept(help).await?;
        if !self.still(&session) {
            return Err("舰艇连接已撤回，工作树未启动".into());
        }
        session.client.launch(help, claim.key()).await?;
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
            .submit_pow(
                &help,
                &HelpProof {
                    base_sha: proof.base,
                    head_sha: commit.clone(),
                    test_exit_code: 0,
                    diff_stat,
                    review: "pass".into(), // The server verifies independent evidence before posting the receipt.
                    summary: "本机预设测试通过".into(),
                },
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
        let session = self.authorized_session(project)?;
        session.client.catalog(kind, project, query).await
    }

    pub async fn recall(
        &self,
        project: &str,
        id: &str,
        offset: usize,
        limit: usize,
    ) -> Result<Value, String> {
        let session = self.authorized_session(project)?;
        session.client.recall(project, id, offset, limit).await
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
        let session = self.authorized_session(project)?;
        session.client.handover_create(project, request).await
    }

    pub async fn handover_annotate(
        &self,
        project: &str,
        work_id: &str,
        annotation: &HandoverAnnotation,
    ) -> Result<Value, String> {
        let session = self.authorized_session(project)?;
        session
            .client
            .handover_annotate(project, work_id, annotation)
            .await
    }

    pub async fn handover_decide(
        &self,
        project: &str,
        work_id: &str,
        decisions: &[HandoverDecision],
    ) -> Result<Value, String> {
        let session = self.authorized_session(project)?;
        session
            .client
            .handover_decide(project, work_id, decisions)
            .await
    }

    pub async fn handover_finalize(&self, project: &str, work_id: &str) -> Result<Value, String> {
        let session = self.authorized_session(project)?;
        session.client.handover_finalize(project, work_id).await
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
        self.disconnect();
    }
}

impl Session {
    fn kernel_card(&self, help: &Help) -> bool {
        self.client.embedded_intel()
            && help.branch == format!("handback/{}/{}", help.to_member, help.work_id)
    }

    fn authorized_project(&self, help: &Help) -> Option<&PathBuf> {
        let (repo, path) = self.projects.get(&help.project_id)?;
        (help.repo == *repo && help.to_member == self.member && help.validate()).then_some(path)
    }

    fn check_offer(&self, expected: &Help) -> Result<(), String> {
        if self.authorized_project(expected).is_some()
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
        let mut previous = std::mem::take(&mut inbox.help);
        let mut changed = false;
        for card in cards
            .into_iter()
            .filter(|card| card.status != CardState::Returned)
        {
            let help = card.help;
            if help.project_id != project || self.authorized_project(&help).is_none() {
                continue;
            }
            let key = (help.project_id.clone(), help.work_id.clone());
            changed |= previous.remove(&key).as_ref() != Some(&help);
            inbox.help.insert(key, help);
        }
        inbox
            .help
            .extend(previous.into_iter().filter(|((id, _), _)| id != project));
        changed
    }

    async fn run(self: Arc<Self>, cleaner: Arc<Cleaner>, notify: Arc<dyn Fn() + Send + Sync>) {
        let mut workers = JoinSet::new();
        for project in self.projects.keys() {
            let project = project.to_owned();
            let session = self.clone();
            let notify = notify.clone();
            workers.spawn(async move { session.project_loop(&project, &*notify).await });
        }
        let reporter = self.clone();
        workers.spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(60)).await;
                let _ = reporter.report_health(false).await;
            }
        });
        loop {
            if let Ok(_guard) = self.clean_ops.try_lock() {
                let _ = self.clean.flush(&cleaner).await;
                let cards = self.clean.cards(&cleaner).await.unwrap_or_default();
                self.inbox.lock().cleanup = cards
                    .into_iter()
                    .map(|card| (card.offer.id.clone(), card))
                    .collect();
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    }

    async fn project_loop(&self, project: &str, notify: &(dyn Fn() + Send + Sync)) {
        let mut cursor = LinkCursor::default();
        loop {
            match self.client.help(project).await {
                Ok(cards) => {
                    self.inbox.lock().online.insert(project.into());
                    if self.save_cards(project, cards) {
                        notify();
                    }
                }
                Err(_) => {
                    self.inbox.lock().online.remove(project);
                    self.save_cards(project, vec![]);
                }
            }
            let stream = self
                .client
                .stream(project, cursor.after(), |batch| {
                    !cursor
                        .consume(batch)
                        .iter()
                        .any(wire::LinkEvent::refreshes_help)
                })
                .await;
            if stream.is_err() {
                if let Ok(batch) = self.client.poll(project, cursor.after(), 25).await {
                    cursor.consume(&batch);
                } else {
                    self.inbox.lock().online.remove(project);
                    self.save_cards(project, vec![]);
                    tokio::time::sleep(Duration::from_secs(2)).await;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn help() -> Help {
        Help {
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
        let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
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
            member: "owner".into(),
            launch_binding: "0".repeat(64),
            clean: CleanLink::new(client.clone(), client.whoami().await.unwrap(), None).unwrap(),
            client,
            projects: BTreeMap::from([(
                "alpha".into(),
                ("team/project".into(), PathBuf::from("fixture")),
            )]),
            inbox: Default::default(),
            clean_ops: Default::default(),
            health: Default::default(),
            health_request: Default::default(),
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
}
