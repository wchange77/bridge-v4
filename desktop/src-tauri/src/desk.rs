use crate::{
    brain,
    bundle_handover::{self, Checkpoint, Handover, Reason},
    egress::Egress,
    git,
    orca::{Orca, Partner, WorkRequest, Worktree},
    osc::AgentState,
    pow::{self, Proof, Suite},
    prisoner::{Cage, CageInfo, Phase, Prison, Provider, Recovery, SlotView},
    terminal::Terminals,
};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CageRequest {
    pub repo: PathBuf,
    pub base: String,
    pub prompt: String,
    pub suite: Suite,
    pub fixed: Egress,
    pub exclusive: bool,
}

#[derive(Clone)]
struct CageWork {
    source: PathBuf,
    scratch: PathBuf,
    dir: PathBuf,
    id: String,
    base: String,
    saved: Checkpoint,
    suite: Suite,
    terminal: Option<u32>,
    reason: Option<Reason>,
}

#[derive(Clone)]
struct Transfer {
    card: Handover,
    source: PathBuf,
    dir: PathBuf,
    suite: Suite,
}

#[derive(Serialize)]
pub struct Snapshot {
    worktrees: Vec<Worktree>,
    slots: Vec<SlotView>,
    cage: Option<CageInfo>,
    recovery: bool,
    recovery_slot: Option<Recovery>,
    handover: Option<Handover>,
    issue: Option<String>,
}

#[derive(Clone, Serialize)]
pub struct TestView {
    pub proof: Proof,
    pub output: String,
}

#[derive(PartialEq, Eq)]
struct SlotSig {
    id: String,
    provider: Provider,
    phase: Phase,
    terminal: Option<u32>,
    reason: Option<String>,
}

fn slot_sigs(slots: &[SlotView]) -> Vec<SlotSig> {
    slots
        .iter()
        .map(|slot| SlotSig {
            id: slot.id.clone(),
            provider: slot.provider,
            phase: slot.phase,
            terminal: slot.terminal,
            reason: slot.reason.clone(),
        })
        .collect()
}

