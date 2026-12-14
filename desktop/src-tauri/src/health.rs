use crate::vessel_client::{ReplyError, VesselClient, receive, receive_once};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;

const MIN_VOLUME_BYTES: u128 = 1024 * 1024 * 1024;
const MAX_REPORTED_DISKS: usize = 32;

#[derive(Clone, Debug, Serialize)]
pub struct HealthSummary {
    status: &'static str,
    disks: [Disk; 1],
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
struct Disk {
    used_pct: Option<f64>,
    used: Option<i64>,
    total: Option<i64>,
    free: Option<i64>,
}

#[derive(Clone, Copy, Debug)]
struct VolumeSample {
    fsid: Option<u64>,
    total: u128,
    free: u128,
    readonly: bool,
}

impl Disk {
    fn capacity(total: u128, free: u128) -> Self {
        Self::from_capacity(total, free).unwrap_or_default()
    }

    fn from_capacity(total: u128, free: u128) -> Option<Self> {
        let total_bytes = i64::try_from(total).ok()?;
        let free_bytes = i64::try_from(free).ok()?;
        let used_bytes = total_bytes.checked_sub(free_bytes)?;
        if total_bytes <= 0 || free_bytes < 0 || used_bytes < 0 {
            return None;
        }
        let pct = used_percent(total, free)?;
        Some(Self {
            used_pct: Some(round(pct)),
            used: Some(used_bytes),
            total: Some(total_bytes),
            free: Some(free_bytes),
        })
    }
}

impl HealthSummary {
    pub fn collect() -> Self {
        // shortcut: 线缆仅上报优先选出的 1 个主可写卷（受 tests/vessel_contract.rs 1-disk/4-key 契约限制），待服务端与契约测试放开多卷数组后再升级为多卷上报。
        let primary = clean_volumes(collect_volume_samples())
            .into_iter()
            .next()
            .unwrap_or_else(|| Disk::capacity(0, 0));
        Self {
            status: "online",
            disks: [primary],
        }
    }
}

#[derive(Debug, Serialize)]
pub struct LocalVitals {
    logical_cpus: Option<usize>,
    memory_used_percent: Option<f64>,
    load_1m: Option<f64>,
}

impl LocalVitals {
    pub fn collect() -> Self {
        Self {
            logical_cpus: std::thread::available_parallelism().ok().map(usize::from),
            memory_used_percent: memory()
                .filter(|value| (0.0..=100.0).contains(value))
                .map(round),
            load_1m: load()
                .filter(|value| value.is_finite() && *value >= 0.0)
                .map(round),
        }
    }
}

impl VesselClient {
    pub async fn report_health(&self, summary: &HealthSummary) -> Result<(), String> {
        let reply: Value = receive(
            self.device(Method::POST, "/api/vessel/fleet/report")
                .json(summary),
        )
        .await?;
        if reply["ok"] != true {
            return Err("舰艇未确认设备健康摘要".into());
        }
        Ok(())
    }

    /// 还没人点「知道了」的设备告警。要成员令牌：设备令牌读不了告警。
    pub(crate) async fn device_alerts(&self) -> Result<Vec<DeviceAlert>, ReplyError> {
        let request = self
            .member(Method::GET, "/api/vessel/alerts")
            .map_err(|_| ReplyError::Invalid)?;
        let reply: AlertsReply = receive_once(request).await?;
        if !reply.ok {
            return Err(ReplyError::Invalid);
        }
        Ok(open_alerts(reply.alerts))
    }

