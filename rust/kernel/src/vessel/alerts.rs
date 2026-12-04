use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, atomic::{AtomicU64, Ordering}},
};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use vessel_intel::{Error, Privacy, Result};

use crate::{fleet, py, sign, web::Rendered};

const SNAPSHOT_LIMIT: u64 = 2 << 20;
pub(crate) const REPORT_LIMIT: usize = 64 << 10;
const OFFLINE_AFTER: i64 = 15 * 60;
const SAMPLE_SKEW: u64 = 5 * 60;

/// 舰艇自己那台机器（`host.rs` 上报）。成员账号都以小写字母开头，占不了 `_vessel`；
/// 它不属于任何成员，所以告警只给管理员。
pub(crate) const HOST_MEMBER: &str = "_vessel";
pub(crate) const HOST_DEVICE: &str = "host";

fn is_host(name: &str) -> bool {
    name.split_once(':') == Some((HOST_MEMBER, HOST_DEVICE))
}

enum ParsedSnapshot {
    Modern { snapshot: Snapshot, fetched_at: i64 },
    Legacy { value: Value, fetched_at: f64 },
}

struct CachedView {
    valid_from: i64,
    valid_until: i64,
    value: Arc<Value>,
    rendered: Arc<Rendered>,
}

#[derive(Default)]
struct FleetCache {
    version: u64,
    stamp: Option<py::FileStamp>,
    parsed: Option<Arc<ParsedSnapshot>>,
    projected: Option<CachedView>,
}