pub struct Desk {
    pub terminals: Arc<Terminals>,
    pub prison: Arc<Prison>,
    pub orca: Arc<Orca>,
    cage: Cage,
    control_address: String,
    dir: PathBuf,
    cage_actions: tokio::sync::Mutex<()>,
    checkpoint: tokio::sync::Mutex<()>,
    work: Mutex<Option<CageWork>>,
    external: Mutex<BTreeMap<String, CageWork>>,
    runner_start: tokio::sync::Mutex<()>,
    transfer: Mutex<Option<Transfer>>,
    info: Mutex<Option<CageInfo>>,
    issue: Mutex<Option<String>>,
    proof: Mutex<BTreeMap<u32, (PathBuf, TestView)>>,
    last_slots: Mutex<Vec<SlotSig>>,
    on_notice: Arc<dyn Fn(&str) + Send + Sync>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct DesktopConfig {
    local_llm_url: Option<String>,
    local_llm_model: Option<String>,
    agentd_url: Option<String>,
}

pub(crate) fn read_config<T: for<'de> Deserialize<'de>>(dir: &Path, name: &str) -> Option<T> {
    let mut data = Vec::new();
    let path = dir.join(name);
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    std::fs::File::open(path)
        .ok()?
        .take(16_385)
        .read_to_end(&mut data)
        .ok()?;
    (data.len() <= 16_384).then(|| serde_json::from_slice(&data).ok())?
}

pub(crate) fn desktop_model_url(dir: &Path) -> Option<String> {
    read_config::<DesktopConfig>(dir, "desktop-config.json")?.local_llm_url
}

pub(crate) fn desktop_model_name(dir: &Path) -> Option<String> {
    read_config::<DesktopConfig>(dir, "desktop-config.json")?.local_llm_model
}

impl Desk {
    pub fn open(
        dir: PathBuf,
        lock_dir: &Path,
        terminals: Arc<Terminals>,
        control_address: String,
        on_notice: impl Fn(&str) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        std::fs::create_dir_all(&dir).map_err(|_| "舰桥状态目录不可用")?;
        let prison = Arc::new(Prison::open(lock_dir)?);
        let initial_slots = slot_sigs(&prison.views());
        let transfer = read_last_transfer(&dir);
        Ok(Self {
            orca: Arc::new(Orca::new(&dir)),
            prison,
            cage: Cage::discover(),
            terminals,
            dir,
            control_address,
            cage_actions: tokio::sync::Mutex::new(()),
            checkpoint: tokio::sync::Mutex::new(()),
            work: Mutex::new(None),
            external: Mutex::default(),
            runner_start: tokio::sync::Mutex::new(()),
            transfer: Mutex::new(transfer),
            info: Mutex::new(None),
            issue: Mutex::new(None),
            proof: Mutex::default(),
            last_slots: Mutex::new(initial_slots),
            on_notice: Arc::new(on_notice),
        })
    }

    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            worktrees: self.orca.worktrees(),
            slots: self.prison.views(),
            cage: self.info.lock().clone(),
            recovery: self.prison.has_recovery(),
            recovery_slot: self.prison.recovery_slot(),
            handover: self.transfer.lock().as_ref().map(|item| item.card.clone()),
            issue: self.issue.lock().clone(),
        }
    }

    pub async fn orca_start(&self, request: WorkRequest) -> Result<Vec<Worktree>, String> {
        self.orca
            .start(request, &self.control_address, &self.terminals)
            .await
    }

    pub async fn orca_start_agy_acp(&self, request: WorkRequest) -> Result<Vec<Worktree>, String> {
        self.orca.start_agy_acp(request, &self.terminals).await
    }

    pub fn state_dir(&self) -> &Path {
        &self.dir
    }

    pub fn local_llm_url(&self, vessel: Option<&str>) -> Option<reqwest::Url> {
        brain::resolve_model_url(
            vessel,
            desktop_model_url(&self.dir).as_deref(),
            std::env::var("BRIDGE_BRAIN_URL").ok().as_deref(),
        )
    }

    pub fn local_llm_model(&self, vessel: Option<&str>) -> Option<String> {
        brain::resolve_model_name(
            vessel,
            desktop_model_name(&self.dir).as_deref(),
            std::env::var("BRIDGE_BRAIN_MODEL").ok().as_deref(),
        )
    }

    pub fn agentd_url(&self) -> Option<reqwest::Url> {
        let config: DesktopConfig =
            read_config(&self.dir, "desktop-config.json").unwrap_or_default();
        let raw = config
            .agentd_url
            .or_else(|| std::env::var("BRIDGE_AGENTD_URL").ok())?;
        crate::net::parse_agentd_url(&raw).ok()
    }

    pub async fn orca_resume(&self, id: &str) -> Result<Vec<Worktree>, String> {
        self.orca
            .resume(id, &self.control_address, &self.terminals)
            .await
    }

    pub async fn accept_help(
        &self,
        request: WorkRequest,
        work_id: &str,
    ) -> Result<Vec<Worktree>, String> {
        self.orca
            .start_for(
                request,
                &self.control_address,
                &self.terminals,
                Some(work_id),
            )
            .await
    }

    pub(crate) fn help_launch_dir(&self) -> PathBuf {
        self.dir.join("help-launches")
    }

    pub fn evidence(&self, id: u32) -> Option<(PathBuf, TestView)> {
        self.proof.lock().get(&id).cloned()
    }

    pub async fn start_external(
        &self,
        runner: &str,
        project: PathBuf,
        reference: &str,
        suite: Suite,
    ) -> Result<(), String> {
        let _start = self
            .runner_start
            .try_lock()
            .map_err(|_| "另一隔离看守正在启动")?;
        let repo = git::project_root(&project).await?;
        if !git::git_text(&repo, &["remote"], 4096)
            .await?
            .trim()
            .is_empty()
        {
            return Err("看守须使用同一份本机共享工作树；该工作树不能配置 Git 远端".into());
        }
        let base = git::resolve(&repo, reference).await?;
        pow::require_head(&repo, &base).await?;
        let id = git::work_id()?;
        let dir = self.dir.join("bundles").join(&id);
        std::fs::create_dir_all(&dir).map_err(|_| "看守交接目录不可用")?;
        let saved = bundle_handover::checkpoint(&repo, &dir, &base, None).await?;
        self.prison
            .start_runner_at(runner, Some(base.clone()), Instant::now())?;
        self.external.lock().insert(
            runner.into(),
            CageWork {
                source: repo.clone(),
                scratch: repo,
                dir,
                id,
                base,
                saved,
                suite,
                terminal: None,
                reason: None,
            },
        );
        Ok(())
    }

    pub async fn cage_start(&self, request: CageRequest) -> Result<u32, String> {
        if request.prompt.len() > 8192 {
            return Err("本机任务指令超过上限".into());
        }
        self.cage_start_for(request, &git::work_id()?).await
    }

    pub(crate) async fn cage_start_for(
        &self,
        request: CageRequest,
        work_id: &str,
    ) -> Result<u32, String> {
        if !git::is_work_id(work_id) {
            return Err("Cage 工作编号无效".into());
        }
        if !request.exclusive || request.prompt.len() > 20 * 1024 || request.prompt.contains('\0') {
            return Err("请确认 Cage 专用于这次工作".into());
        }
        request.fixed.validate()?;
        let _action = self
            .cage_actions
            .try_lock()
            .map_err(|_| "Cage 正在切换状态")?;
        let source = git::project_root(&request.repo).await?;
        let base = git::resolve(&source, &request.base).await?;
        let id = work_id.to_owned();
        let dir = self.dir.join("bundles").join(&id);
        std::fs::create_dir_all(dir.parent().unwrap()).map_err(|_| "交接目录不可用")?;
        match std::fs::create_dir(&dir) {
            Ok(()) => {}
            Err(error)
                if error.kind() == std::io::ErrorKind::AlreadyExists
                    && dir.symlink_metadata().is_ok_and(|meta| meta.is_dir())
                    && dir
                        .read_dir()
                        .is_ok_and(|mut entries| entries.next().is_none()) => {}
            Err(_) => return Err("任务交接目录不可用或已有任务数据".into()),
        }
        self.prison.reserve_cage(request.fixed)?;
        let preparation = async {
            let (scratch, saved) = bundle_handover::seed(&source, &dir, &base).await?;
            *self.work.lock() = Some(CageWork {
                source,
                scratch: scratch.clone(),
                dir,
                id,
                base,
                saved,
                terminal: None,
                suite: request.suite,
                reason: None,
            });
            self.cage.prepare().await?;
            self.prison.check_cage(self.cage.observed().await)?;
            let terminal = self.prison.launch_cage(|| {
                self.terminals
                    .open(self.cage.claude(&scratch, &request.prompt))
            })?;
            if let Some(work) = self.work.lock().as_mut() {
                work.terminal = Some(terminal);
            }
            Ok(terminal)
        };
        let result: Result<u32, String> = tokio::select! {
            outcome = preparation => outcome,
            _ = self.wait_for_cage_cancel() => Err("Cage 启动已取消".into()),
        };
        if let Err(error) = &result {
            if self.prison.cage_phase() != Some(Phase::Stopping) {
                self.freeze(error, Reason::EgressLost);
            }
            self.finish_cage().await;
        }
        result
    }

    async fn wait_for_cage_cancel(&self) {
        while self.prison.cage_phase() == Some(Phase::Checking) {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    fn freeze(&self, error: &str, reason: Reason) {
        self.prison.stop(Some("cage"), Some(error));
        if let Some(work) = self.work.lock().as_mut() {
            work.reason = Some(reason);
            if let Some(terminal) = work.terminal {
                let _ = self.terminals.stop(Some(terminal));
            }
        }
        self.notice(error);
    }

    fn notice(&self, text: &str) {
        *self.issue.lock() = Some(text.into());
        (self.on_notice)(text);
    }

    pub async fn refresh_cage(&self) -> bool {
        let info = self.cage.info().await;
        let (changed, notify_update) = {
            let mut guard = self.info.lock();
            let changed = guard
                .as_ref()
                .is_none_or(|prev| prev.available != info.available || prev.update != info.update);
            let notify_update = info.update.as_ref().is_some_and(|version| {
                guard.as_ref().and_then(|item| item.update.as_ref()) != Some(version)
            });
            *guard = Some(info);
            (changed, notify_update)
        };
        if notify_update {
            (self.on_notice)("Cage 有可用更新，等待机主确认");
        }
        changed
    }

    pub async fn upgrade(&self, version: &str) -> Result<(), String> {
        let _action = self
            .cage_actions
            .try_lock()
            .map_err(|_| "Cage 正在切换状态")?;
        if self.prison.has_active() || self.prison.has_recovery() {
            return Err("请先停止并确认 Claude 监区".into());
        }
        self.cage.upgrade(version).await?;
        let _ = self.refresh_cage().await;
        Ok(())
    }

    pub async fn audit_egress(&self) -> bool {
        if self.prison.cage_phase() != Some(Phase::Running) {
            return false;
        }
        let sample = self.cage.observed().await;
        let Ok(_action) = self.cage_actions.try_lock() else {
            return false;
        };
        if self.prison.cage_phase() == Some(Phase::Running)
            && let Err(error) = self.prison.check_cage(sample)
        {
            self.freeze(&error, Reason::EgressLost);
            self.finish_cage().await;
            return true;
        }
        false
    }

    pub async fn monitor(&self) -> bool {
        let mut changed = false;
        self.prison.expire(Instant::now());
        if let Ok(_action) = self.cage_actions.try_lock() {
            let owner = self.work.lock().as_ref().and_then(|work| work.terminal);
            if self.prison.cage_phase() == Some(Phase::Running)
                && let Some(status) = self
                    .terminals
                    .states()
                    .into_iter()
                    .find(|state| Some(state.id) == owner && state.state == AgentState::Exited)
            {
                if status.exit_code != Some(0) {
                    self.freeze("Claude 会话异常退出或额度触限", Reason::Interrupted);
                } else {
                    self.prison.stop(Some("cage"), None);
                }
                self.finish_cage().await;
                changed = true;
            }
        }
        let current = slot_sigs(&self.prison.views());
        let mut last = self.last_slots.lock();
        if *last != current {
            *last = current;
            changed = true;
        }
        changed
    }

    pub async fn external_checkpoints(&self, periodic: bool) -> bool {
        let work: Vec<_> = {
            let map = self.external.lock();
            self.prison
                .views()
                .into_iter()
                .filter_map(|slot| {
                    let job = map.get(&slot.id)?;
                    let frozen = slot.phase == Phase::Frozen && job.reason.is_none();
                    let running = periodic && slot.phase == Phase::Running;
                    (frozen || running).then(|| (slot.id, job.clone(), frozen, slot.reason))
                })
                .collect()
        };
        let mut changed = false;
        for (runner, mut job, frozen, reason) in work {
            let Ok(_check) = self.checkpoint.try_lock() else {
                continue;
            };
            if self.external.lock().get(&runner).is_none_or(|existing| {
                existing.id != job.id || (frozen && existing.reason.is_some())
            }) {
                continue;
            }
            if let Err(error) = job.saved.refresh(&job.scratch, &job.dir, &job.base).await {
                self.notice(&format!("使用上一个已验证的检查点。{error}"));
            }
            if frozen {
                let cause = reason.as_deref().unwrap_or("看守已暂停");
                let kind = if cause.contains("额度") {
                    Reason::Interrupted
                } else {
                    Reason::EgressLost
                };
                job.reason = Some(kind);
                self.notice(cause);
                self.make_transfer(&job, kind);
                changed = true;
            }
            let mut map = self.external.lock();
            if map
                .get(&runner)
                .is_some_and(|existing| existing.id == job.id)
            {
                map.insert(runner, job);
            }
        }
        changed
    }

    pub fn signal_stop(&self, id: Option<u32>) {
        if id.is_none() || id == self.work.lock().as_ref().and_then(|work| work.terminal) {
            self.prison.stop(id.is_some().then_some("cage"), None);
        }
        let _ = self.terminals.stop(id);
    }

    pub async fn stop(&self, id: Option<u32>, quota: bool) {
        if quota && self.prison.cage_phase().is_some() {
            self.freeze("机主报告 Claude 额度触限", Reason::Quota);
        } else if !quota {
            self.signal_stop(id);
        }
        let _action = self.cage_actions.lock().await;
        if matches!(
            self.prison.cage_phase(),
            Some(Phase::Stopping | Phase::Frozen)
        ) {
            self.finish_cage().await;
        }
    }

    async fn finish_cage(&self) {
        let result = self
            .cage
            .stop()
            .await
            .and_then(|_| self.prison.cage_stopped());
        if let Err(error) = result {
            self.notice(&format!("Cage 停机尚未确认。{error}"));
        }
        let _ = self.save_checkpoint(true).await;
    }

    pub async fn recover(&self, slot: Option<&Recovery>) -> Result<(), String> {
        let _action = self
            .cage_actions
            .try_lock()
            .map_err(|_| "Cage 正在切换状态")?;
        if matches!(
            self.prison.cage_phase(),
            Some(Phase::Frozen | Phase::Stopping)
        ) {
            self.finish_cage().await;
        }
        self.prison.recover_orphan(slot, self.cage.stop()).await
    }

    pub async fn save_checkpoint(&self, final_pass: bool) -> bool {
        let _save = self.checkpoint.lock().await;
        let work = self.work.lock().clone();
        let Some(mut work) = work else {
            return false;
        };
        if !final_pass && self.prison.cage_phase() != Some(Phase::Running) {
            return false;
        }
        if let Err(error) = work
            .saved
            .refresh(&work.scratch, &work.dir, &work.base)
            .await
        {
            self.notice(&format!("使用上一个已验证的检查点。{error}"));
        }
        let updated = {
            let mut guard = self.work.lock();
            let Some(current) = guard.as_mut().filter(|current| current.id == work.id) else {
                return false;
            };
            current.saved = work.saved;
            current.clone()
        };
        if final_pass && let Some(reason) = updated.reason {
            self.make_transfer(&updated, reason);
            return true;
        }
        false
    }

    fn make_transfer(&self, work: &CageWork, reason: Reason) {
        let result =
            Handover::new(&work.id, &work.base, Some(&work.saved), reason).and_then(|card| {
                card.save(&work.dir)?;
                Ok(card)
            });
        match result {
            Ok(card) => {
                let transfer = Transfer {
                    card,
                    source: work.source.clone(),
                    dir: work.dir.clone(),
                    suite: work.suite,
                };
                if let Err(error) = save_transfer(&self.dir, &transfer) {
                    self.notice(&error);
                }
                *self.transfer.lock() = Some(transfer);
            }
            Err(error) => self.notice(&error),
        }
    }

    pub async fn handover(&self, partner: Partner) -> Result<Vec<Worktree>, String> {
        let transfer = self.transfer.lock().clone().ok_or("当前没有可交接检查点")?;
        let source = git::project_root(&transfer.source).await?;
        let base = bundle_handover::bring_back(&source, &transfer.dir, &transfer.card).await?;
        self.orca_start(WorkRequest {
            repo: source,
            base,
            prompt: transfer.card.task_prompt(),
            partner,
            scopes: Vec::new(),
            suite: transfer.suite,
        })
        .await
    }

    pub fn work_path(&self, session: u32) -> Option<PathBuf> {
        self.orca
            .worktrees()
            .into_iter()
            .find(|work| work.session == session)
            .map(|work| work.path)
            .or_else(|| {
                self.work
                    .lock()
                    .as_ref()
                    .filter(|work| work.terminal == Some(session))
                    .map(|work| work.scratch.clone())
            })
    }

    pub async fn verify(&self, session: u32) -> Result<TestView, String> {
        self.proof.lock().remove(&session);
        let orca = self
            .orca
            .worktrees()
            .into_iter()
            .find(|work| work.session == session);
        let (id, root, base, scope, suite) = if let Some(work) = orca {
            (
                work.id,
                work.path,
                work.base,
                work.scope.into_iter().collect::<Vec<_>>(),
                work.suite,
            )
        } else {
            let work = self
                .work
                .lock()
                .clone()
                .filter(|work| work.terminal == Some(session))
                .ok_or("请选择本机工作树")?;
            (work.id, work.scratch, work.base, Vec::new(), work.suite)
        };
        let (proof, output) = pow::verify(&root, &id, &base, &scope, suite).await?;
        let view = TestView { proof, output };
        self.proof.lock().insert(session, (root, view.clone()));
        Ok(view)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct TransferRecord {
    card: Handover,
    source: PathBuf,
    suite: Suite,
}

fn save_transfer(dir: &Path, transfer: &Transfer) -> Result<(), String> {
    let mut file = tempfile::NamedTempFile::new_in(dir).map_err(|_| "交接索引不可写")?;
    serde_json::to_writer(
        &mut file,
        &TransferRecord {
            card: transfer.card.clone(),
            source: transfer.source.clone(),
            suite: transfer.suite,
        },
    )
    .map_err(|_| "交接索引不可编码")?;
    file.persist(dir.join("transfer.json"))
        .map_err(|_| "交接索引不可保存")?;
    Ok(())
}

fn read_last_transfer(dir: &Path) -> Option<Transfer> {
    use std::io::Read;
    let file = std::fs::File::open(dir.join("transfer.json")).ok()?;
    let mut data = Vec::new();
    file.take(16_385).read_to_end(&mut data).ok()?;
    if data.len() > 16_384 {
        return None;
    }
    let record: TransferRecord = serde_json::from_slice(&data).ok()?;
    if !git::is_work_id(&record.card.work_id) {
        return None;
    }
    let bundle = dir.join("bundles").join(&record.card.work_id);
    Some(Transfer {
        card: record.card,
        source: record.source,
        dir: bundle,
        suite: record.suite,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prisoner::Enrollment;
    use std::net::IpAddr;

    #[tokio::test]
    async fn monitor_reports_dirty_only_when_slot_state_changes() {
        let dir = tempfile::tempdir().unwrap();
        let desk = Desk::open(
            dir.path().join("state"),
            &dir.path().join("prison"),
            Arc::new(Terminals::new(|_| {})),
            "127.0.0.1:0".into(),
            |_| {},
        )
        .unwrap();

        assert!(!desk.monitor().await);
        assert!(!desk.monitor().await);

        let now = Instant::now();
        let baseline = Egress {
            ip: "1.1.1.1".parse::<IpAddr>().unwrap(),
            asn: 13335,
        };
        let code = desk
            .prison
            .issue(Provider::AnthropicApi, baseline, now)
            .unwrap();
        desk.prison
            .enroll(
                Enrollment {
                    runner_id: "cell-a".into(),
                    code,
                    provider: Provider::AnthropicApi,
                },
                now,
            )
            .unwrap();

        assert!(desk.monitor().await);
        assert!(!desk.monitor().await);

        desk.prison.start_runner("cell-a", now).unwrap();
        assert!(desk.monitor().await);
        assert!(!desk.monitor().await);
    }
}
