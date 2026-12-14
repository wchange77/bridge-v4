//! 只读运维探测。启动时固定本进程的程序文件，探测时不再按磁盘安装路径取值。
//! 调用端与桌面各自持有同一份本机控制信息。端口失效或被占用时不发送原控制令牌。
use crate::{
    brain, git, local_mcp,
    loopback::{self, ControlInfo},
    random_token,
    vessel::Vessel,
    vessel_client,
};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use ring::{digest, hmac};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs::File,
    io::Read,
    net::{Ipv4Addr, SocketAddrV4},
    sync::{Arc, OnceLock},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;

const PATH: &str = "/api/fleet-probe";
const UNAVAILABLE: &str = "本机运行实例或本批功能复测未核实，请检查桌面连接后重试";
const DISABLED: &str = "BRIDGE_DISABLE_FLEET_PROBE";

fn clock() -> Option<u64> {
    SystemTime::now().duration_since(UNIX_EPOCH).ok().map(|time| time.as_secs())
}

fn lower_hex(value: &str, length: usize) -> bool {
    value.len() == length && value.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn platform() -> &'static str {
    match std::env::consts::OS {
        "windows" => "win32",
        "macos" => "darwin",
        other => other,
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Process {
    version: String,
    sha256: String,
    started_at: u64,
    instance_id: String,
    pid: u32,
    running: bool,
}

pub struct Startup(OnceLock<Process>);

fn executable_hash(mut file: File, before: std::fs::Metadata) -> Option<String> {
    if !before.is_file() || before.len() == 0 {
        return None;
    }
    let mut bytes = 0;
    let mut hash = digest::Context::new(&digest::SHA256);
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).ok()?;
        if read == 0 {
            break;
        }
        bytes += read as u64;
        if bytes > before.len() {
            return None;
        }
        hash.update(&buffer[..read]);
    }
    let after = file.metadata().ok()?;
    if bytes != before.len() || bytes != after.len() || before.modified().ok()? != after.modified().ok()? {
        return None;
    }
    Some(hex::encode(hash.finish().as_ref()))
}