pub(crate) struct Fleet {
    db: PathBuf,
    snapshot: PathBuf,
    privacy: Privacy,
    version: AtomicU64,
    cache: Mutex<FleetCache>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status { Online, Offline, Degraded, Unknown }

#[derive(Clone, Copy, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum ServiceStatus { Running, Down, Degraded, Unknown }

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Durability { Confirmed, PendingDirectorySync }

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Disk {
    id: Option<String>,
    used_pct: Option<f64>,
    used: Option<i64>,
    total: Option<i64>,
    free: Option<i64>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Service {
    id: String,
    status: ServiceStatus,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    status: Status,
    sampled_at: Option<i64>,
    #[serde(default)]
    disks: Vec<Disk>,
    #[serde(default)]
    services: Vec<Service>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Entry {
    member: String,
    status: Status,
    collected_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    sampled_at: Option<i64>,
    disks: Vec<Value>,
    cards: Vec<Card>,
}

impl Entry {
    fn reachable(&self, now: i64) -> Option<bool> {
        if now.saturating_sub(self.collected_at) >= OFFLINE_AFTER { return Some(false); }
        match self.status { Status::Online | Status::Degraded => Some(true), Status::Offline => Some(false), Status::Unknown => None }
    }
}

#[derive(Clone, Deserialize, Serialize)]
struct Card {
    id: String,
    kind: String,
    level: String,
    item: String,
    since: i64,
    used_pct: Option<f64>,
}

impl Card {
    fn new(kind: &str, level: &str, item: &str, since: i64, used_pct: Option<f64>) -> Self {
        Self { id: sign::hex(&sign::random(16)), kind: kind.into(), level: level.into(), item: item.into(), since, used_pct }
    }

    fn same_signal(&self, previous: &Self) -> bool {
        self.kind == previous.kind && self.level == previous.level && self.item == previous.item
    }
}

#[derive(Clone, Deserialize, Serialize)]
struct Snapshot {
    vessel_fleet: u8,
    env: BTreeMap<String, Entry>,
}

impl Default for Snapshot {
    fn default() -> Self { Self { vessel_fleet: 1, env: BTreeMap::new() } }
}

fn discard_transport_fields(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            fields.retain(|key, _| !matches!(key.to_ascii_lowercase().as_str(),
                "ip" | "ips" | "addresses" | "hostname" | "host_name" | "username" | "user_name" | "user"
                | "path" | "mount" | "localpath" | "local_path"));
            fields.values_mut().for_each(discard_transport_fields);
        }
        Value::Array(rows) => rows.iter_mut().for_each(discard_transport_fields),
        _ => {}
    }
}

fn check_metadata(privacy: &Privacy, value: &Value, foreign: &[String]) -> Result<()> {
    match value {
        Value::Object(fields) => {
            for (key, child) in fields {
                let lower = key.to_ascii_lowercase();
                if matches!(lower.as_str(), "authorization" | "cookie" | "password" | "token" | "secret"
                    | "api_key" | "access_token" | "refresh_token" | "private_key" | "credentials")
                    || super::paths::sensitive_component(&lower)
                { return Err(Error::Forbidden); }
                privacy.check(key, &[])?;
                if key == "status" && matches!(child.as_str(), Some("online" | "offline" | "degraded" | "unknown" | "running" | "down")) {
                    continue;
                }
                check_metadata(privacy, child, foreign)?;
            }
        }
        Value::Array(rows) => {
            for row in rows { check_metadata(privacy, row, foreign)?; }
        }
        Value::String(text) => privacy.check(text, foreign)?,
        _ => {}
    }
    Ok(())
}

fn label(value: &str) -> bool {
    (1..=32).contains(&value.len()) && value.as_bytes()[0].is_ascii_alphanumeric()
        && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn sanitize(privacy: &Privacy, mut raw: Value, foreign: &[String]) -> Result<(Status, Option<i64>, Vec<Value>, Vec<Service>)> {
    discard_transport_fields(&mut raw);
    check_metadata(privacy, &raw, foreign)?;
    let report: Report = serde_json::from_value(raw).map_err(|_| Error::Invalid)?;
    if report.disks.len() > 32 || report.services.len() > 64 { return Err(Error::Invalid); }
    let mut disk_ids = BTreeSet::new();
    let mut disks = Vec::with_capacity(report.disks.len());
    for (n, disk) in report.disks.into_iter().enumerate() {
        let id = disk.id.unwrap_or_else(|| format!("disk-{}", n + 1));
        if !label(&id) || !disk_ids.insert(id.clone()) { return Err(Error::Invalid); }
        let row = json!({"mount":id,"used_pct":disk.used_pct,"used":disk.used,"total":disk.total,"free":disk.free});
        disks.push(fleet::disk(&row).ok_or(Error::Invalid)?);
    }
    let mut service_ids = BTreeSet::new();
    if report.services.iter().any(|s| !label(&s.id) || !service_ids.insert(&s.id)) { return Err(Error::Invalid); }
    Ok((report.status, report.sampled_at, disks, report.services))
}

fn signals(status: Status, disks: &[Value], services: &[Service], now: i64) -> Vec<Card> {
    let mut cards = Vec::new();
    for row in disks {
        let Some(pct) = row["used_pct"].as_f64().filter(|pct| *pct >= 90.0) else { continue; };
        let level = if pct >= 95.0 { "critical" } else { "warning" };
        cards.push(Card::new("disk", level, row["mount"].as_str().unwrap_or("disk"), now, Some(pct)));
    }
    for service in services {
        let level = match service.status {
            ServiceStatus::Down => "critical",
            ServiceStatus::Degraded => "warning",
            _ => continue,
        };
        cards.push(Card::new("service", level, &service.id, now, None));
    }
    if status != Status::Online {
        cards.push(Card::new("device", "warning", "health", now, None));
    }
    cards
}

fn open_snapshot(path: &Path) -> Result<Option<(fs::File, py::FileStamp, f64)>> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    #[cfg(not(unix))]
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => return Err(Error::Storage),
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(Error::Storage),
    }
    let file = match opts.open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(Error::Storage),
    };
    let meta = file.metadata().map_err(|_| Error::Storage)?;
    if !meta.is_file() || meta.len() > SNAPSHOT_LIMIT { return Err(Error::Storage); }
    let stamp = py::file_stamp(&meta);
    let at = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
    Ok(Some((file, stamp, at.map_or(0.0, |d| d.as_secs_f64()))))
}

fn read_snapshot_file(file: fs::File) -> Result<Value> {
    let mut raw = Vec::new();
    file.take(SNAPSHOT_LIMIT + 1).read_to_end(&mut raw).map_err(|_| Error::Storage)?;
    if raw.len() as u64 > SNAPSHOT_LIMIT { return Err(Error::Storage); }
    let value: Value = serde_json::from_slice(&raw).map_err(|_| Error::Storage)?;
    if !value.is_object() { return Err(Error::Storage); }
    Ok(value)
}

fn read_snapshot(path: &Path) -> Result<Option<(Value, f64)>> {
    let Some((file, _, at)) = open_snapshot(path)? else { return Ok(None); };
    Ok(Some((read_snapshot_file(file)?, at)))
}

fn render_value(value: Value) -> (Arc<Value>, Arc<Rendered>) {
    let text = py::py_json(&value);
    let tag = sign::hex(&Sha256::digest(text.as_bytes())[..10]);
    (Arc::new(value), Arc::new(Rendered::new(text, format!("W/\"{tag}\""))))
}

fn empty_fleet() -> (Arc<Value>, Arc<Rendered>) {
    static EMPTY: LazyLock<(Arc<Value>, Arc<Rendered>)> = LazyLock::new(|| {
        render_value(fleet::snapshot(&Value::Null, 0.0, true))
    });
    (EMPTY.0.clone(), EMPTY.1.clone())
}