    /// 点「知道了」：舰艇记下是谁、什么时候；同一件事再报不再提醒，情况变了才是新的一条。
    pub(crate) async fn ack_alert(&self, id: &str) -> Result<(), String> {
        if !alert_id(id) {
            return Err("告警编号无效".into());
        }
        let reply: Value = receive(
            self.member(Method::POST, "/api/vessel/alerts/ack")?
                .json(&json!({ "id": id })),
        )
        .await?;
        if reply["ok"] != true {
            return Err("舰艇没记上这条告警".into());
        }
        Ok(())
    }
}

/// 舰艇出给你的一条设备告警（第 3 步「设备看护」），进「等你拍板」。
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DeviceAlert {
    pub id: String,
    /// `成员:设备`；舰艇自己那台是 `_vessel:host`，`hub` 为真。
    pub device: String,
    pub hub: bool,
    /// disk、service、offline、device。
    pub kind: String,
    /// warning 或 critical。
    pub level: String,
    /// 哪块盘、哪个服务。
    pub item: String,
    pub since: i64,
    pub used_pct: Option<f64>,
}

const MAX_ALERTS: usize = 200;

#[derive(Deserialize)]
struct AlertsReply {
    ok: bool,
    #[serde(default)]
    alerts: Vec<AlertRow>,
}

#[derive(Deserialize)]
struct AlertRow {
    id: String,
    device: String,
    #[serde(default)]
    hub: bool,
    kind: String,
    level: String,
    item: String,
    since: i64,
    used_pct: Option<f64>,
    state: String,
}

fn alert_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn plain(text: &str, limit: usize) -> bool {
    !text.is_empty() && text.chars().count() <= limit && !text.chars().any(char::is_control)
}

/// 只留没处理的；格式不对的那一条跳过，不连累别的。
fn open_alerts(rows: Vec<AlertRow>) -> Vec<DeviceAlert> {
    rows.into_iter()
        .filter(|row| {
            row.state == "open"
                && alert_id(&row.id)
                && plain(&row.device, 160)
                && row.device.contains(':')
                && matches!(row.kind.as_str(), "disk" | "service" | "offline" | "device")
                && matches!(row.level.as_str(), "warning" | "critical")
                && plain(&row.item, 64)
                && row.since > 0
                && row
                    .used_pct
                    .is_none_or(|pct| pct.is_finite() && (0.0..=100.0).contains(&pct))
        })
        .take(MAX_ALERTS)
        .map(|row| DeviceAlert {
            id: row.id.to_ascii_lowercase(),
            device: row.device,
            hub: row.hub,
            kind: row.kind,
            level: row.level,
            item: row.item,
            since: row.since,
            used_pct: row.used_pct,
        })
        .collect()
}

fn round(value: f64) -> f64 {
    let rounded = (value * 100.0).round() / 100.0;
    if rounded == 0.0 { 0.0 } else { rounded }
}

fn used_percent(total: u128, available: u128) -> Option<f64> {
    if total == 0 || available > total {
        return None;
    }
    let pct = (total - available) as f64 * 100.0 / total as f64;
    (pct.is_finite() && (0.0..=100.0).contains(&pct)).then_some(pct)
}

fn clean_volumes(samples: impl IntoIterator<Item = VolumeSample>) -> Vec<Disk> {
    let mut disks = Vec::new();
    let mut seen_fsids = BTreeSet::new();
    for sample in samples {
        if disks.len() >= MAX_REPORTED_DISKS {
            break;
        }
        if sample.readonly || sample.total < MIN_VOLUME_BYTES || sample.free > sample.total {
            continue;
        }
        if let Some(fsid) = sample.fsid
            && fsid != 0
            && !seen_fsids.insert(fsid)
        {
            continue;
        }
        if let Some(disk) = Disk::from_capacity(sample.total, sample.free) {
            disks.push(disk);
        }
    }
    disks
}

#[cfg(unix)]
fn probe_unix_volume(path: &std::ffi::CStr) -> Option<VolumeSample> {
    let mut result = std::mem::MaybeUninit::uninit();
    // statvfs writes the structure only on success.
    if unsafe { libc::statvfs(path.as_ptr(), result.as_mut_ptr()) } != 0 {
        return None;
    }
    let result = unsafe { result.assume_init() };
    let block_size = u128::from(if result.f_frsize > 0 {
        result.f_frsize
    } else {
        result.f_bsize
    });
    if block_size == 0 {
        return None;
    }
    let total = u128::from(result.f_blocks).checked_mul(block_size)?;
    let free = u128::from(result.f_bavail).checked_mul(block_size)?;
    let readonly = (result.f_flag & libc::ST_RDONLY) != 0;
    let fsid = u64::try_from(result.f_fsid).ok().filter(|&v| v != 0);
    Some(VolumeSample {
        fsid,
        total,
        free,
        readonly,
    })
}

#[cfg(target_os = "macos")]
fn collect_volume_samples() -> Vec<VolumeSample> {
    // On macOS Catalina+, `/` is a sealed read-only APFS snapshot while user data
    // lives on `/System/Volumes/Data`. Probe the APFS data volume first and fall
    // back to `/` only if writable and valid.
    // shortcut: 仅静态探测 /System/Volumes/Data 与 / 两个系统卷（不枚举外置/SMB 挂载表），待协议开放安全多卷槽位后再升级为 getmntinfo 动态枚举。
    [c"/System/Volumes/Data", c"/"]
        .into_iter()
        .filter_map(probe_unix_volume)
        .collect()
}

#[cfg(all(unix, not(target_os = "macos")))]
fn collect_volume_samples() -> Vec<VolumeSample> {
    // shortcut: 仅静态探测 /、/home、/var 三个系统卷候选，待协议开放安全多卷槽位后再升级为 /proc/mounts 或 getmntent 枚举。
    [c"/", c"/home", c"/var"]
        .into_iter()
        .filter_map(probe_unix_volume)
        .collect()
}

#[cfg(windows)]
fn collect_volume_samples() -> Vec<VolumeSample> {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let local_drive = [u16::from(b'C'), u16::from(b':'), u16::from(b'\\'), 0];
    let (mut free, mut total) = (0, 0);
    if unsafe {
        GetDiskFreeSpaceExW(
            local_drive.as_ptr(),
            &mut free,
            &mut total,
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Vec::new();
    }
    vec![VolumeSample {
        fsid: None,
        total: u128::from(total),
        free: u128::from(free),
        readonly: false,
    }]
}

#[cfg(unix)]
fn load() -> Option<f64> {
    let mut value = 0.0;
    (unsafe { libc::getloadavg(&mut value, 1) } == 1).then_some(value)
}

#[cfg(windows)]
fn load() -> Option<f64> {
    None
}

#[cfg(target_os = "linux")]
fn memory() -> Option<f64> {
    memory_info(&std::fs::read_to_string("/proc/meminfo").ok()?)
}

#[cfg(any(test, target_os = "linux"))]
fn memory_info(text: &str) -> Option<f64> {
    let kib = |name: &str| {
        let mut fields = text
            .lines()
            .find_map(|line| line.strip_prefix(name))?
            .split_whitespace();
        let value = fields.next()?.parse().ok()?;
        (fields.next() == Some("kB") && fields.next().is_none()).then_some(value)
    };
    used_percent(kib("MemTotal:")?, kib("MemAvailable:")?)
}

#[cfg(target_os = "macos")]
fn memory() -> Option<f64> {
    let mut command = std::process::Command::new("/usr/bin/vm_stat");
    let output = command.env_clear().env("LC_ALL", "C").output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = std::str::from_utf8(&output.stdout).ok()?;
    let page = text
        .lines()
        .next()?
        .split_once("page size of ")?
        .1
        .split_whitespace()
        .next()?
        .parse::<u128>()
        .ok()?;
    let pages = |label: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(label))?
            .trim()
            .trim_end_matches('.')
            .parse::<u128>()
            .ok()
    };
    let mut total = 0u64;
    let mut count = std::mem::size_of_val(&total);
    let stat = unsafe {
        libc::sysctlbyname(
            c"hw.memsize".as_ptr(),
            (&mut total as *mut u64).cast(),
            &mut count,
            std::ptr::null_mut(),
            0,
        )
    };
    if stat != 0 || count != std::mem::size_of_val(&total) {
        return None;
    }
    let free = pages("Pages free:")?.checked_add(pages("Pages inactive:")?)?;
    used_percent(u128::from(total), free.checked_mul(page)?)
}