/// 只在桌面主程序启动时调用一次。散列不阻塞界面，失败或尚未就绪时不给出通过结论。
pub fn start() -> Option<Arc<Startup>> {
    if std::env::var_os(DISABLED).is_some() {
        return None;
    }
    let started_at = clock()?;
    // Linux 下路径换包后仍指向本进程加载的文件。其他平台在启动点打开并持有句柄。
    #[cfg(target_os = "linux")]
    let file = File::open("/proc/self/exe").ok()?;
    #[cfg(not(target_os = "linux"))]
    let file = File::open(std::env::current_exe().ok()?).ok()?;
    let before = file.metadata().ok()?;
    let instance_id = random_token::<16>().ok()?;
    let startup = Arc::new(Startup(OnceLock::new()));
    let ready = startup.clone();
    let _ = std::thread::Builder::new()
        .name("fleet-launch".into())
        .spawn(move || {
            if let Some(sha256) = executable_hash(file, before) {
                let _ = ready.0.set(Process {
                    version: env!("CARGO_PKG_VERSION").into(),
                    sha256,
                    started_at,
                    instance_id,
                    pid: std::process::id(),
                    running: true,
                });
            }
        })
        .ok()?;
    Some(startup)
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Challenge {
    batch_id: String,
    nonce: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Retest {
    batch_id: String,
    instance_id: String,
    at: u64,
    passed: bool,
    project_count: usize,
    projects_sha256: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Observation {
    schema: u8,
    platform: String,
    device_id: String,
    batch_id: String,
    online: bool,
    observed_at: u64,
    process: Process,
    retest: Retest,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Signed {
    observation: Observation,
    proof: String,
}

impl Observation {
    fn valid(&self, batch: &str, requested: u64, now: u64) -> bool {
        let p = &self.process;
        let t = &self.retest;
        self.schema == 1
            && self.platform == platform()
            && self.online
            && p.running
            && p.pid > 0
            && p.version.split('.').count() == 3
            && p.version
                .split('.')
                .all(|part| part.parse::<u32>().is_ok() && part.bytes().all(|b| b.is_ascii_digit()))
            && git::safe_id(&self.device_id, 80)
            && !vessel_client::private_marker(&self.device_id)
            && lower_hex(&p.instance_id, 32)
            && lower_hex(&p.sha256, 64)
            && lower_hex(batch, 32)
            && batch == self.batch_id
            && batch == t.batch_id
            && p.instance_id == t.instance_id
            && p.started_at > 0
            && p.started_at <= t.at
            && requested <= t.at
            && t.at <= self.observed_at
            && self.observed_at <= now
            && t.passed
            && t.project_count > 0
            && lower_hex(&t.projects_sha256, 64)
    }
}

fn address(info: &ControlInfo) -> Option<SocketAddrV4> {
    let addr = info.address.parse::<SocketAddrV4>().ok()?;
    (*addr.ip() == Ipv4Addr::LOCALHOST
        && addr.port() != 0
        && addr.to_string() == info.address
        && lower_hex(&info.token, 64))
    .then_some(addr)
}

// 请求与响应分别绑定 null 和完整观测值，互不可替代。每次查询都使用新的随机数。
fn proof(info: &ControlInfo, challenge: &Challenge, answer: Option<&Observation>) -> Option<String> {
    let input = serde_json::to_vec(&("bridge-fleet-1", &info.address, challenge, answer)).ok()?;
    let key = hmac::Key::new(hmac::HMAC_SHA256, info.token.as_bytes());
    Some(hex::encode(hmac::sign(&key, &input).as_ref()))
}

fn authorize(info: &ControlInfo, headers: &HeaderMap, challenge: &Challenge) -> Result<(), StatusCode> {
    if !lower_hex(&challenge.batch_id, 32) || !lower_hex(&challenge.nonce, 32) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let token = proof(info, challenge, None).ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    loopback::authorize(headers, &ControlInfo { address: info.address.clone(), token })
}

struct Endpoint {
    startup: Arc<Startup>,
    info: ControlInfo,
    vessel: Arc<Vessel>,
    busy: tokio::sync::Semaphore,
}

pub fn router(startup: Option<Arc<Startup>>, info: ControlInfo, vessel: Arc<Vessel>) -> Router {
    let Some(startup) = startup.filter(|_| address(&info).is_some()) else {
        return Router::new();
    };
    Router::new().route(PATH, post(check)).layer(DefaultBodyLimit::max(256)).with_state(Arc::new(Endpoint {
        startup,
        info,
        vessel,
        busy: tokio::sync::Semaphore::new(1),
    }))
}

async fn check(
    State(endpoint): State<Arc<Endpoint>>,
    headers: HeaderMap,
    bytes: Bytes,
) -> Result<Json<Signed>, StatusCode> {
    let challenge: Challenge = serde_json::from_slice(&bytes).map_err(|_| StatusCode::BAD_REQUEST)?;
    authorize(&endpoint.info, &headers, &challenge)?;
    let unavailable = StatusCode::SERVICE_UNAVAILABLE;
    let process = endpoint.startup.0.get().ok_or(unavailable)?.clone();
    let _permit = endpoint.busy.try_acquire().map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
    let requested = clock().ok_or(unavailable)?;
    let (device_id, project_count, projects_sha256) =
        tokio::time::timeout(Duration::from_secs(8), endpoint.vessel.fleet_check())
            .await
            .map_err(|_| unavailable)?
            .map_err(|_| unavailable)?;
    let at = clock().ok_or(unavailable)?;
    let retest = Retest {
        batch_id: challenge.batch_id.clone(),
        instance_id: process.instance_id.clone(),
        at,
        passed: true,
        project_count,
        projects_sha256,
    };
    let observation = Observation {
        schema: 1,
        platform: platform().into(),
        device_id,
        batch_id: challenge.batch_id.clone(),
        online: true,
        observed_at: at,
        process,
        retest,
    };
    if !observation.valid(&challenge.batch_id, requested, at) {
        return Err(unavailable);
    }
    let proof = proof(&endpoint.info, &challenge, Some(&observation)).ok_or(unavailable)?;
    Ok(Json(Signed { observation, proof }))
}

fn verified(
    info: &ControlInfo,
    challenge: &Challenge,
    response: Signed,
    requested: u64,
    now: u64,
) -> Option<Value> {
    let record = &response.observation;
    let expected = proof(info, challenge, Some(record))?;
    if !bool::from(expected.as_bytes().ct_eq(response.proof.as_bytes()))
        || !record.valid(&challenge.batch_id, requested, now)
        || record.process.pid == std::process::id()
    {
        return None;
    }
    serde_json::to_value(record).ok()
}

/// CLI 不采信自身版本，不回显服务端原文、控制信息或未核验的部分记录。
pub async fn probe(batch_id: &str) -> Result<Value, &'static str> {
    if std::env::var_os(DISABLED).is_some() {
        return Err("本机实测探针已停用");
    }
    if !lower_hex(batch_id, 32) {
        return Err("实测批次号须为 32 位小写十六进制");
    }
    let info = local_mcp::control_info()?;
    let addr = address(&info).ok_or(UNAVAILABLE)?;
    let challenge = Challenge { batch_id: batch_id.into(), nonce: random_token::<16>().map_err(|_| UNAVAILABLE)? };
    let token = proof(&info, &challenge, None).ok_or(UNAVAILABLE)?;
    let requested = clock().ok_or(UNAVAILABLE)?;
    let response = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|_| UNAVAILABLE)?
        .post(format!("http://{addr}{PATH}"))
        .bearer_auth(token)
        .json(&challenge)
        .send()
        .await
        .map_err(|_| UNAVAILABLE)?;
    if response.status() != StatusCode::OK {
        return Err(UNAVAILABLE);
    }
    let signed: Signed = brain::read_json_checked(response, 4096).await.map_err(|_| UNAVAILABLE)?;
    let current = local_mcp::control_info()?;
    if info.address != current.address || !bool::from(info.token.as_bytes().ct_eq(current.token.as_bytes())) {
        return Err(UNAVAILABLE);
    }
    verified(&info, &challenge, signed, requested, clock().ok_or(UNAVAILABLE)?).ok_or(UNAVAILABLE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::header::{AUTHORIZATION, HOST, ORIGIN};
    use std::io::{Seek, Write};

    fn fixture() -> (ControlInfo, Challenge, Observation) {
        let info = ControlInfo {
            address: SocketAddrV4::new(Ipv4Addr::LOCALHOST, 3333).to_string(),
            token: "1".repeat(64),
        };
        let question = Challenge { batch_id: "2".repeat(32), nonce: "3".repeat(32) };
        let process = Process {
            pid: if std::process::id() == 42 { 43 } else { 42 },
            instance_id: "4".repeat(32),
            started_at: 10,
            sha256: "5".repeat(64),
            version: "0.4.3".into(),
            running: true,
        };
        let retest = Retest {
            instance_id: process.instance_id.clone(),
            batch_id: question.batch_id.clone(),
            at: 100,
            passed: true,
            project_count: 3,
            projects_sha256: "6".repeat(64),
        };
        let observation = Observation {
            schema: 1,
            platform: platform().into(),
            device_id: "desk".into(),
            batch_id: question.batch_id.clone(),
            online: true,
            observed_at: 101,
            process,
            retest,
        };
        (info, question, observation)
    }

    fn headers(info: &ControlInfo, question: &Challenge) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(HOST, info.address.parse().unwrap());
        headers.insert(AUTHORIZATION, format!("Bearer {}", proof(info, question, None).unwrap()).parse().unwrap());
        headers
    }

    #[test]
    fn only_the_original_local_listener_and_matching_request_are_authorized() {
        let (mut info, mut q, _) = fixture();
        let mut h = headers(&info, &q);
        assert!(address(&info).is_some());
        assert!(authorize(&info, &h, &q).is_ok());
        h.insert(ORIGIN, "null".parse().unwrap());
        assert_eq!(authorize(&info, &h, &q), Err(StatusCode::FORBIDDEN));
        h.remove(ORIGIN);
        let mut raw = h.clone();
        raw.insert(AUTHORIZATION, format!("Bearer {}", info.token).parse().unwrap());
        assert_eq!(authorize(&info, &raw, &q), Err(StatusCode::UNAUTHORIZED));
        q.batch_id = "7".repeat(32);
        assert_eq!(authorize(&info, &h, &q), Err(StatusCode::UNAUTHORIZED));
        q.batch_id = "F".repeat(32);
        assert_eq!(authorize(&info, &h, &q), Err(StatusCode::BAD_REQUEST));
        info.address = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 3333).to_string();
        assert!(address(&info).is_none());
        info.address = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0).to_string();
        assert!(address(&info).is_none());
    }

    #[test]
    fn old_process_can_retest_but_forged_changed_or_replayed_observations_are_rejected() {
        let (info, mut q, observation) = fixture();
        let mac = proof(&info, &q, Some(&observation)).unwrap();
        let signed = || Signed { observation: fixture().2, proof: mac.clone() };
        let report = verified(&info, &q, signed(), 99, 101).unwrap();
        assert_eq!(report["process"]["started_at"], 10);
        assert_eq!(report["retest"]["at"], 100);
        assert!(report.get("proof").is_none());
        assert!(report.get("nonce").is_none());
        assert!(!report.to_string().contains(&info.token));
        let mut bad = signed();
        bad.proof = proof(&info, &q, None).unwrap();
        assert!(verified(&info, &q, bad, 99, 101).is_none());
        let mut bad = signed();
        bad.observation.process.sha256 = "7".repeat(64);
        assert!(verified(&info, &q, bad, 99, 101).is_none());
        assert!(verified(&info, &q, signed(), 101, 102).is_none());
        assert!(verified(&info, &q, signed(), 99, 100).is_none());
        q.nonce = "7".repeat(32);
        assert!(verified(&info, &q, signed(), 99, 101).is_none());
    }

    #[test]
    fn wrong_batch_or_instance_and_incomplete_results_never_pass_even_when_signed() {
        let (info, q, record) = fixture();
        let mut invalid = serde_json::to_value(&record).unwrap();
        invalid["projects"] = serde_json::json!([]);
        assert!(serde_json::from_value::<Observation>(invalid).is_err());
        let changes: &[fn(&mut Observation)] = &[
            |r| r.retest.batch_id = "9".repeat(32),
            |r| r.batch_id = "9".repeat(32),
            |r| r.retest.instance_id = "a".repeat(32),
            |r| r.process.pid = std::process::id(),
            |r| r.process.running = false,
            |r| r.process.started_at = 101,
            |r| r.process.sha256.clear(),
            |r| r.device_id = "not/a/device".into(),
            |r| r.retest.project_count = 0,
            |r| r.retest.projects_sha256.clear(),
            |r| r.retest.passed = false,
        ];
        for change in changes {
            let mut observation = fixture().2;
            change(&mut observation);
            let proof = proof(&info, &q, Some(&observation)).unwrap();
            assert!(verified(&info, &q, Signed { observation, proof }, 99, 101).is_none());
        }
    }

    #[tokio::test]
    async fn cold_or_busy_observation_never_touches_the_vessel() {
        let (info, q, obs) = fixture();
        let h = headers(&info, &q);
        let body = Bytes::from(serde_json::to_vec(&q).unwrap());
        let state = Arc::new(Endpoint {
            info,
            vessel: Arc::new(Vessel::default()),
            busy: tokio::sync::Semaphore::new(1),
            startup: Arc::new(Startup(OnceLock::new())),
        });
        let load = || check(State(state.clone()), h.clone(), body.clone());
        assert_eq!(load().await.err(), Some(StatusCode::SERVICE_UNAVAILABLE));
        assert!(state.startup.0.set(obs.process).is_ok());
        let _permit = state.busy.try_acquire().unwrap();
        assert_eq!(load().await.err(), Some(StatusCode::TOO_MANY_REQUESTS));
    }

    #[test]
    fn only_the_launch_file_supplies_the_process_digest() {
        let sample = |bytes: &[u8]| {
            let mut file = tempfile::tempfile().unwrap();
            file.write_all(bytes).unwrap();
            file.rewind().unwrap();
            let before = file.metadata().unwrap();
            executable_hash(file, before)
        };
        assert!(sample(b"").is_none());
        let old = sample(b"abc").unwrap();
        assert_eq!(old, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_ne!(old, sample(b"replacement").unwrap());
        let mut changing = tempfile::tempfile().unwrap();
        changing.write_all(b"old").unwrap();
        let before = changing.metadata().unwrap();
        changing.write_all(b"new").unwrap();
        changing.rewind().unwrap();
        assert!(executable_hash(changing, before).is_none());
    }
}