#[cfg(unix)]
fn sync_directory(dir: &Path) -> io::Result<()> { fs::File::open(dir)?.sync_all() }

#[cfg(not(unix))]
fn sync_directory(_dir: &Path) -> io::Result<()> { Ok(()) }

fn directory_durability(dir: &Path, sync_dir: impl FnOnce(&Path) -> io::Result<()>) -> Durability {
    if sync_dir(dir).is_ok() { Durability::Confirmed } else { Durability::PendingDirectorySync }
}

fn replace_snapshot(path: &Path, value: &Value, sync_dir: impl FnOnce(&Path) -> io::Result<()>) -> Result<(Durability, Option<py::FileStamp>)> {
    let bytes = serde_json::to_vec(value).map_err(|_| Error::Storage)?;
    if bytes.len() as u64 > SNAPSHOT_LIMIT { return Err(Error::Unavailable); }
    let dir = path.parent().ok_or(Error::Storage)?;
    let temporary = dir.join(format!(".fleet-{}.tmp", sign::hex(&sign::random(16))));
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    opts.mode(0o600);
    let mut file = opts.open(&temporary).map_err(|_| Error::Storage)?;
    let outcome = (|| {
        file.write_all(&bytes)?;
        file.sync_all()?;
        #[cfg(not(unix))]
        drop(file);
        fs::rename(&temporary, path)?;
        // Stamp the inode we published after the rename changes its ctime.
        #[cfg(unix)]
        let stamp = file.metadata().ok().map(|meta| py::file_stamp(&meta));
        #[cfg(not(unix))]
        let stamp = None;
        Ok::<_, io::Error>(stamp)
    })();
    let stamp = outcome.map_err(|_| {
        let _ = fs::remove_file(temporary);
        Error::Storage
    })?;
    Ok((directory_durability(dir, sync_dir), stamp))
}

fn safe_legacy(value: &Value, privacy: &Privacy) -> Value {
    let mut machines = Vec::new();
    let mut env = serde_json::Map::new();
    for row in fleet::devices(value) {
        let Some(name) = row["name"].as_str().filter(|name| label(name) && privacy.check(name, &[]).is_ok()) else { continue; };
        let reachable = match row["status"].as_str() { Some("online") => Some(true), Some("offline") => Some(false), _ => None };
        machines.push(json!({"name":name,"reachable":reachable,"self":row["hub"]}));
        let mut disks = row["disks"].clone();
        for (n, disk) in disks.as_array_mut().into_iter().flatten().enumerate() {
            disk["mount"] = json!(format!("disk-{}", n + 1));
        }
        env.insert(name.into(), json!({"collected_at":row["collected_at"],"disks":disks}));
    }
    json!({"machines":machines,"env":env})
}

impl Snapshot {
    fn read(path: &Path, privacy: &Privacy) -> Result<Option<Self>> {
        let Some((value, _)) = read_snapshot(path)? else { return Ok(None); };
        if value.get("vessel_fleet").is_none() { return Ok(None); }
        Self::decode(value, privacy).map(Some)
    }

    fn decode(value: Value, privacy: &Privacy) -> Result<Self> {
        if value["vessel_fleet"] != 1 { return Err(Error::Storage); }
        let mut snapshot: Self = serde_json::from_value(value).map_err(|_| Error::Storage)?;
        for (name, row) in &mut snapshot.env {
            let (member, device) = name.split_once(':').ok_or(Error::Storage)?;
            if member != row.member || privacy.check(member, &[]).is_err() || privacy.check(device, &[]).is_err() {
                return Err(Error::Storage);
            }
            row.disks.retain_mut(|disk| {
                let Some(clean) = disk["mount"].as_str().filter(|id| label(id) && privacy.check(id, &[]).is_ok())
                    .and_then(|_| fleet::disk(disk)) else { return false; };
                *disk = clean;
                true
            });
        }
        Ok(snapshot)
    }

    fn projection(&self, now: i64) -> Value {
        let machines: Vec<_> = self.env.iter().map(|(name, row)| {
            json!({"name":name,"reachable":row.reachable(now)})
        }).collect();
        json!({"vessel_fleet":self.vessel_fleet,"machines":machines,"env":self.env})
    }

