mod cage;
mod personal;
pub use cage::{Cage, CageInfo, CageProbe, UPDATE_INTERVAL};
use personal::Personal;
pub use personal::Recovery;

pub fn personal_lock_present() -> bool {
    personal::machine_file()
        .ok()
        .and_then(|path| path.symlink_metadata().ok())
        .is_some_and(|meta| meta.is_file())
}

use crate::{
    egress::{self, Egress, LEASE},
    random_token,
};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    future::Future,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;

const CODE_LIFE: Duration = Duration::from_secs(10);
const REPLAY_WINDOW: Duration = Duration::from_secs(30);
const MAX_PAIRED: usize = 8;
const CAGE: &str = "cage";

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Personal,
    AnthropicApi,
    Bedrock,
    Vertex,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Standby,
    Checking,
    Running,
    Stopping,
    Frozen,
}

#[derive(Clone, Serialize)]
pub struct SlotView {
    pub id: String,
    pub provider: Provider,
    pub phase: Phase,
    pub terminal: Option<u32>,
    pub reason: Option<String>,
}

struct Slot {
    view: SlotView,
    binding: Egress,
    token: Option<String>,
    generation: u64,
    lease: Option<Instant>,
    reserved: bool,
    expected_head: Option<String>,
    personal: Option<Personal>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Enrollment {
    pub runner_id: String,
    pub code: String,
    pub provider: Provider,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Grant {
    pub token: String,
    pub baseline: Egress,
}

struct Code {
    value: String,
    issued: Instant,
    provider: Provider,
    baseline: Egress,
    used: Option<(String, Instant, Grant)>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Tick {
    pub runner_id: String,
    pub generation: u64,
    pub active: bool,
    pub observed: Option<Egress>,
    pub exit_code: Option<u32>,
    pub head: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Lease {
    pub generation: u64,
    pub run: bool,
    pub millis: u64,
}

#[derive(Default)]
struct State {
    codes: Vec<Code>,
    slots: BTreeMap<String, Slot>,
}

pub struct Prison {
    state: Mutex<State>,
    dir: PathBuf,
    machine_file: Result<PathBuf, String>,
    #[cfg(unix)]
    machine_owner: u32,
    _lock: File,
}

impl Drop for Prison {
    fn drop(&mut self) {
        let _ = self._lock.unlock();
    }
}

impl Prison {
    pub fn open(dir: &Path) -> Result<Self, String> {
        Self::open_with(dir, personal::machine_file())
    }

    /// Opens a separate lock for an isolated local rehearsal. Desktop startup uses `open`.
    #[doc(hidden)]
    #[cfg(target_os = "linux")]
    pub fn open_isolated(dir: &Path, gate: &Path) -> Result<Self, String> {
        let mut prison = Self::open_with(dir, Ok(gate.to_owned()))?;
        prison.machine_owner = unsafe { libc::geteuid() };
        Ok(prison)
    }

    fn open_with(dir: &Path, machine_file: Result<PathBuf, String>) -> Result<Self, String> {
        std::fs::create_dir_all(dir).map_err(|_| "无法建立监区本机状态目录")?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join("desk.lock"))
            .map_err(|_| "无法锁定本机监区")?;
        lock.try_lock().map_err(|_| "另一份舰桥已持有本机监区")?;
        Ok(Self {
            state: Mutex::default(),
            dir: dir.to_owned(),
            machine_file,
            #[cfg(unix)]
            machine_owner: if cfg!(test) {
                unsafe { libc::geteuid() }
            } else {
                0
            },
            _lock: lock,
        })
    }

    pub fn issue(
        &self,
        provider: Provider,
        baseline: Egress,
        now: Instant,
    ) -> Result<String, String> {
        let baseline = baseline.validate()?;
        let value = random_token::<8>().map_err(|_| "入监码不可生成")?;
        let mut state = self.state.lock();
        state.codes.retain(|code| match &code.used {
            Some((_, used, _)) => now.duration_since(*used) <= REPLAY_WINDOW,
            None => now.duration_since(code.issued) < CODE_LIFE,
        });
        if state.codes.len() >= 16 {
            return Err("入监码过多，等待当前入监码到期".into());
        }
        state.codes.push(Code {
            value: value.clone(),
            issued: now,
            provider,
            baseline,
            used: None,
        });
        Ok(value)
    }

    pub fn enroll(&self, input: Enrollment, now: Instant) -> Result<Grant, String> {
        if !crate::git::safe_id(&input.runner_id, 48) || input.runner_id == CAGE {
            return Err("看守标识无效".into());
        }
        let mut state = self.state.lock();
        let index = state
            .codes
            .iter()
            .position(|code| same(&input.code, &code.value))
            .ok_or("没有对应的入监码")?;
        let code = &state.codes[index];
        if input.provider != code.provider {
            return Err("入监码或商业绑定不匹配".into());
        }
        if let Some((runner, used_at, grant)) = &code.used {
            return if runner == &input.runner_id && now.duration_since(*used_at) <= REPLAY_WINDOW {
                Ok(grant.clone())
            } else {
                Err("入监码已使用".into())
            };
        }
        if now.duration_since(code.issued) >= CODE_LIFE
            || state.slots.len() >= MAX_PAIRED
            || state.slots.contains_key(&input.runner_id)
        {
            return Err("入监码已过期或看守标识不可用".into());
        }
        let grant = Grant {
            token: random_token::<32>().map_err(|_| "租约不可生成")?,
            baseline: code.baseline,
        };
        let slot = Slot::new(
            &input.runner_id,
            input.provider,
            code.baseline,
            Some(grant.token.clone()),
        );
        state.codes[index].used = Some((input.runner_id.clone(), now, grant.clone()));
        state.slots.insert(input.runner_id, slot);
        Ok(grant)
    }

    pub fn reserve_cage(&self, baseline: Egress) -> Result<(), String> {
        let mut state = self.state.lock();
        let baseline = baseline.validate()?;
        if state.slots.get(CAGE).is_some_and(|slot| slot.reserved) {
            return Err("Cage 槽位仍在使用".into());
        }
        let mut slot = Slot::new(CAGE, Provider::Personal, baseline, None);
        slot.personal = self.reserve(&state, CAGE, Provider::Personal)?;
        slot.start(Instant::now());
        state.slots.insert(CAGE.to_owned(), slot);
        Ok(())
    }

    pub fn start_runner(&self, id: &str, now: Instant) -> Result<(), String> {
        self.start_runner_at(id, None, now)
    }

    pub fn start_runner_at(
        &self,
        id: &str,
        expected_head: Option<String>,
        now: Instant,
    ) -> Result<(), String> {
        if expected_head
            .as_ref()
            .is_some_and(|head| !crate::git::sha(head))
        {
            return Err("外部工作树提交无效".into());
        }
        let mut state = self.state.lock();
        let slot = state
            .slots
            .get(id)
            .filter(|s| s.token.is_some())
            .ok_or("看守尚未接入")?;
        if slot.reserved {
            return Err("此槽位仍在使用或等待停机确认".into());
        }
        let personal = self.reserve(&state, id, slot.view.provider)?;
        let slot = state.slots.get_mut(id).unwrap();
        slot.personal = personal;
        slot.start(now);
        slot.expected_head = expected_head;
        Ok(())
    }

    fn reserve(
        &self,
        state: &State,
        id: &str,
        provider: Provider,
    ) -> Result<Option<Personal>, String> {
        let orphans = self.orphaned(state)?;
        if !orphans.is_empty() {
            return Err(format!(
                "发现上次未确认停机的本机监区残留（{}），请先执行监区恢复确认原槽已停机",
                orphans.join("、")
            ));
        }
        let concurrent = state.slots.values().any(|s| {
            s.reserved && (provider == Provider::Personal || s.view.provider == Provider::Personal)
        });
        if concurrent {
            return Err("个人订阅监区最多一个活跃槽位".into());
        }
        let personal = if provider == Provider::Personal {
            let lock = self.lock_personal()?;
            lock.reserve(id)?;
            Some(lock)
        } else {
            None
        };
        let marker = self.dir.join(format!("active-{id}"));
        File::create_new(marker)
            .and_then(|file| file.sync_all())
            .map_err(|_| "无法持久化 Claude 槽位")?;
        #[cfg(unix)]
        File::open(&self.dir)
            .and_then(|file| file.sync_all())
            .map_err(|_| "无法同步 Claude 槽位")?;
        Ok(personal)
    }

    pub fn tick(&self, request: Tick, token: &str, now: Instant) -> Result<Lease, String> {
        let mut state = self.state.lock();
        let slot = state
            .slots
            .get_mut(&request.runner_id)
            .filter(|s| s.token.as_ref().is_some_and(|secret| same(token, secret)))
            .ok_or("看守未授权")?;
        if slot.reserved {
            if request.generation == slot.generation
                && request.exit_code.is_some()
                && !request.active
            {
                if request.exit_code != Some(0) && slot.view.phase == Phase::Running {
                    slot.freeze("会话异常退出或额度触限");
                } else if slot.view.phase == Phase::Running {
                    slot.view.phase = Phase::Stopping;
                }
            }
            match slot.view.phase {
                Phase::Checking | Phase::Running => {
                    if slot.view.phase == Phase::Checking
                        && slot
                            .expected_head
                            .as_ref()
                            .is_some_and(|head| request.head.as_ref() != Some(head))
                    {
                        slot.freeze("看守工作树的基准提交不匹配");
                        return Ok(Lease {
                            generation: slot.generation,
                            run: false,
                            millis: 0,
                        });
                    }
                    let expired = slot.lease.is_some_and(|deadline| now >= deadline);
                    let check = if expired {
                        Err(egress::Breaker::LinkLost)
                    } else {
                        egress::verify(slot.binding, request.observed)
                    };
                    match check {
                        Ok(()) => {
                            slot.view.phase = Phase::Running;
                            slot.lease = Some(now + LEASE);
                        }
                        Err(reason) => slot.freeze(reason.message()),
                    }
                }
                Phase::Stopping | Phase::Frozen => {
                    if request.generation == slot.generation && !request.active {
                        self.release(slot, &request.runner_id)?;
                    }
                }
                Phase::Standby => {}
            }
        }
        let run = slot.view.phase == Phase::Running && slot.reserved;
        Ok(Lease {
            generation: slot.generation,
            run,
            millis: if run { LEASE.as_millis() as u64 } else { 0 },
        })
    }

    pub fn expire(&self, now: Instant) {
        for slot in self
            .state
            .lock()
            .slots
            .values_mut()
            .filter(|s| s.token.is_some() && s.reserved)
        {
            if slot.lease.is_some_and(|deadline| now >= deadline)
                && matches!(slot.view.phase, Phase::Checking | Phase::Running)
            {
                slot.freeze("外部看守失联；等待停机回执");
            }
        }
    }

    pub fn check_cage(&self, observed: Option<Egress>) -> Result<(), String> {
        let mut state = self.state.lock();
        let slot = state
            .slots
            .get_mut(CAGE)
            .filter(|s| s.reserved)
            .ok_or("Cage 未取得槽位")?;
        if !matches!(slot.view.phase, Phase::Checking | Phase::Running) {
            return Err("Cage 槽位已暂停".into());
        }
        match egress::verify(slot.binding, observed) {
            Ok(()) => Ok(()),
            Err(reason) => {
                slot.freeze(reason.message());
                Err(reason.message().into())
            }
        }
    }

    pub fn launch_cage(&self, launch: impl FnOnce() -> Result<u32, String>) -> Result<u32, String> {
        let mut state = self.state.lock();
        let slot = state
            .slots
            .get_mut(CAGE)
            .filter(|s| s.reserved && s.view.phase == Phase::Checking)
            .ok_or("Cage 启动已取消")?;
        let id = launch()?;
        slot.view.phase = Phase::Running;
        slot.view.terminal = Some(id);
        Ok(id)
    }

    pub fn stop(&self, id: Option<&str>, reason: Option<&str>) {
        for (name, slot) in self.state.lock().slots.iter_mut() {
            if slot.reserved && id.is_none_or(|id| id == name) {
                if let Some(reason) = reason {
                    slot.freeze(reason);
                } else if slot.view.phase != Phase::Frozen {
                    slot.view.phase = Phase::Stopping;
                }
            }
        }
    }

    pub fn cage_stopped(&self) -> Result<(), String> {
        let mut state = self.state.lock();
        let slot = state
            .slots
            .get_mut(CAGE)
            .ok_or("当前会话未持有 Cage 槽位")?;
        self.release(slot, CAGE)
    }

    fn release(&self, slot: &mut Slot, id: &str) -> Result<(), String> {
        self.remove_marker(id)?;
        if let Some(personal) = &slot.personal {
            personal.release()?;
            slot.personal = None;
        }
        slot.reserved = false;
        slot.lease = None;
        slot.view.terminal = None;
        if slot.view.phase != Phase::Frozen {
            slot.view.phase = Phase::Standby;
        }
        Ok(())
    }

    fn remove_marker(&self, id: &str) -> Result<(), String> {
        match std::fs::remove_file(self.dir.join(format!("active-{id}"))) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(_) => Err("监区停机标记无法清理"),
        }
        .map_err(str::to_owned)
    }

    fn lock_personal(&self) -> Result<Personal, String> {
        Personal::lock(
            self.machine_file.as_ref().map_err(Clone::clone)?,
            #[cfg(unix)]
            self.machine_owner,
        )
    }

    pub async fn recover_orphan(
        &self,
        confirmed: Option<&Recovery>,
        stop_cage: impl Future<Output = Result<(), String>>,
    ) -> Result<(), String> {
        let orphans = {
            let state = self.state.lock();
            if state.slots.values().any(|s| s.reserved) {
                return Err("仍有本机监区任务".into());
            }
            self.orphaned(&state)?
        };
        let legacy_cage = orphans.iter().any(|id| id == CAGE);
        if confirmed.is_some() || legacy_cage {
            let gate = self.lock_personal()?;
            let actual = gate.occupant()?;
            if actual.as_ref() != confirmed {
                return Err(match actual {
                    Some(slot) => format!(
                        "机级槽位 personal.lock 残留已变更为 {}，请重新核对并确认停机",
                        slot.runner
                    ),
                    None => "机级槽位 personal.lock 已无残留记录，请刷新监区状态".into(),
                });
            }
            if legacy_cage || confirmed.is_some_and(|slot| slot.runner == CAGE) {
                stop_cage.await?;
            }
            if let Some(slot) = confirmed {
                self.remove_marker(&slot.runner)?;
            }
            gate.release()?;
        } else if let Some(slot) = self.recovery_slot() {
            return Err(format!(
                "检测到机级 personal.lock 存在残留占用（{}），请先确认原槽已停机并提交对应恢复确认",
                slot.runner
            ));
        }
        for id in orphans {
            self.remove_marker(&id)?;
        }
        Ok(())
    }

    fn orphaned(&self, state: &State) -> Result<Vec<String>, String> {
        let dir = std::fs::read_dir(&self.dir).map_err(|_| "监区状态目录无法检查")?;
        let mut result = Vec::new();
        for entry in dir {
            let name = entry.map_err(|_| "监区状态目录无法读取")?.file_name();
            let name = name.to_string_lossy();
            if let Some(id) = name.strip_prefix("active-")
                && !state.slots.get(id).is_some_and(|slot| slot.reserved)
            {
                result.push(id.to_owned());
            }
        }
        Ok(result)
    }

    pub fn has_recovery(&self) -> bool {
        self.orphaned(&self.state.lock())
            .map_or(true, |ids| !ids.is_empty())
            || self.recovery_slot().is_some()
    }

    pub fn recovery_slot(&self) -> Option<Recovery> {
        self.lock_personal().ok()?.occupant().ok().flatten()
    }

    pub fn has_active(&self) -> bool {
        self.state.lock().slots.values().any(|s| s.reserved)
    }

    pub fn views(&self) -> Vec<SlotView> {
        self.state
            .lock()
            .slots
            .values()
            .map(|s| s.view.clone())
            .collect()
    }

    pub fn cage_phase(&self) -> Option<Phase> {
        self.state
            .lock()
            .slots
            .get(CAGE)
            .filter(|s| s.reserved)
            .map(|s| s.view.phase)
    }
}

impl Slot {
    fn new(id: &str, provider: Provider, binding: Egress, token: Option<String>) -> Self {
        Self {
            view: SlotView {
                id: id.into(),
                provider,
                phase: Phase::Standby,
                terminal: None,
                reason: None,
            },
            binding,
            token,
            generation: 0,
            lease: None,
            reserved: false,
            expected_head: None,
            personal: None,
        }
    }

    fn start(&mut self, now: Instant) {
        self.generation += 1;
        self.reserved = true;
        self.view.phase = Phase::Checking;
        self.view.reason = None;
        self.lease = Some(now + LEASE);
    }

    fn freeze(&mut self, reason: &str) {
        self.view.phase = Phase::Frozen;
        self.view.reason = Some(reason.into());
    }
}

fn same(a: &str, b: &str) -> bool {
    bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}

#[cfg(test)]
mod tests;