#[cfg(windows)]
fn memory() -> Option<f64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    if unsafe { GlobalMemoryStatusEx(&mut status) } == 0 {
        return None;
    }
    used_percent(
        u128::from(status.ullTotalPhys),
        u128::from(status.ullAvailPhys),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        local_clean::Cleaner,
        vessel::{Connect, Vessel},
    };
    use serde_json::json;
    use std::sync::Arc;

    const PRIVATE: [&str; 8] = [
        "/home/operator/notes",
        "sk-example-secret",
        "private-research-repo",
        "personal_session_text",
        "private_terminal_history",
        "other_project_payload",
        "192.0.2.42",
        "operator_username",
    ];

    #[test]
    fn preview_whitelists_numbers_and_rejects_six_private_classes() {
        let input = format!(
            "MemTotal: 8192 kB\n{}\nMemAvailable: 2048 kB\n",
            PRIVATE
                .iter()
                .map(|value| format!("MemOther: {value}"))
                .collect::<Vec<_>>()
                .join("\n")
        );
        let summary = HealthSummary {
            status: "online",
            disks: [Disk::capacity(4096, 8192)],
        };
        let wire = serde_json::to_value(summary).unwrap();
        assert_eq!(
            wire,
            json!({"status":"online","disks":[
            {"used_pct":null,"used":null,"total":null,"free":null}]})
        );
        assert!(
            PRIVATE
                .iter()
                .all(|value| !wire.to_string().contains(value))
        );
        assert_eq!(memory_info(&input), Some(75.0));
        assert_eq!(Disk::capacity(100, 10).used_pct, Some(90.0));
        assert!(memory_info("MemTotal: 2 kB\nMemAvailable: -9 kB").is_none());
        assert!(memory_info("MemTotal: 2 kB\nMemAvailable: 10 kB").is_none());
    }

    #[tokio::test]
    async fn health_is_on_at_join_and_turning_it_off_is_remembered() {
        use axum::{
            Json, Router,
            extract::State,
            http::HeaderMap,
            routing::{get, post},
        };
        let packets = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let app = Router::new()
            .route(
                "/api/vessel/link/whoami",
                get(|| async {
                    Json(json!({"ok":true,"who":"node","member":"fixture","device":"desk"}))
                }),
            )
            .route(
                "/api/vessel/fleet/report",
                post(
                    |State(packets): State<Arc<parking_lot::Mutex<Vec<String>>>>,
                     headers: HeaderMap,
                     body: String| async move {
                        assert_eq!(headers["x-bridge"], "1");
                        assert!(
                            headers["authorization"]
                                .to_str()
                                .unwrap()
                                .starts_with("Bearer bvl_")
                        );
                        packets.lock().push(body);
                        Json(json!({"ok":true}))
                    },
                ),
            )
            .with_state(packets.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let temp = tempfile::tempdir().unwrap();
        let cleaner = Arc::new(Cleaner::open(temp.path().join("clean")).unwrap());
        let config = temp.path().join("config");
        std::fs::create_dir(&config).unwrap();
        let vessel = Vessel::open(&config);
        let connect = || Connect {
            endpoint: endpoint.clone(),
            intel_endpoint: None,
            fallback: None,
            token: format!("bvl_{}", "A".repeat(43)),
            member_token: None,
            clean_signing_key: None,
            projects: vec![],
            local_llm_url: None,
            local_llm_model: None,
        };
        vessel
            .connect(connect(), cleaner.clone(), |_| {})
            .await
            .unwrap();
        // 入舰就开着：连上马上报一次，舰艇的「设备」页立刻有这台。
        for _ in 0..100 {
            if !packets.lock().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(packets.lock().len(), 1);
        assert_eq!(
            serde_json::to_value(vessel.health()).unwrap()["enabled"],
            true
        );

        let raw = json!({"total": 1000, "available": 1529, "private_metadata": PRIVATE});
        let sample = HealthSummary {
            status: "online",
            disks: [Disk::capacity(
                raw["total"].as_u64().unwrap().into(),
                raw["available"].as_u64().unwrap().into(),
            )],
        };
        vessel.use_health_fixture(sample);
        vessel.set_health(true).await.unwrap();
        {
            let sent = packets.lock();
            assert_eq!(sent.len(), 2);
            assert!(PRIVATE.iter().all(|marker| !sent[1].contains(marker)));
            let actual: Value = serde_json::from_str(&sent[1]).unwrap();
            let preview = serde_json::to_value(vessel.health()).unwrap();
            assert_eq!(actual, preview["preview"]);
            assert_eq!(
                actual,
                json!({"status":"online","disks":[{
                    "used_pct":null,"used":null,"total":null,"free":null
                }]})
            );
        }
        vessel.set_health(false).await.unwrap();
        vessel.periodic_health_tick().await;
        assert_eq!(packets.lock().len(), 2);
        vessel.connect(connect(), cleaner, |_| {}).await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        vessel.periodic_health_tick().await;
        assert_eq!(packets.lock().len(), 2);
        assert_eq!(
            serde_json::to_value(vessel.health()).unwrap()["enabled"],
            false
        );
        // 关掉记在舰桥的配置里：重开舰桥、断开再连都还是关着。
        assert!(!Vessel::open(&config).health_wanted());
        vessel.disconnect();
        assert!(!Vessel::open(&config).health_wanted());
        server.abort();
    }

    #[tokio::test]
    async fn open_alerts_reach_the_inbox_and_knowing_takes_them_off() {
        use axum::{
            Json, Router,
            extract::State,
            http::HeaderMap,
            routing::{get, post},
        };
        type Acks = Arc<parking_lot::Mutex<Vec<String>>>;
        let open = "c".repeat(32);
        let known = "d".repeat(32);
        let alerts = json!({"ok":true,"alerts":[
            {"card_type":"vessel-device-alert","id":open,"device":"_vessel:host","hub":true,"kind":"disk",
             "title":"磁盘占用过高","level":"critical","item":"repos","since":100,"used_pct":96.0,
             "state":"open","acknowledged_at":null},
            {"card_type":"vessel-device-alert","id":known,"device":"fixture:desk","hub":false,"kind":"offline",
             "title":"设备长时间未报到","level":"critical","item":"connection","since":90,"used_pct":null,
             "state":"acknowledged","acknowledged_at":95}]});
        let acks: Acks = Arc::default();
        fn bearer(headers: &HeaderMap) -> String {
            headers["authorization"].to_str().unwrap().to_owned()
        }
        let app = Router::new()
            .route(
                "/api/vessel/link/whoami",
                get(|| async {
                    Json(json!({"ok":true,"who":"node","member":"fixture","device":"desk"}))
                }),
            )
            .route("/api/vessel/fleet/report", post(|| async { Json(json!({"ok":true})) }))
            .route(
                "/api/vessel/alerts",
                get(move |headers: HeaderMap| {
                    let alerts = alerts.clone();
                    async move {
                        assert!(bearer(&headers).starts_with("Bearer bm_"));
                        Json(alerts)
                    }
                }),
            )
            .route(
                "/api/vessel/alerts/ack",
                post(|State(acks): State<Acks>, headers: HeaderMap, Json(body): Json<Value>| async move {
                    assert_eq!(headers["x-bridge"], "1");
                    assert!(bearer(&headers).starts_with("Bearer bm_"));
                    acks.lock().push(body["id"].as_str().unwrap().to_owned());
                    Json(json!({"ok":true,"id":body["id"],"state":"acknowledged"}))
                }),
            )
            .with_state(acks.clone());
        let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let temp = tempfile::tempdir().unwrap();
        let cleaner = Arc::new(Cleaner::open(temp.path().join("clean")).unwrap());
        let connect = |member_token: Option<String>| Connect {
            endpoint: endpoint.clone(),
            intel_endpoint: None,
            fallback: None,
            token: format!("bvl_{}", "A".repeat(43)),
            member_token,
            clean_signing_key: None,
            projects: vec![],
            local_llm_url: None,
            local_llm_model: None,
        };

        let vessel = Vessel::default();
        vessel.connect(connect(None), cleaner.clone(), |_| {}).await.unwrap();
        let view = serde_json::to_value(vessel.view()).unwrap();
        assert_eq!(view["alerts"], json!([]));
        assert_eq!(view["alerts_note"], "要成员令牌（bm_）才收得到设备告警");

        let gold = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let rang = gold.clone();
        vessel
            .connect(connect(Some(format!("bm_{}", "B".repeat(43)))), cleaner, move |fresh| {
                if fresh {
                    rang.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
            })
            .await
            .unwrap();
        let mut view = Value::Null;
        for _ in 0..100 {
            view = serde_json::to_value(vessel.view()).unwrap();
            if view["alerts"].as_array().is_some_and(|list| !list.is_empty()) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(
            view["alerts"],
            json!([{"id":open,"device":"_vessel:host","hub":true,"kind":"disk","level":"critical",
                "item":"repos","since":100,"used_pct":96.0}])
        );
        assert_eq!(view["alerts_note"], Value::Null);
        assert_eq!(gold.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(vessel.ack_alert("not-an-id").await.is_err());
        vessel.ack_alert(&open).await.unwrap();
        assert_eq!(*acks.lock(), vec![open.clone()]);
        assert_eq!(serde_json::to_value(vessel.view()).unwrap()["alerts"], json!([]));
        assert!(vessel.devices_page().unwrap().ends_with("/devices"));
        vessel.disconnect();
        server.abort();
    }

    #[test]
    fn only_open_well_formed_alerts_reach_the_bridge() {
        let row = |id: &str, state: &str, kind: &str, pct: Option<f64>| AlertRow {
            id: id.into(),
            device: "alice:desk".into(),
            hub: false,
            kind: kind.into(),
            level: "critical".into(),
            item: "disk-1".into(),
            since: 10,
            used_pct: pct,
            state: state.into(),
        };
        let id = "AB".repeat(16);
        let kept = open_alerts(vec![
            row(&id, "open", "disk", Some(96.0)),
            row(&id, "acknowledged", "disk", Some(96.0)),
            row("short", "open", "disk", None),
            row(&id, "open", "reboot", None),
            row(&id, "open", "disk", Some(f64::NAN)),
            row(&id, "open", "disk", Some(101.0)),
            AlertRow { item: "a\u{7}b".into(), ..row(&id, "open", "service", None) },
            AlertRow { device: "no-separator".into(), ..row(&id, "open", "offline", None) },
        ]);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].id, "ab".repeat(16));
        assert_eq!(kept[0].used_pct, Some(96.0));
        assert!(alert_id(&"0".repeat(32)) && !alert_id(&"g".repeat(32)));
    }

    #[test]
    fn clean_volumes_drops_negative_readonly_tiny_and_duplicate_fsid_volumes() {
        const GIB: u128 = 1024 * 1024 * 1024;
        let samples = [
            // Negative usage (-52.9%, e.g. SMB /Volumes/store quirk where free > total)
            VolumeSample {
                fsid: Some(11),
                total: 1000 * GIB,
                free: 1529 * GIB,
                readonly: false,
            },
            // Sealed read-only system snapshot (e.g. macOS `/` or 100%-full squashfs)
            VolumeSample {
                fsid: Some(12),
                total: 500 * GIB,
                free: 0,
                readonly: true,
            },
            // Tiny EFI / boot / devfs volume (< 1 GiB)
            VolumeSample {
                fsid: Some(13),
                total: 512 * 1024 * 1024,
                free: 10 * 1024 * 1024,
                readonly: false,
            },
            // Zero-size pseudo filesystem
            VolumeSample {
                fsid: Some(14),
                total: 0,
                free: 0,
                readonly: false,
            },
            // Valid primary APFS data volume
            VolumeSample {
                fsid: Some(100),
                total: 1000 * GIB,
                free: 300 * GIB,
                readonly: false,
            },
            // Duplicate fsid pointing to same underlying filesystem
            VolumeSample {
                fsid: Some(100),
                total: 1000 * GIB,
                free: 300 * GIB,
                readonly: false,
            },
            // Distinct valid secondary writable volume
            VolumeSample {
                fsid: Some(200),
                total: 2000 * GIB,
                free: 500 * GIB,
                readonly: false,
            },
        ];

        let cleaned = clean_volumes(samples);
        assert_eq!(cleaned.len(), 2);
        assert_eq!(cleaned[0].used_pct, Some(70.0));
        assert_eq!(cleaned[0].used, Some((700 * GIB) as i64));
        assert_eq!(cleaned[1].used_pct, Some(75.0));

        // When every candidate is rejected, clean_volumes yields empty and HealthSummary
        // falls back to one backward-compatible null Disk entry.
        let rejected = clean_volumes([
            VolumeSample {
                fsid: Some(1),
                total: 100 * GIB,
                free: 153 * GIB,
                readonly: false,
            },
            VolumeSample {
                fsid: Some(2),
                total: 100 * GIB,
                free: 50 * GIB,
                readonly: true,
            },
            VolumeSample {
                fsid: Some(3),
                total: 64 * 1024 * 1024,
                free: 32 * 1024 * 1024,
                readonly: false,
            },
        ]);
        assert!(rejected.is_empty());
        let wire = serde_json::to_value(HealthSummary {
            status: "online",
            disks: [rejected.into_iter().next().unwrap_or_default()],
        })
        .unwrap();
        assert_eq!(
            wire,
            json!({"status":"online","disks":[{"used_pct":null,"used":null,"total":null,"free":null}]})
        );
    }

    #[test]
    fn live_health_and_vitals_serialize_zero_paths_usernames_hostnames_or_credentials() {
        let summary = HealthSummary::collect();
        let vitals = LocalVitals::collect();
        let summary_json = serde_json::to_value(&summary).unwrap();
        let vitals_json = serde_json::to_value(&vitals).unwrap();
        let serialized = format!(
            "{}\n{}",
            serde_json::to_string(&summary_json).unwrap(),
            serde_json::to_string(&vitals_json).unwrap()
        );
        let serialized_lower = serialized.to_ascii_lowercase();

        // Strict schema check matching server alerts.rs and tests/vessel_contract.rs
        let top = summary_json.as_object().unwrap();
        assert_eq!(top.len(), 2);
        assert_eq!(top["status"], "online");
        let disks = top["disks"].as_array().unwrap();
        assert_eq!(disks.len(), 1);
        for disk in disks {
            let obj = disk.as_object().unwrap();
            assert_eq!(obj.len(), 4);
            for key in ["used_pct", "used", "total", "free"] {
                assert!(
                    obj.contains_key(key),
                    "missing expected backward-compatible disk key: {key}"
                );
            }
            if let Some(pct) = obj.get("used_pct").and_then(Value::as_f64) {
                assert!(pct.is_finite() && (0.0..=100.0).contains(&pct));
                let total = obj["total"].as_i64().unwrap();
                let used = obj["used"].as_i64().unwrap();
                let free = obj["free"].as_i64().unwrap();
                assert!(total >= MIN_VOLUME_BYTES as i64);
                assert!(used >= 0 && free >= 0 && used + free == total);
            }
        }

        // On real macOS with APFS Data volume, verify `/System/Volumes/Data` is selected
        // as a writable volume instead of the sealed read-only root snapshot.
        #[cfg(target_os = "macos")]
        if std::path::Path::new("/System/Volumes/Data").exists() {
            let data = probe_unix_volume(c"/System/Volumes/Data").unwrap();
            assert!(!data.readonly);
            let root = probe_unix_volume(c"/").unwrap();
            if root.readonly {
                assert_eq!(clean_volumes([root, data]).len(), 1);
            }
            assert!(disks[0].get("used_pct").and_then(Value::as_f64).is_some());
            assert_eq!(
                disks[0].get("total").and_then(Value::as_i64),
                i64::try_from(data.total).ok()
            );
        }

        // Zero path fragments, mount points, usernames, hostnames, or credential prefixes.
        for forbidden in [
            "/",
            "\\",
            "/system/volumes/data",
            "/volumes/",
            "/users/",
            "/home/",
            "c:\\",
            "bvl_",
            "bm_",
            "sk-",
            "ghp_",
            "bearer",
            "password",
            "token",
            "secret",
            "cookie",
        ] {
            assert!(
                !serialized_lower.contains(forbidden),
                "leaked forbidden marker {forbidden:?} in {serialized}"
            );
        }
        for env_key in ["USER", "LOGNAME", "USERNAME", "HOSTNAME", "COMPUTERNAME"] {
            if let Ok(value) = std::env::var(env_key) {
                let needle = value.trim().to_ascii_lowercase();
                if needle.len() >= 3 {
                    assert!(
                        !serialized_lower.contains(&needle),
                        "leaked {env_key} ({needle}) in {serialized}"
                    );
                }
            }
        }
        #[cfg(unix)]
        {
            let mut buf = [0u8; 256];
            if unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } == 0 {
                let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
                let host = String::from_utf8_lossy(&buf[..end]).trim().to_ascii_lowercase();
                if host.len() >= 3 {
                    assert!(
                        !serialized_lower.contains(&host),
                        "leaked unix hostname ({host}) in {serialized}"
                    );
                }
            }
        }
    }
}