    fn view(&self, now: i64, fetched_at: i64) -> CachedView {
        let mut valid_from = i64::MIN;
        let mut valid_until = i64::MAX;
        let devices = self.env.iter().map(|(name, row)| {
            if let Some(cutoff) = row.collected_at.checked_add(OFFLINE_AFTER) {
                if now >= cutoff { valid_from = valid_from.max(cutoff); }
                else { valid_until = valid_until.min(cutoff); }
            }
            fleet::projected_device(name, row.reachable(now), is_host(name), Some(row.collected_at as f64), &row.disks)
        }).collect();
        let (value, rendered) = render_value(fleet::device_view(fetched_at as f64, true, devices));
        CachedView { valid_from, valid_until, value, rendered }
    }

    fn visible(&self, member: &str, owner: bool, now: i64) -> Vec<(&str, Card)> {
        let mut visible = Vec::new();
        for (name, entry) in &self.env {
            if !owner && entry.member != member { continue; }
            visible.extend(entry.cards.iter().cloned().map(|card| (name.as_str(), card)));
            let since = entry.collected_at.saturating_add(OFFLINE_AFTER);
            if now >= since {
                let id = vessel_intel::digest(&format!("offline:{name}:{since}"))[..32].to_owned();
                visible.push((name, Card { id, kind: "offline".into(), level: "critical".into(),
                    item: "connection".into(), since, used_pct: None }));
            }
        }
        visible
    }
}

impl Fleet {
    pub(crate) fn new(db: &Path, state: &Path, fingerprints: Vec<String>) -> Result<Self> {
        super::db::open(db)?.execute_batch("CREATE TABLE IF NOT EXISTS vessel_fleet_acks (
            id TEXT PRIMARY KEY, acknowledged_by TEXT NOT NULL, acknowledged_at INTEGER NOT NULL
        )")?;
        let fleet = Self {
            db: db.to_owned(),
            snapshot: state.join("fleet.json"),
            privacy: Privacy::new(fingerprints),
            version: AtomicU64::new(0),
            cache: Mutex::new(FleetCache::default()),
        };
        if let Ok(Some((raw, _))) = read_snapshot(&fleet.snapshot) && raw.get("vessel_fleet").is_none() {
            let safe = safe_legacy(&raw, &fleet.privacy);
            if raw != safe
                && matches!(replace_snapshot(&fleet.snapshot, &safe, sync_directory)?.0, Durability::PendingDirectorySync)
            {
                eprintln!("旧舰队快照已清洗，目录同步待确认");
            }
        }
        Ok(fleet)
    }

    fn publish(&self, stamp: Option<py::FileStamp>, parsed: Arc<ParsedSnapshot>, projected: CachedView) {
        let mut cache = self.cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let version = self.version.fetch_add(1, Ordering::Release).wrapping_add(1);
        *cache = FleetCache { version, stamp, parsed: Some(parsed), projected: Some(projected) };
        self.cache.clear_poison();
    }

    fn load_cached(&self) -> Result<Option<(u64, py::FileStamp, Arc<ParsedSnapshot>)>> {
        let ver = self.version.load(Ordering::Acquire);
        let Some((file, stamp, at)) = open_snapshot(&self.snapshot)? else {
            let mut g = self.cache.lock().map_err(|_| Error::Unavailable)?;
            if self.version.load(Ordering::Acquire) == ver && (g.stamp.is_some() || g.parsed.is_some()) {
                *g = FleetCache::default();
                self.version.fetch_add(1, Ordering::Release);
            }
            return Ok(None);
        };
        {
            let g = self.cache.lock().map_err(|_| Error::Unavailable)?;
            if g.version == ver && g.stamp == Some(stamp) && let Some(parsed) = &g.parsed {
                return Ok(Some((ver, stamp, parsed.clone())));
            }
        }
        let raw = read_snapshot_file(file)?;
        let parsed = if raw.get("vessel_fleet").is_none() {
            Arc::new(ParsedSnapshot::Legacy { value: safe_legacy(&raw, &self.privacy), fetched_at: at })
        } else {
            let snapshot = Snapshot::decode(raw, &self.privacy)?;
            let fetched_at = snapshot.env.values().map(|row| row.collected_at).max().unwrap_or_default();
            Arc::new(ParsedSnapshot::Modern { snapshot, fetched_at })
        };
        let mut g = self.cache.lock().map_err(|_| Error::Unavailable)?;
        if self.version.load(Ordering::Acquire) == ver {
            g.version = ver;
            g.stamp = Some(stamp);
            g.parsed = Some(parsed.clone());
            g.projected = None;
        }
        Ok(Some((ver, stamp, parsed)))
    }

    pub(crate) fn report(&self, member: &str, device: &str, raw: Value, foreign: &[String], now: i64) -> Result<Value> {
        self.report_with_sync(member, device, raw, foreign, now, sync_directory)
    }

