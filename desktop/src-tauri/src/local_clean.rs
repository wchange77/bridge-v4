mod paths;
mod wire;

pub use wire::{CleanCard, CleanLink};

use crate::{
    git,
    guard::{GuardVerdict, LocalGuard},
    random_token,
};
use blake2::{Blake2b512, Digest};
use parking_lot::Mutex;
use paths::{Identity, Located, move_verified, open_absolute, safe_absolute, source, trash_base};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

const MAX_TARGETS: usize = 32;
const PREVIEW_LIFE: Duration = Duration::from_secs(300);

#[derive(Clone, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub path: PathBuf,
    pub blake2b: String,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Offer {
    pub id: String,
    pub targets: Vec<Target>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub enabled: bool,
    pub roots: Vec<PathBuf>,
}

#[derive(Serialize)]
pub struct Preview {
    pub ticket: String,
    pub offer: Offer,
    pub guard_warnings: Vec<String>,
    pub requires_guard_confirm: bool,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ResultState {
    Moved,
    Undone,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub id: String,
    pub files: usize,
    pub state: ResultState,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Stage {
    Prepared,
    Moved,
    Undone,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    target: Target,
    root: PathBuf,
    stored_as: String,
    #[serde(default)]
    identity: Option<Identity>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Journal {
    origin: String,
    id: String,
    batch: String,
    entries: Vec<Entry>,
    stage: Stage,
    delivered: bool,
    #[serde(default)]
    remote: Option<wire::ReceiptWire>,
    #[serde(default)]
    authorization: Option<u64>,
}

struct Pending {
    origin: String,
    id: String,
    files: Vec<(Entry, cap_std::fs::File)>,
    version: u64,
    expires: Instant,
    remote: Option<wire::ReceiptWire>,
    requires_guard_confirm: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    settings: Settings,
    version: u64,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum PolicyFile {
    Current(Policy),
    Legacy(Settings),
}

#[derive(Default)]
struct State {
    settings: Settings,
    version: u64,
    tickets: BTreeMap<String, Pending>,
}

#[derive(Serialize)]
pub struct UndoItem {
    pub id: String,
    pub key: String,
    pub paths: Vec<PathBuf>,
}

pub struct Cleaner {
    dir: PathBuf,
    state: Mutex<State>,
    operations: Mutex<()>,
    guard: Arc<LocalGuard>,
    _lock: fs::File,
}

impl Drop for Cleaner {
    fn drop(&mut self) {
        let _ = self._lock.unlock();
    }
}

impl Cleaner {
    pub fn open(dir: PathBuf) -> Result<Self, String> {
        let guard = Arc::new(LocalGuard::open(&dir)?);
        Self::open_with_guard(dir, guard)
    }

    pub fn open_with_guard(dir: PathBuf, guard: Arc<LocalGuard>) -> Result<Self, String> {
        fs::create_dir_all(dir.join("journal")).map_err(|_| "本机清理状态目录不可用")?;
        let mut options = fs::OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        no_follow(&mut options);
        let lock = options
            .open(dir.join("state.lock"))
            .map_err(|_| "清理状态锁不可用")?;
        lock.try_lock().map_err(|_| "另一份舰桥已持有清理状态")?;
        let (settings, version) = match read_file(&dir.join("settings.json"), 32768)? {
            Some(PolicyFile::Current(policy)) => (policy.settings, policy.version),
            Some(PolicyFile::Legacy(settings)) => (settings, 0),
            None => (Settings::default(), 0),
        };
        Ok(Self {
            dir,
            state: Mutex::new(State {
                settings,
                version,
                ..State::default()
            }),
            operations: Mutex::new(()),
            guard,
            _lock: lock,
        })
    }

    pub fn guard(&self) -> &Arc<LocalGuard> {
        &self.guard
    }

    pub fn settings(&self) -> Settings {
        self.state.lock().settings.clone()
    }

    pub fn configure(&self, settings: Settings) -> Result<(), String> {
        if settings.roots.len() > 32 || (settings.enabled && settings.roots.is_empty()) {
            return Err("须登记 1–32 个明确的公开资料目录".into());
        }
        let mut seen = BTreeSet::new();
        for root in &settings.roots {
            if !seen.insert(root) || !safe_root(root) || open_absolute(root).is_err() {
                return Err("白名单包含重复、受保护或无法安全打开的目录".into());
            }
        }
        let _guard = self.operations.lock();
        let mut state = self.state.lock();
        let version = state.version.checked_add(1).ok_or("清理授权版本已达上限")?;
        let policy = Policy { settings, version };
        if let Err(error) = save_file(&self.dir.join("settings.json"), &policy) {
            state.settings.enabled = false;
            state.tickets.clear();
            return Err(error);
        }
        state.settings = policy.settings;
        state.version = version;
        state.tickets.clear();
        Ok(())
    }

    pub fn preview(&self, origin: &str, offer: Offer) -> Result<Preview, String> {
        self.prepare(origin, offer, None)
    }

    fn prepare(
        &self,
        origin: &str,
        offer: Offer,
        remote: Option<wire::ReceiptWire>,
    ) -> Result<Preview, String> {
        if !git::safe_id(&offer.id, 80)
            || offer.targets.is_empty()
            || offer.targets.len() > MAX_TARGETS
        {
            return Err("清理金卡编号或目标数无效".into());
        }
        if self.load(origin, &offer.id)?.is_some() {
            return Err("已处理过这张清理金卡，可在本机清理记录查看".into());
        }
        let target_label = format!("offer:{}", offer.id);
        let (guard_warnings, requires_guard_confirm) =
            match self.guard.evaluate_clean(offer.targets.len(), false) {
                GuardVerdict::Confirm { warnings } => (warnings, true),
                GuardVerdict::Allow => (Vec::new(), false),
                GuardVerdict::Block { reason, flags } => {
                    self.guard.record_event(
                        "clean",
                        "clean_preview",
                        None,
                        &target_label,
                        flags,
                        "block",
                        &reason,
                    );
                    return Err(reason);
                }
            };
        let (policy, version) = self.policy()?;
        let files = match self.entries(&policy, &offer, version) {
            Ok(files) => files,
            Err(error) => {
                if error.contains("白名单")
                    || error.contains("受保护")
                    || error.contains("路径")
                    || error.contains("链接")
                {
                    self.guard.record_event(
                        "clean",
                        "clean_preview",
                        None,
                        &target_label,
                        vec!["sensitive_probe".into()],
                        "block",
                        &error,
                    );
                }
                return Err(error);
            }
        };
        let mut state = self.state.lock();
        if state.version != version {
            return Err("清理授权已变更".into());
        }
        let now = Instant::now();
        state.tickets.retain(|_, pending| pending.expires > now);
        if state.tickets.len() >= 8 {
            return Err("待查看的清理单已达上限".into());
        }
        let ticket = random_token::<24>().map_err(|_| "确认凭令无法生成")?;
        state.tickets.insert(
            ticket.clone(),
            Pending {
                origin: origin.into(),
                id: offer.id.clone(),
                files,
                version,
                expires: now + PREVIEW_LIFE,
                remote,
                requires_guard_confirm,
            },
        );
        self.guard.record_event(
            "clean",
            "clean_preview",
            None,
            &target_label,
            if requires_guard_confirm {
                vec!["bulk_or_rapid_clean".into()]
            } else {
                vec![]
            },
            if requires_guard_confirm {
                "confirm"
            } else {
                "allow"
            },
            &format!("{} 个待清理文件已通过预检", offer.targets.len()),
        );
        Ok(Preview {
            ticket,
            offer,
            guard_warnings,
            requires_guard_confirm,
        })
    }

    pub fn cancel(&self, ticket: &str) {
        self.state.lock().tickets.remove(ticket);
    }

    pub fn execute(&self, ticket: &str) -> Result<Receipt, String> {
        self.execute_confirmed(ticket, false)
    }

    pub fn execute_confirmed(&self, ticket: &str, confirm_guard: bool) -> Result<Receipt, String> {
        self.execute_ticket(ticket, None, confirm_guard, || Ok(()))
    }

    fn execute_claimed_confirmed(
        &self,
        ticket: &str,
        origin: &str,
        confirm_guard: bool,
        claim: impl FnOnce() -> Result<(), wire::ClaimFailure>,
    ) -> Result<Receipt, String> {
        self.execute_ticket(ticket, Some(origin), confirm_guard, claim)
    }

    fn execute_ticket(
        &self,
        ticket: &str,
        origin: Option<&str>,
        confirm_guard: bool,
        claim: impl FnOnce() -> Result<(), wire::ClaimFailure>,
    ) -> Result<Receipt, String> {
        let _guard = self
            .operations
            .try_lock()
            .ok_or("有另一张本机清理单正在处理")?;
        let pending = {
            let mut state = self.state.lock();
            let Some(peek) = state.tickets.get(ticket) else {
                return Err("清理确认无效或已使用".into());
            };
            let target_label = format!("offer:{}", peek.id);
            let file_count = peek.files.len();
            let needs_confirm = peek.requires_guard_confirm;
            match self.guard.evaluate_clean(file_count, confirm_guard) {
                GuardVerdict::Block { reason, flags } => {
                    state.tickets.remove(ticket);
                    self.guard.record_event(
                        "clean",
                        "clean_execute",
                        None,
                        &target_label,
                        flags,
                        "block",
                        &reason,
                    );
                    return Err(reason);
                }
                GuardVerdict::Confirm { warnings } => {
                    let message = format!("需要显式二次确认：{}", warnings.join("；"));
                    self.guard.record_event(
                        "clean",
                        "clean_execute",
                        None,
                        &target_label,
                        vec!["bulk_or_rapid_clean".into()],
                        "confirm",
                        &message,
                    );
                    return Err(message);
                }
                GuardVerdict::Allow if needs_confirm && !confirm_guard => {
                    let message = "需要显式二次确认：本批次命中门卫风控提醒".to_owned();
                    self.guard.record_event(
                        "clean",
                        "clean_execute",
                        None,
                        &target_label,
                        vec!["bulk_or_rapid_clean".into()],
                        "confirm",
                        &message,
                    );
                    return Err(message);
                }
                GuardVerdict::Allow => {}
            }
            state.tickets.remove(ticket).ok_or("清理确认无效或已使用")?
        };
        let (_, version) = self.policy()?;
        if version != pending.version
            || Instant::now() >= pending.expires
            || origin.is_some_and(|origin| origin != pending.origin)
            || origin.is_some() != pending.remote.is_some()
        {
            return Err("清理确认已过期或授权已撤回".into());
        }
        if self.load(&pending.origin, &pending.id)?.is_some() {
            return Err("已处理过这张清理金卡".into());
        }
        // Pin the preview handles until the move ends so a replaced inode cannot be recycled.
        for (entry, _) in &pending.files {
            let file = source(&entry.target.path)
                .and_then(|path| path.open(false))
                .map_err(|_| "清理目标无法安全重开")?;
            paths::verify(&file, entry.identity, &entry.target.blake2b)?;
        }
        let batch = random_token::<16>().map_err(|_| "隔离目录编号不可生成")?;
        let mut journal = Journal {
            origin: pending.origin,
            id: pending.id,
            batch,
            entries: pending
                .files
                .iter()
                .map(|(entry, _)| entry.clone())
                .collect(),
            stage: Stage::Prepared,
            delivered: false,
            remote: pending.remote,
            authorization: Some(version),
        };
        let key = self.key(&journal);
        self.write_manifests(&journal)?;
        self.save(&key, &journal)?;
        if let Err(error) = claim() {
            if !error.may_have_claimed {
                journal.remote = None;
            }
            journal.decline();
            self.save(&key, &journal)?;
            return Err(error.message);
        }
        let moved = self.move_batch(&journal);
        if let Err(error) = moved {
            let rollback = self.restore(&journal);
            return if rollback.is_ok() {
                journal.decline();
                self.save(&key, &journal)?;
                Err(error)
            } else {
                Err(format!(
                    "{error}。部分文件仍在隔离目录，可从本机清理记录继续恢复。"
                ))
            };
        }
        journal.stage = Stage::Moved;
        self.save(&key, &journal)?;
        let receipt = journal.receipt().ok_or("清理记录尚无收据")?;
        let flags = if confirm_guard {
            vec!["bulk_or_rapid_clean".into(), "user_confirmed".into()]
        } else {
            vec![]
        };
        self.guard.record_event(
            "clean",
            "clean_execute",
            None,
            &format!("offer:{}", receipt.id),
            flags,
            "allow",
            &format!("已安全挪入同盘待删除区（{} 个文件）", receipt.files),
        );
        Ok(receipt)
    }

    fn entries(
        &self,
        policy: &Settings,
        offer: &Offer,
        version: u64,
    ) -> Result<Vec<(Entry, cap_std::fs::File)>, String> {
        let mut names = BTreeSet::new();
        let mut result = Vec::new();
        for (i, target) in offer.targets.iter().enumerate() {
            self.require_version(version)?;
            let root = policy
                .roots
                .iter()
                .filter(|root| target.path.starts_with(root) && target.path != **root)
                .max_by_key(|root| root.components().count())
                .ok_or("清理目标不在授权白名单")?;
            if !safe_absolute(&target.path)
                || !names.insert(&target.path)
                || !digest_valid(&target.blake2b)
            {
                return Err("清理目标路径或 BLAKE2b 校验格式无效".into());
            }
            let file = source(&target.path)
                .and_then(|path| path.open(false))
                .map_err(|_| "清理目标含链接、Git 工作区或受保护路径")?;
            let identity = paths::verify(&file, None, &target.blake2b)?;
            result.push((
                Entry {
                    target: target.clone(),
                    root: root.clone(),
                    stored_as: format!("{i:04}.file"),
                    identity: Some(identity),
                },
                file,
            ));
        }
        Ok(result)
    }

    fn move_batch(&self, journal: &Journal) -> Result<(), String> {
        let revision = journal.authorization.ok_or("清理记录缺少授权版本")?;
        self.require_version(revision)?;
        for entry in &journal.entries {
            self.move_entry(journal, entry)?;
        }
        Ok(())
    }

    fn move_entry(&self, journal: &Journal, entry: &Entry) -> Result<(), String> {
        let identity = entry.identity.ok_or("清理记录缺少文件身份")?;
        let from = source(&entry.target.path).map_err(|_| "目标目录已变化")?;
        let to = quarantined(journal, entry)?;
        move_verified(&from, &to, Some(identity), &entry.target.blake2b)
    }

    pub fn undo(&self, key: &str) -> Result<Receipt, String> {
        let _guard = self
            .operations
            .try_lock()
            .ok_or("有另一张本机清理单正在处理")?;
        let (policy, _) = self.policy()?;
        let mut journal = self.read_journal(key)?.ok_or("本机清理记录不存在")?;
        if journal.stage == Stage::Undone {
            return Err("该批次已恢复".into());
        }
        if journal.entries.iter().any(|entry| {
            !policy.roots.contains(&entry.root) || !entry.target.path.starts_with(&entry.root)
        }) {
            return Err("恢复前须重新登记原授权目录".into());
        }
        self.restore(&journal)?;
        if journal.stage == Stage::Prepared {
            journal.decline();
        } else {
            journal.stage = Stage::Undone;
        }
        self.save(key, &journal)?;
        journal.receipt().ok_or_else(|| "清理记录尚无收据".into())
    }

    fn restore(&self, journal: &Journal) -> Result<(), String> {
        let mut blocked = false;
        for entry in journal.entries.iter().rev() {
            let attempt: Result<(), String> = (|| {
                let from = quarantined(journal, entry)?;
                let to = source(&entry.target.path).map_err(|_| "原目录无法安全打开")?;
                if !from.exists().map_err(|_| "隔离文件状态不可读")? {
                    let file = to.open(false).map_err(|_| "请核对清单中的缺失文件")?;
                    return paths::verify(&file, entry.identity, &entry.target.blake2b).map(|_| ());
                }
                move_verified(&from, &to, entry.identity, &entry.target.blake2b)
            })();
            blocked |= attempt.is_err();
        }
        if blocked {
            Err("有文件无法恢复，隔离副本留在清单标明的位置".into())
        } else {
            Ok(())
        }
    }

    pub fn undoable(&self) -> Result<Vec<UndoItem>, String> {
        Ok(self
            .journals()?
            .into_iter()
            .filter(|(_, record)| record.stage != Stage::Undone)
            .map(|(key, record)| UndoItem {
                key,
                id: record.id,
                paths: record
                    .entries
                    .into_iter()
                    .map(|entry| entry.target.path)
                    .collect(),
            })
            .collect())
    }

    pub fn pending_receipts(&self, origin: &str) -> Result<Vec<(String, Receipt)>, String> {
        Ok(self
            .journals()?
            .into_iter()
            .filter_map(|(key, journal)| {
                if journal.origin == origin && !journal.delivered {
                    Some((key, journal.receipt()?))
                } else {
                    None
                }
            })
            .collect())
    }

    pub fn mark_delivered(&self, key: &str, state: ResultState) -> Result<(), String> {
        let _guard = self.operations.lock();
        let mut record = self.read_journal(key)?.ok_or("本机清理记录不存在")?;
        if record
            .receipt()
            .is_some_and(|receipt| receipt.state == state)
        {
            record.delivered = true;
            self.save(key, &record)?;
        }
        Ok(())
    }

    fn write_manifests(&self, journal: &Journal) -> Result<(), String> {
        let roots: BTreeSet<_> = journal.entries.iter().map(|entry| &entry.root).collect();
        for root in roots {
            let dir =
                trash_base(root, &journal.batch, true).map_err(|_| "同盘待删除目录不可安全创建")?;
            let mut options = cap_std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            let file = dir
                .open_with("清单.txt", &options)
                .map_err(|_| "无法创建清单.txt")?;
            let list: Vec<_> = journal
                .entries
                .iter()
                .filter(|entry| &entry.root == root)
                .collect();
            serde_json::to_writer_pretty(&file, &list).map_err(|_| "无法写入清单.txt")?;
            file.sync_all().map_err(|_| "无法同步清单.txt")?;
        }
        Ok(())
    }

    fn policy(&self) -> Result<(Settings, u64), String> {
        let state = self.state.lock();
        if !state.settings.enabled {
            return Err("本机文件清理未授权".into());
        }
        Ok((state.settings.clone(), state.version))
    }

    fn require_version(&self, version: u64) -> Result<(), String> {
        let state = self.state.lock();
        if !state.settings.enabled || version != state.version {
            Err("本机清理授权已撤回".into())
        } else {
            Ok(())
        }
    }

    fn journals(&self) -> Result<Vec<(String, Journal)>, String> {
        let mut result = Vec::new();
        for entry in fs::read_dir(self.dir.join("journal")).map_err(|_| "清理记录目录不可读")?
        {
            let entry = entry.map_err(|_| "清理记录不可读")?;
            let path = entry.path();
            if let Some(key) = path
                .file_stem()
                .and_then(|key| key.to_str())
                .filter(|name| valid_key(name))
                && let Some(journal) = self.read_journal(key)?
            {
                result.push((key.to_owned(), journal));
            }
        }
        Ok(result)
    }

    fn read_journal(&self, key: &str) -> Result<Option<Journal>, String> {
        if !valid_key(key) {
            return Err("清理记录编号无效".into());
        }
        let record: Option<Journal> = read_file(
            &self.dir.join("journal").join(format!("{key}.json")),
            96 * 1024,
        )?;
        if let Some(journal) = &record
            && (self.key(journal) != key
                || journal.batch.len() != 32
                || !journal.batch.bytes().all(|b| b.is_ascii_hexdigit())
                || journal.entries.len() > MAX_TARGETS
                || journal.entries.iter().enumerate().any(|(i, entry)| {
                    entry.stored_as != format!("{i:04}.file")
                        || !safe_root(&entry.root)
                        || !safe_absolute(&entry.target.path)
                        || !entry.target.path.starts_with(&entry.root)
                        || !digest_valid(&entry.target.blake2b)
                        || (journal.authorization.is_some() && entry.identity.is_none())
                }))
        {
            return Err("清理记录内容或路径无效".into());
        }
        Ok(record)
    }

    fn key(&self, journal: &Journal) -> String {
        key(&journal.origin, &journal.id)
    }
    fn load(&self, origin: &str, id: &str) -> Result<Option<Journal>, String> {
        self.read_journal(&key(origin, id))
    }
    fn save(&self, key: &str, journal: &Journal) -> Result<(), String> {
        save_file(
            &self.dir.join("journal").join(format!("{key}.json")),
            journal,
        )
    }
}

impl Journal {
    fn decline(&mut self) {
        self.stage = Stage::Undone;
        self.remote = self.remote.as_ref().and_then(wire::ReceiptWire::declined);
        self.delivered = self.remote.is_none();
    }

    fn receipt(&self) -> Option<Receipt> {
        let state = match self.stage {
            Stage::Prepared => return None,
            Stage::Moved => ResultState::Moved,
            Stage::Undone => ResultState::Undone,
        };
        Some(Receipt {
            id: self.id.clone(),
            files: self.entries.len(),
            state,
        })
    }
}

fn key(origin: &str, id: &str) -> String {
    let mut hash = Blake2b512::new();
    hash.update(origin.as_bytes());
    hash.update([0]);
    hash.update(id.as_bytes());
    hex::encode(&hash.finalize()[..32])
}

fn valid_key(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}
fn digest_valid(value: &str) -> bool {
    value.len() == 128 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn safe_root(root: &Path) -> bool {
    let home =
        std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
    safe_absolute(root) && home.as_deref().is_none_or(|home| !home.starts_with(root))
}

fn quarantined(journal: &Journal, entry: &Entry) -> Result<Located, String> {
    Ok(Located {
        dir: trash_base(&entry.root, &journal.batch, false).map_err(|_| "隔离目录不可访问")?,
        name: entry.stored_as.clone().into(),
    })
}

fn save_file(path: &Path, value: &impl Serialize) -> Result<(), String> {
    let parent = path.parent().ok_or("本机状态目录无效")?;
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|_| "本机状态文件不可创建")?;
    serde_json::to_writer(&mut temp, value).map_err(|_| "本机状态文件不可写")?;
    temp.as_file()
        .sync_all()
        .map_err(|_| "本机状态文件无法同步")?;
    temp.persist(path).map_err(|_| "本机状态无法保存")?;
    #[cfg(unix)]
    fs::File::open(parent)
        .and_then(|dir| dir.sync_all())
        .map_err(|_| "本机状态目录无法同步")?;
    Ok(())
}

fn read_file<T: serde::de::DeserializeOwned>(
    path: &Path,
    size: usize,
) -> Result<Option<T>, String> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    no_follow(&mut options);
    let mut input = match options.open(path) {
        Ok(file) if file.metadata().is_ok_and(|meta| meta.is_file()) => {
            file.take((size + 1) as u64)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        _ => return Err("本机清理状态不可安全读取".into()),
    };
    let mut bytes = Vec::new();
    input
        .read_to_end(&mut bytes)
        .map_err(|_| "本机清理记录不可读取")?;
    if bytes.len() > size {
        return Err("本机清理记录超过上限".into());
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| "本机清理记录损坏".into())
}

fn no_follow(options: &mut fs::OpenOptions) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
}

#[cfg(test)]
mod tests;