    /// 舰艇报自己那台，和成员的上报一样要拿着成员写锁。快照还是旧格式时不报（回 `None`）：
    /// 旧的设备清单留着，等成员的舰桥第一次上报把它换成新格式。
    pub(crate) fn report_host(&self, raw: Value, now: i64) -> Result<Option<Value>> {
        if matches!(self.load_cached()?.as_ref().map(|(_, _, parsed)| parsed.as_ref()), Some(ParsedSnapshot::Legacy { .. })) {
            return Ok(None);
        }
        self.report(HOST_MEMBER, HOST_DEVICE, raw, &[], now).map(Some)
    }

    /// 舰艇不再报自己那台时把它去掉，免得一刻钟后变成「设备长时间未报到」。要拿着成员写锁。
    pub(crate) fn forget_host(&self, now: i64) -> Result<bool> {
        let mut snapshot = match self.load_cached()?.as_ref().map(|(_, _, parsed)| parsed.as_ref()) {
            Some(ParsedSnapshot::Modern { snapshot, .. }) => snapshot.clone(),
            _ => return Ok(false),
        };
        if snapshot.env.remove(&format!("{HOST_MEMBER}:{HOST_DEVICE}")).is_none() { return Ok(false); }
        let fetched_at = snapshot.env.values().map(|row| row.collected_at).max().unwrap_or_default();
        let projected = snapshot.view(now, fetched_at);
        let (_, stamp) = replace_snapshot(&self.snapshot, &snapshot.projection(now), sync_directory)?;
        self.publish(stamp, Arc::new(ParsedSnapshot::Modern { snapshot, fetched_at }), projected);
        Ok(true)
    }

    fn report_with_sync(&self, member: &str, device: &str, raw: Value, foreign: &[String], now: i64,
        sync_dir: impl FnOnce(&Path) -> io::Result<()>) -> Result<Value> {
        let name = format!("{member}:{device}");
        self.privacy.check(member, foreign)?;
        self.privacy.check(device, foreign)?;
        let (status, sampled_at, disks, services) = sanitize(&self.privacy, raw, foreign)?;
        if sampled_at.is_some_and(|timestamp| timestamp < 0 || now.abs_diff(timestamp) > SAMPLE_SKEW) {
            return Err(Error::Invalid);
        }
        // All reporters hold the shared member write lock through the atomic replacement.
        let mut snapshot = match self.load_cached()?.as_ref().map(|(_, _, parsed)| parsed.as_ref()) {
            Some(ParsedSnapshot::Modern { snapshot, .. }) => snapshot.clone(),
            _ => Snapshot::default(),
        };
        let mut cards = signals(status, &disks, &services, now);
        let previous = snapshot.env.get(&name);
        if let Some(previous) = previous {
            if sampled_at.zip(previous.sampled_at).is_some_and(|(sample, last)| sample <= last) {
                let parent = self.snapshot.parent().ok_or(Error::Storage)?;
                let durability = directory_durability(parent, sync_dir);
                return Ok(json!({"ok":true,"device":name,"collected_at":previous.collected_at,"ignored":true,"durability":durability}));
            }
            for card in &mut cards {
                if let Some(prior) = previous.cards.iter().find(|prior| card.same_signal(prior)) {
                    card.id.clone_from(&prior.id);
                    card.since = prior.since;
                }
            }
        }
        let collected_at = previous.map_or(now, |row| now.max(row.collected_at));
        let sampled_at = sampled_at.or_else(|| previous.and_then(|row| row.sampled_at));
        snapshot.env.insert(name.clone(), Entry { member: member.into(), status, collected_at, sampled_at, disks, cards });
        let fetched_at = snapshot.env.values().map(|row| row.collected_at).max().unwrap_or_default();
        let projected = snapshot.view(now, fetched_at);
        let (durability, stamp) = replace_snapshot(&self.snapshot, &snapshot.projection(now), sync_dir)?;
        self.publish(stamp, Arc::new(ParsedSnapshot::Modern { snapshot, fetched_at }), projected);
        Ok(json!({"ok":true,"device":name,"collected_at":collected_at,"durability":durability}))
    }

    /// 预序列化舰队视图：未变更且未跨过离线阈值时间窗时直接复用缓存的 `Value` 与 `Rendered` 字节。
    pub(crate) fn view_rendered(&self, now: i64) -> Result<(Arc<Value>, Arc<Rendered>)> {
        let Some((ver, stamp, parsed)) = self.load_cached()? else {
            return Ok(empty_fleet());
        };
        {
            let g = self.cache.lock().map_err(|_| Error::Unavailable)?;
            if g.version == ver && g.stamp == Some(stamp)
                && let Some(proj) = &g.projected
                && proj.valid_from <= now && now < proj.valid_until
            {
                return Ok((proj.value.clone(), proj.rendered.clone()));
            }
        }
        let projected = match parsed.as_ref() {
            ParsedSnapshot::Legacy { value, fetched_at } => {
                let (value, rendered) = render_value(fleet::snapshot(value, *fetched_at, true));
                CachedView { valid_from: i64::MIN, valid_until: i64::MAX, value, rendered }
            }
            ParsedSnapshot::Modern { snapshot, fetched_at } => snapshot.view(now, *fetched_at),
        };
        let response = (projected.value.clone(), projected.rendered.clone());
        let mut g = self.cache.lock().map_err(|_| Error::Unavailable)?;
        if self.version.load(Ordering::Acquire) == ver && g.version == ver && g.stamp == Some(stamp) {
            g.projected = Some(projected);
        }
        Ok(response)
    }

    #[cfg(test)]
    pub(crate) fn view(&self, now: i64) -> Result<Value> {
        Ok((*self.view_rendered(now)?.0).clone())
    }

    pub(crate) fn cards(&self, member: &str, owner: bool, now: i64) -> Result<Value> {
        let loaded = self.load_cached()?;
        let empty = Snapshot::default();
        let snapshot = match loaded.as_ref().map(|(_, _, p)| p.as_ref()) {
            Some(ParsedSnapshot::Modern { snapshot, .. }) => snapshot,
            _ => &empty,
        };
        let db = super::db::open(&self.db)?;
        let mut out = Vec::new();
        for (device, card) in snapshot.visible(member, owner, now) {
            let ack: Option<i64> = db.query_row("SELECT acknowledged_at FROM vessel_fleet_acks WHERE id=?1",
                [&card.id], |r| r.get(0)).optional()?;
            let title = match card.kind.as_str() {
                "disk" => "磁盘占用过高",
                "service" => "设备服务异常",
                "offline" => "设备长时间未报到",
                _ => "设备健康异常",
            };
            out.push(json!({"card_type":"vessel-device-alert","id":card.id,"device":device,"hub":is_host(device),"kind":card.kind,"title":title,
                "level":card.level,"item":card.item,"since":card.since,"used_pct":card.used_pct,
                "state":if ack.is_some() { "acknowledged" } else { "open" },"acknowledged_at":ack}));
        }
        Ok(json!({"ok":true,"alerts":out}))
    }

    pub(crate) fn ack(&self, member: &str, owner: bool, id: &str, now: i64) -> Result<Value> {
        if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) { return Err(Error::Invalid); }
        let snapshot = Snapshot::read(&self.snapshot, &self.privacy)?.unwrap_or_default();
        if !snapshot.visible(member, owner, now).iter().any(|(_, card)| card.id == id) { return Err(Error::Forbidden); }
        let db = super::db::open(&self.db)?;
        db.execute("INSERT INTO vessel_fleet_acks VALUES (?1,?2,?3) ON CONFLICT(id) DO NOTHING", params![id,member,now])?;
        let at: i64 = db.query_row("SELECT acknowledged_at FROM vessel_fleet_acks WHERE id=?1", [id], |r| r.get(0))?;
        Ok(json!({"ok":true,"id":id,"state":"acknowledged","acknowledged_at":at}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_strips_transport_and_blocks_six_private_categories() {
        let privacy = Privacy::new(vec![vessel_intel::digest("sealed-name")]);
        for text in ["/home/fixture/session", "Authorization: Bearer fixture", "restricted-repo",
                     "personal_session transcript", "private logs", "sealed-name", "neighbour-project"] {
            assert!(matches!(sanitize(&privacy, json!({"status":"online","note":text}), &["neighbour-project".into()]),
                Err(Error::Forbidden)), "{text}");
        }
        assert!(matches!(sanitize(&privacy, json!({"status":"online","cookie":"fixture"}), &[]), Err(Error::Forbidden)));
        let (_, _, disks, _) = sanitize(&privacy, json!({"status":"online","path":"/home/fixture","ip":"192.0.2.3",
            "disks":[{"mount":"/Volumes/store","used_pct":-53.7,"used":100,"total":200}]}), &[]).unwrap();
        assert_eq!(disks[0]["mount"], "disk-1");
        assert!(signals(Status::Online, &disks, &[], 10).is_empty());
        assert_eq!(disks[0]["used_pct"], Value::Null);
        assert_eq!(disks[0]["status"], "unknown");
    }

    #[test]
    fn threshold_ack_recovery_and_offline_are_distinct_incidents() {
        let base = std::env::temp_dir();
        let path = base.join(format!("bridge-vessel-fleet-{}", sign::hex(&sign::random(8))));
        fs::create_dir(&path).unwrap();
        struct Temp(PathBuf);
        impl Drop for Temp { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }
        let _cleanup = Temp(path.clone());
        let app = Fleet::new(&path.join("vessel.db"), &path, vec![]).unwrap();
        let health = |pct| json!({"status":"online","disks":[{"id":"media","used_pct":pct}]});
        let report = |pct, now| app.report("alice", "desk", health(pct), &[], now).unwrap();
        assert_eq!(report(90.0, 100)["durability"], "confirmed");
        let warning = app.cards("alice", false, 100).unwrap()["alerts"][0].clone();
        assert_eq!(warning["level"], "warning");
        let pending = app.report_with_sync("alice", "desk", health(96.0), &[], 101,
            |_| Err(io::Error::other("fixture directory sync failure"))).unwrap();
        assert_eq!(pending["durability"], "pending_directory_sync");
        assert_eq!(app.view(101).unwrap()["devices"][0]["disks"][0]["used_pct"], 96.0);
        let critical = app.cards("alice", false, 101).unwrap()["alerts"][0].clone();
        assert_eq!(critical["level"], "critical");
        assert_ne!(warning["id"], critical["id"]);
        let id = critical["id"].as_str().unwrap();
        assert_eq!(app.ack("bob", false, id, 102), Err(Error::Forbidden));
        let first = app.ack("alice", false, id, 102).unwrap();
        assert_eq!(app.ack("bob", true, id, 103).unwrap(), first);
        assert_eq!(report(97.0, 104)["durability"], "confirmed");
        let repeated = app.cards("alice", false, 104).unwrap()["alerts"][0].clone();
        assert_eq!(repeated["id"], critical["id"]);
        assert_eq!(repeated["since"], critical["since"]);
        assert_eq!(repeated["state"], "acknowledged");
        report(53.0, 105);
        assert_eq!(app.cards("alice", false, 105).unwrap()["alerts"], json!([]));
        let late = 105 + OFFLINE_AFTER;
        assert_eq!(app.cards("alice", false, late).unwrap()["alerts"][0]["kind"], "offline");
        assert_eq!(app.view(late).unwrap()["devices"][0]["status"], "offline");
        report(96.0, late + 1);
        let next = app.cards("alice", false, late + 1).unwrap()["alerts"][0].clone();
        assert_ne!(next["id"], critical["id"]);
        assert_eq!(next["state"], "open");

        let blocked = path.join("blocked");
        fs::create_dir(&blocked).unwrap();
        assert!(matches!(replace_snapshot(&blocked, &json!({}), |_| panic!("replacement never happened")),
            Err(Error::Storage)));
        assert!(blocked.is_dir());
        assert!(!fs::read_dir(&path).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with(".fleet-")));
    }

    #[test]
    fn fleet_view_cache_hits_exact_bytes_and_invalidates_immediately() {
        let base = crate::platform::preferred_tmp_dir();
        let path = base.join(format!("bridge-vessel-fleet-cache-{}", sign::hex(&sign::random(8))));
        fs::create_dir(&path).unwrap();
        struct Temp(PathBuf);
        impl Drop for Temp { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }
        let _cleanup = Temp(path.clone());

        let app = Fleet::new(&path.join("vessel.db"), &path, vec![]).unwrap();
        // Empty fleet reuses the pre-serialized static snapshot.
        let (e1, r1) = app.view_rendered(100).unwrap();
        let (e2, r2) = app.view_rendered(101).unwrap();
        assert!(Arc::ptr_eq(&r1, &r2));
        assert_eq!(r1.body, r2.body);
        assert_eq!(e1["devices"], json!([]));
        assert_eq!(e2["devices"], json!([]));

        // Reporting a device immediately invalidates and serves fresh pre-serialized bytes.
        let health = |pct| json!({"status":"online","disks":[{"id":"data","used_pct":pct}]});
        app.report("alice", "desk", health(42.5), &[], 1000).unwrap();
        let (v1, b1) = app.view_rendered(1000).unwrap();
        let (v2, b2) = app.view_rendered(1000 + OFFLINE_AFTER - 1).unwrap();
        assert!(Arc::ptr_eq(&b1, &b2), "unchanged snapshot inside online window must hit cache");
        assert_eq!(b1.body, b2.body);
        assert_eq!(b1.etag, b2.etag);
        assert_eq!(v1["devices"][0]["status"], "online");
        assert_eq!(v2["devices"][0]["disks"][0]["used_pct"], 42.5);
        assert_eq!(b1.body.as_ref(), py::py_json(&v1).as_bytes());

        // Crossing OFFLINE_AFTER immediately misses projection cache and flips status to offline.
        let (v_off, b_off) = app.view_rendered(1000 + OFFLINE_AFTER).unwrap();
        assert!(!Arc::ptr_eq(&b1, &b_off));
        assert_ne!(b1.body, b_off.body);
        assert_eq!(v_off["devices"][0]["status"], "offline");
        let (_, b_off2) = app.view_rendered(1000 + OFFLINE_AFTER + 60).unwrap();
        assert!(Arc::ptr_eq(&b_off, &b_off2));

        // New report immediately invalidates both parsed snapshot and rendered bytes (0 stale data).
        app.report("alice", "desk", health(81.0), &[], 1000 + OFFLINE_AFTER + 61).unwrap();
        let (v3, b3) = app.view_rendered(1000 + OFFLINE_AFTER + 61).unwrap();
        assert!(!Arc::ptr_eq(&b_off, &b3));
        assert_eq!(v3["devices"][0]["status"], "online");
        assert_eq!(v3["devices"][0]["disks"][0]["used_pct"], 81.0);
        assert_eq!(b3.body.as_ref(), py::py_json(&v3).as_bytes());

        // External file removal immediately invalidates cache back to empty.
        fs::remove_file(path.join("fleet.json")).unwrap();
        let (v_empty, b_empty) = app.view_rendered(1000 + OFFLINE_AFTER + 62).unwrap();
        assert_eq!(v_empty["devices"], json!([]));
        assert_eq!(b_empty.body, r1.body);
    }

    #[test]
    fn vessel_host_is_a_hub_device_that_only_owners_are_alerted_about() {
        let path = crate::platform::preferred_tmp_dir().join(format!("bridge-vessel-host-{}", sign::hex(&sign::random(8))));
        fs::create_dir(&path).unwrap();
        struct Temp(PathBuf);
        impl Drop for Temp { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }
        let _cleanup = Temp(path.clone());
        let app = Fleet::new(&path.join("vessel.db"), &path, vec![]).unwrap();
        let full = json!({"status":"online","sampled_at":100,"disks":[{"id":"data","used_pct":96.0,"used":96,"total":100,"free":4}]});
        assert_eq!(app.report_host(full.clone(), 100).unwrap().unwrap()["device"], "_vessel:host");
        app.report("alice", "desk", json!({"status":"online","disks":[{"id":"data","used_pct":10.0}]}), &[], 100).unwrap();
        let view = app.view(100).unwrap();
        let devices: Vec<_> = view["devices"].as_array().unwrap().iter()
            .map(|d| (d["name"].as_str().unwrap(), d["hub"].as_bool().unwrap())).collect();
        assert_eq!(devices, [("_vessel:host", true), ("alice:desk", false)]);
        let owner = app.cards("boss", true, 100).unwrap()["alerts"].clone();
        assert_eq!((&owner[0]["device"], &owner[0]["hub"], &owner[0]["level"]), (&json!("_vessel:host"), &json!(true), &json!("critical")));
        assert_eq!(app.cards("alice", false, 100).unwrap()["alerts"], json!([]));
        assert_eq!(app.ack("alice", false, owner[0]["id"].as_str().unwrap(), 101), Err(Error::Forbidden));

        assert!(app.forget_host(102).unwrap());
        assert!(!app.forget_host(103).unwrap());
        assert_eq!(app.view(103).unwrap()["devices"].as_array().unwrap().len(), 1);
        assert_eq!(app.cards("boss", true, 103).unwrap()["alerts"], json!([]));
        let late = app.cards("boss", true, 100 + OFFLINE_AFTER).unwrap()["alerts"].clone();
        assert!(late.as_array().unwrap().iter().all(|alert| alert["device"] == "alice:desk"));
        assert!(!fs::read_to_string(path.join("fleet.json")).unwrap().contains(HOST_MEMBER));

        // An old-format snapshot stays until a member's bridge replaces it.
        let legacy = path.join("legacy");
        fs::create_dir(&legacy).unwrap();
        let old = json!({"machines":[{"name":"dev-a","reachable":true}],"env":{"dev-a":{"collected_at":5,"disks":[]}}});
        fs::write(legacy.join("fleet.json"), old.to_string()).unwrap();
        let app = Fleet::new(&legacy.join("vessel.db"), &legacy, vec![]).unwrap();
        assert_eq!(app.report_host(full, 100).unwrap(), None);
        assert!(!app.forget_host(100).unwrap());
        assert_eq!(app.view(100).unwrap()["devices"][0]["name"], "dev-a");
    }
}
