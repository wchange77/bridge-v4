//! 阶段 5 第一批：经中枢 / 四台上 agent-kit 工具的几页（和 proxy.py、roles.py、memory.py、llm.usage 一一对应）。
//! 阶段 5 先搬读、删与整理（ADR-037）；阶段 6B 的 add 和协作室钩子共用同一份记忆索引（ADR-070）。

use serde_json::{Map, Value, json};
use std::path::PathBuf;
use std::sync::Mutex;

mod memory_write;

use crate::kitcall::{CallErr, KitCall, b64url};
use crate::py::{self, Fail, Res, as_dict, py_str};

const PROXY_SECS: f64 = 30.0;
const PROXY_ERR_SECS: f64 = 10.0;
const ROLES_TTL: f64 = 300.0;
const ROLES_STALE_SECS: f64 = 60.0;
const AGENTS: [&str; 2] = ["claude", "codex"];

fn now() -> f64 {
    crate::sign::now_f64()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn successful_proxy_snapshot_can_be_reused_for_one_refresh_window() {
        let cfg = crate::config::Config { raw: Map::new(), app: PathBuf::new() };
        let remote = Remote::new(KitCall::new(&cfg, PathBuf::new(), "python3", "ubuntu"), PathBuf::new());
        assert!(remote.proxy_recent().is_none());

        let set = |age, ok| {
            let mut p = remote.proxy.lock().unwrap();
            p.at = now() - age;
            p.r = Some(json!({"ok": ok, "at": 12345}));
        };
        set(10.0, true);
        assert!(!remote.proxy_recent().unwrap().1);
        set(31.0, true);
        let (response, expired) = remote.proxy_recent().unwrap();
        assert!(expired);
        assert_eq!(response.unwrap()["at"], 12345);
        set(61.0, true);
        assert!(remote.proxy_recent().is_none());
        set(11.0, false);
        assert!(remote.proxy_recent().is_none());
    }

    #[test]
    fn roles_status_discards_invalidated_and_older_samples() {
        let name = "ubuntu".to_string();
        let mut roles = RolesState { index: None, index_at: 0.0, hosts: Default::default() };
        let host = roles.hosts.entry(name.clone()).or_default();
        let initial = host.start_sample();
        host.complete(initial, 100.0, json!({"label": "previous"}));
        let before = host.start_sample();
        let write = host.invalidate();
        host.complete(before, 110.0, json!({"label": "old"}));
        assert_eq!(host.at, 0.0);
        let response = Remote::roles_shape(&roles, std::slice::from_ref(&name), 110.0);
        assert!(response["hosts"]["ubuntu"].is_null());

        let host = roles.hosts.get_mut(&name).unwrap();
        let later = host.start_sample();
        host.complete(later, 109.0, json!({"label": "new"}));
        host.complete(write, 109.0, json!({"label": "earlier, same wall time"}));
        host.complete(before, 111.0, json!({"label": "invalidated"}));
        assert_eq!(host.value["label"], "new");
        assert_eq!(host.at, 109.0);

        let after_clock_change = host.start_sample();
        host.complete(after_clock_change, 108.0, json!({"label": "latest"}));
        assert_eq!(host.value["label"], "latest");
    }

    #[test]
    fn tailscale_target_validation_blocks_flags_and_injection() {
        for ok in ["mac", "100.64.0.21", "win-desktop.tail1234.ts.net", "fd7a:115c:a1e0::1", "host_1"] {
            assert!(valid_ts_target(ok), "should accept {ok}");
        }
        for bad in ["", "-", "-f", "--exit-node=mac", "mac;id", "mac id", "mac/eth0", "a\nb", "中文"] {
            assert!(!valid_ts_target(bad), "should reject {bad}");
        }
        assert!(!valid_ts_target(&"a".repeat(129)));
    }

    #[test]
    fn tailscale_parsers_and_post_enforce_tiered_safety() {
        let cfg = crate::config::Config { raw: Map::new(), app: PathBuf::new() };
        let remote = Remote::new(KitCall::new(&cfg, PathBuf::new(), "python3", "ubuntu"), PathBuf::new());

        let netcheck_out = "\
Report:
\t* UDP: true
\t* IPv4: yes, 203.0.113.5:41641
\t* IPv6: no, but OS has support
\t* MappingVariesByDestIP: false
\t* Nearest DERP: Hong Kong
\t* DERP latency:
\t\t- sin: 72.0ms (Singapore)
\t\t- hkg: 28.4ms (Hong Kong)
\t\t- tok: 0.12s (Tokyo)
\t\t- lax: 180.0ms (Los Angeles)
";
        let ping_out = "\
pong from mac (100.64.0.22) via DERP(hkg) in 32.5ms
pong from mac (100.64.0.22) via 10.0.0.11:41641 in 850µs
";

        let nc = remote.tailscale_post_with("/api/tailscale/netcheck", &Map::new(), &|args, _| {
            assert_eq!(args, &["netcheck"]);
            Ok((true, 0, netcheck_out.into()))
        }).unwrap();
        assert_eq!(nc["netcheck"]["udp"], true);
        assert_eq!(nc["netcheck"]["ipv4"], true);
        assert_eq!(nc["netcheck"]["ipv6"], false);
        assert_eq!(nc["netcheck"]["hard_nat"], false);
        assert_eq!(nc["netcheck"]["nearest"], "Hong Kong");
        assert_eq!(nc["netcheck"]["derp"].as_array().unwrap().len(), 3);
        assert_eq!(nc["netcheck"]["derp"][0]["code"], "hkg");
        assert!(!nc.to_string().contains("203.0.113.5"), "must not leak public IP");

        let bad_target = serde_json::from_str::<Map<String, Value>>(r#"{"target":"-rf"}"#).unwrap();
        assert!(remote.tailscale_post_with("/api/tailscale/ping", &bad_target, &|_, _| panic!("must not exec")).is_err());

        let ok_target = serde_json::from_str::<Map<String, Value>>(r#"{"target":"mac"}"#).unwrap();
        let pg = remote.tailscale_post_with("/api/tailscale/ping", &ok_target, &|args, _| {
            assert_eq!(args, &["ping", "-c", "2", "--timeout", "3s", "mac"]);
            Ok((true, 0, ping_out.into()))
        }).unwrap();
        assert_eq!(pg["kind"], "lan");
        assert_eq!(pg["via"], "10.0.0.11:41641");
        assert_eq!(pg["ms"], 0.9);

        let ce = remote.tailscale_post_with("/api/tailscale/clear-exit", &Map::new(), &|args, _| {
            assert_eq!(args, &["set", "--exit-node="]);
            Ok((true, 0, String::new()))
        }).unwrap();
        assert_eq!(ce["exit_active"], false);

        let up = remote.tailscale_post_with("/api/tailscale/up", &Map::new(), &|args, _| {
            assert_eq!(args, &["up", "--timeout=15s"]);
            Ok((true, 0, String::new()))
        }).unwrap();
        assert_eq!(up["action"], "up");

        assert!(remote.tailscale_post_with("/api/tailscale/down", &Map::new(), &|_, _| panic!("must not exec")).is_err());
        assert!(remote.tailscale_post_with("/api/tailscale/set-exit", &Map::new(), &|_, _| panic!("must not exec")).is_err());
    }
}

fn tail(s: &str, n: usize) -> String {
    let k = s.chars().count();
    s.chars().skip(k.saturating_sub(n)).collect()
}

fn get_ok(v: &Value) -> bool {
    crate::config::truthy(v.get("ok"))
}

/// str(m.get(k) or "")
fn s_or(m: &Map<String, Value>, k: &str) -> String {
    let v = m.get(k);
    if crate::config::truthy(v) { py_str(v.unwrap()) } else { String::new() }
}

pub(crate) fn valid_ts_target(target: &str) -> bool {
    !target.is_empty()
        && target.len() <= 128
        && !target.starts_with('-')
        && target.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn parse_ts_duration_ms(raw: &str) -> Option<f64> {
    let s = raw.trim();
    let (num, scale) = if let Some(n) = s.strip_suffix("ms") {
        (n, 1.0)
    } else if let Some(n) = s.strip_suffix("µs").or_else(|| s.strip_suffix("us")) {
        (n, 0.001)
    } else if let Some(n) = s.strip_suffix('s') {
        (n, 1000.0)
    } else {
        return None;
    };
    let v: f64 = num.trim().parse().ok()?;
    if !v.is_finite() || v < 0.0 {
        return None;
    }
    Some(((v * scale) * 10.0).round() / 10.0)
}

fn ts_kind(via: &str) -> &'static str {
    if via.starts_with("DERP(") {
        return "derp";
    }
    let host = if via.starts_with('[') {
        via.strip_prefix('[').and_then(|s| s.split(']').next()).unwrap_or(via)
    } else if via.parse::<std::net::IpAddr>().is_ok() {
        via
    } else {
        via.rsplit_once(':').map_or(via, |(h, _)| h)
    };
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(v4)) if v4.is_private() || v4.is_link_local() || v4.is_loopback() => "lan",
        Ok(std::net::IpAddr::V6(v6)) if (v6.segments()[0] & 0xfe00) == 0xfc00 || (v6.segments()[0] & 0xffc0) == 0xfe80 || v6.is_loopback() => "lan",
        _ => "wan",
    }
}

fn parse_ts_ping(out: &str) -> Option<(f64, String, &'static str)> {
    let mut last = None;
    for line in out.lines() {
        let l = line.trim();
        if !l.contains("pong from ") {
            continue;
        }
        let Some((_, after_via)) = l.split_once(" via ") else { continue };
        let Some((via_raw, dur_raw)) = after_via.rsplit_once(" in ") else { continue };
        let via = via_raw.trim();
        if via.is_empty() {
            continue;
        }
        if let Some(ms) = parse_ts_duration_ms(dur_raw) {
            last = Some((ms, via.to_string(), ts_kind(via)));
        }
    }
    last
}

fn parse_ts_netcheck(out: &str, at: f64) -> Option<Value> {
    let mut kv: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut derp: Vec<(f64, String, String)> = Vec::new();
    for line in out.lines() {
        let l = line.trim();
        if let Some(rest) = l.strip_prefix("* ") {
            if let Some((k, v)) = rest.split_once(':') {
                kv.insert(k.trim().to_string(), v.trim().to_string());
            }
            continue;
        }
        if let Some(rest) = l.strip_prefix("- ")
            && let Some((code, val)) = rest.split_once(':')
            && let Some((lat, name_raw)) = val.trim().split_once('(')
            && let Some(name) = name_raw.trim().strip_suffix(')')
            && let Some(ms) = parse_ts_duration_ms(lat)
        {
            derp.push((ms, code.trim().to_string(), name.trim().to_string()));
        }
    }
    if !kv.contains_key("UDP") {
        return None;
    }
    derp.sort_by(|a, b| a.0.total_cmp(&b.0));
    derp.truncate(3);
    let derp_json: Vec<Value> = derp.into_iter().map(|(ms, code, name)| json!({"code": code, "name": name, "ms": ms})).collect();
    let nearest = kv.get("Nearest DERP").map(String::as_str).filter(|s| !s.is_empty());
    Some(json!({
        "at": at,
        "udp": kv.get("UDP").is_some_and(|v| v == "true"),
        "ipv4": kv.get("IPv4").is_some_and(|v| v.starts_with("yes")),
        "ipv6": kv.get("IPv6").is_some_and(|v| v.starts_with("yes")),
        "hard_nat": kv.get("MappingVariesByDestIP").is_some_and(|v| v == "true"),
        "nearest": nearest,
        "derp": derp_json,
    }))
}

struct ProxyState {
    at: f64,
    r: Option<Value>,
    epoch: u64,
}

struct RolesState {
    index: Option<Value>,
    index_at: f64,
    hosts: std::collections::HashMap<String, RoleStatus>,
}

#[derive(Default)]
struct RoleStatus {
    value: Value,
    at: f64,
    // Order samples under the lock so wall-clock changes only affect freshness.
    last_started: u64,
    discard_through: u64,
}

impl RoleStatus {
    fn start_sample(&mut self) -> u64 {
        self.last_started += 1;
        self.last_started
    }

    fn complete(&mut self, sample: u64, at: f64, value: Value) {
        if sample > self.discard_through {
            self.value = value;
            self.at = at;
            self.discard_through = sample;
        }
    }

    fn invalidate(&mut self) -> u64 {
        self.at = 0.0;
        self.value = Value::Null;
        self.discard_through = self.last_started;
        self.start_sample()
    }
}

pub struct Remote {
    pub kc: KitCall,
    state: PathBuf,
    proxy_run: Mutex<()>,
    proxy: Mutex<ProxyState>,
    roles_run: Mutex<()>,
    roles_index_run: Mutex<()>,
    roles: Mutex<RolesState>,
    memory_projects: Mutex<()>,
}

impl Remote {
    pub fn new(kc: KitCall, state: PathBuf) -> Remote {
        Remote {
            kc,
            state,
            proxy_run: Mutex::new(()),
            proxy: Mutex::new(ProxyState { at: 0.0, r: None, epoch: 0 }),
            roles_run: Mutex::new(()),
            roles_index_run: Mutex::new(()),
            roles: Mutex::new(RolesState { index: None, index_at: 0.0, hosts: Default::default() }),
            memory_projects: Mutex::new(()),
        }
    }

    fn hub_call(&self, tool: &str, args: &[String], timeout: u64, decode: &dyn Fn(&[u8]) -> String) -> Result<Value, CallErr> {
        self.kc.hosts();
        let hub = self.kc.hub.clone();
        self.kc.call(&hub, tool, args, timeout, decode)
    }

    // ---------- 代理（中枢的 kit-proxy） ----------

    pub fn proxy_recent(&self) -> Option<(Res<Value>, bool)> {
        let p = self.proxy.lock().unwrap();
        let r = p.r.as_ref()?;
        let age = now() - p.at;
        let (ttl, limit) = if get_ok(r) { (PROXY_SECS, 2.0 * PROXY_SECS) } else { (PROXY_ERR_SECS, PROXY_ERR_SECS) };
        (0.0..limit).contains(&age).then(|| (self.proxy_shape(r), age >= ttl))
    }

    pub fn refresh_proxy(&self, decode: &dyn Fn(&[u8]) -> String) {
        if let Ok(_run) = self.proxy_run.try_lock() {
            let _ = self.proxy_view_locked(false, decode);
        }
    }

    /// GET /api/proxy：30 秒内用上次的（出错的 10 秒）；同一时刻只跑一份；跑的时候有人切了节点，这份不记
    pub fn proxy_view(&self, force: bool, decode: &dyn Fn(&[u8]) -> String) -> Res<Value> {
        let _run = self.proxy_run.lock().unwrap();
        self.proxy_view_locked(force, decode)
    }

    fn proxy_view_locked(&self, force: bool, decode: &dyn Fn(&[u8]) -> String) -> Res<Value> {
        let (at, r, epoch) = { let p = self.proxy.lock().unwrap(); (p.at, p.r.clone(), p.epoch) };
        let age = now() - at;
        let fresh = r.as_ref().is_some_and(|r| (0.0..if get_ok(r) { PROXY_SECS } else { PROXY_ERR_SECS }).contains(&age));
        let r = if force || !fresh {
            let r = match self.hub_call("kit-proxy", &["status".into(), "--json".into()], 30, decode) {
                Ok(v) => v,
                Err(e) => json!({"ok": false, "error": e.text()}),
            };
            let mut p = self.proxy.lock().unwrap();
            if p.epoch == epoch {
                p.at = now();
                p.r = Some(r.clone());
            }
            r
        } else {
            r.unwrap()
        };
        self.proxy_shape(&r)
    }

    fn proxy_shape(&self, r: &Value) -> Res<Value> {
        let mut m = as_dict(r, "keys")?.clone();
        m.insert("hub".into(), json!(self.kc.hub));
        Ok(Value::Object(m))
    }

    /// POST /api/proxy/delay {group}、/api/proxy/select {group, name, confirm_egress}
    pub fn proxy_post(&self, path: &str, body: &Map<String, Value>, decode: &dyn Fn(&[u8]) -> String) -> Res<Value> {
        let group = py::strip(&s_or(body, "group")).to_string();
        let name = py::strip(&s_or(body, "name")).to_string();
        if group.is_empty() || group.chars().count() > 200 || name.chars().count() > 200 {
            return Err(Fail::value("要给分组名（group）"));
        }
        let (mut args, t): (Vec<String>, u64) = match path {
            "/api/proxy/delay" => (vec!["delay".into(), group], 60),
            "/api/proxy/select" => (if name.is_empty() { vec!["select".into(), group, "--auto".into()] } else { vec!["select".into(), group, name] }, 30),
            _ => return Err(Fail::value("没有这个接口")),
        };
        if body.get("confirm_egress") == Some(&json!(true)) {
            args.push("--confirm-egress".into());
        }
        let res = self.hub_call("kit-proxy", &["--argv64".into(), crate::kitcall::b64_args(&args), "--json".into()], t, decode);
        {   // 切了节点 / 测了延迟：下次取状态现跑，跑到一半的旧结果作废
            let mut p = self.proxy.lock().unwrap();
            p.epoch += 1;
            p.at = 0.0;
            p.r = None;
        }
        let r = res.map_err(|e| Fail::value(e.text()))?;
        if !get_ok(&r) {
            let e = r.get("error").filter(|v| crate::config::truthy(Some(v))).map_or("没成功".into(), py_str);
            return Err(Fail::Value(e));
        }
        Ok(r)
    }

    // ---------- Tailscale（中枢分级探测与自愈；严禁 down 或设置任意 exit-node） ----------

    pub fn tailscale_post(&self, path: &str, body: &Map<String, Value>, decode: &dyn Fn(&[u8]) -> String) -> Res<Value> {
        #[cfg(target_os = "windows")]
        const TS_BINS: &[&str] = &["tailscale.exe", "tailscale", r"C:\Program Files\Tailscale\tailscale.exe"];
        #[cfg(target_os = "macos")]
        const TS_BINS: &[&str] = &["tailscale", "/Applications/Tailscale.app/Contents/MacOS/Tailscale"];
        #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
        const TS_BINS: &[&str] = &["tailscale"];

        self.tailscale_post_with(path, body, &|args, timeout| {
            self.kc.run_hub_cli("tailscale", TS_BINS, args, timeout, decode)
        })
    }

    pub(crate) fn tailscale_post_with(
        &self,
        path: &str,
        body: &Map<String, Value>,
        run: &dyn Fn(&[String], u64) -> Result<(bool, i32, String), CallErr>,
    ) -> Res<Value> {
        let hub = self.kc.hub.clone();
        match path {
            "/api/tailscale/netcheck" => {
                let args = vec!["netcheck".into()];
                let (ok, code, out) = run(&args, 45).map_err(|e| Fail::value(e.text()))?;
                let at = now();
                if !ok {
                    let msg = tail(py::strip(&out), 200);
                    return Err(Fail::value(format!("netcheck 失败：{}", if msg.is_empty() { format!("退出码 {code}") } else { msg })));
                }
                let nc = parse_ts_netcheck(&out, at)
                    .ok_or_else(|| Fail::value(format!("netcheck 输出解析失败：{}", tail(py::strip(&out), 160))))?;
                Ok(json!({"ok": true, "hub": hub, "at": at, "netcheck": nc}))
            }
            "/api/tailscale/ping" => {
                let target = py::strip(&s_or(body, "target")).to_string();
                if !valid_ts_target(&target) {
                    return Err(Fail::value("target 格式不对：只允许字母、数字、点、下划线、冒号和连字符（且不能以 - 开头）"));
                }
                let args = vec!["ping".into(), "-c".into(), "2".into(), "--timeout".into(), "3s".into(), target.clone()];
                let (ok, code, out) = run(&args, 20).map_err(|e| Fail::value(e.text()))?;
                if let Some((ms, via, kind)) = parse_ts_ping(&out) {
                    Ok(json!({"ok": true, "hub": hub, "target": target, "ms": ms, "via": via, "kind": kind}))
                } else {
                    let msg = tail(py::strip(&out), 200);
                    Err(Fail::value(format!("ping {target} 不通：{}", if msg.is_empty() { format!("退出码 {code}（{ok}）") } else { msg })))
                }
            }
            "/api/tailscale/clear-exit" => {
                let args = vec!["set".into(), "--exit-node=".into()];
                let (ok, code, out) = run(&args, 15).map_err(|e| Fail::value(e.text()))?;
                if !ok {
                    let msg = tail(py::strip(&out), 200);
                    return Err(Fail::value(format!("清除 Exit-Node 失败：{}", if msg.is_empty() { format!("退出码 {code}") } else { msg })));
                }
                Ok(json!({"ok": true, "hub": hub, "action": "clear-exit", "exit_active": false}))
            }
            "/api/tailscale/up" => {
                let args = vec!["up".into(), "--timeout=15s".into()];
                let (ok, code, out) = run(&args, 25).map_err(|e| Fail::value(e.text()))?;
                if !ok {
                    let msg = tail(py::strip(&out), 200);
                    return Err(Fail::value(format!("tailscale up 失败：{}", if msg.is_empty() { format!("退出码 {code}") } else { msg })));
                }
                Ok(json!({"ok": true, "hub": hub, "action": "up"}))
            }
            _ => Err(Fail::value("没有这个接口")),
        }
    }

    // ---------- 角色（kit-roles） ----------

    fn host_status(&self, h: &str, decode: &(dyn Fn(&[u8]) -> String + Sync)) -> Value {
        match self.kc.call(h, "kit-roles", &["status".into(), "--json".into()], 60, decode) {
            Ok(v) => v,
            Err(e) => json!({"ok": false, "error": tail(&e.text(), 300)}),
        }
    }

    fn load_index(&self, force: bool, decode: &(dyn Fn(&[u8]) -> String + Sync)) {
        let _run = self.roles_index_run.lock().unwrap();
        let t = now();
        let (has, at) = { let g = self.roles.lock().unwrap(); (g.index.as_ref().is_some_and(|i| crate::config::truthy(Some(i))), g.index_at) };
        if force || !has || t - at > ROLES_TTL {
            let ix = match self.hub_call("kit-roles", &["index".into(), "--json".into()], 120, decode) {
                Ok(v) => v,
                Err(e) => json!({"ok": false, "error": tail(&e.text(), 300)}),
            };
            let mut g = self.roles.lock().unwrap();
            if get_ok(&ix) || !g.index.as_ref().is_some_and(|i| crate::config::truthy(Some(i))) {   // 中枢一时连不上：留着上一次的索引
                g.index = Some(ix);
                g.index_at = t;
            }
        }
    }

    /// 协作室「分工」用（roles.py catalog）：角色清单（不查各台装了什么）
    pub fn roles_catalog(&self, decode: &(dyn Fn(&[u8]) -> String + Sync)) -> Vec<Value> {
        self.load_index(false, decode);
        let g = self.roles.lock().unwrap();
        match g.index.as_ref() {
            Some(ix) if get_ok(ix) => ix.get("roles").filter(|v| crate::config::truthy(Some(v))).and_then(Value::as_array).cloned().unwrap_or_default(),
            _ => vec![],
        }
    }

    pub fn roles_recent(&self) -> Option<(Value, bool)> {
        let t = now();
        let names = self.kc.hosts().names();
        let g = self.roles.lock().unwrap();
        g.index.as_ref()?;
        let age = names.iter().map(|h| t - g.hosts.get(h).map_or(0.0, |s| s.at))
            .fold(t - g.index_at, f64::max);
        (0.0..ROLES_TTL + ROLES_STALE_SECS).contains(&age)
            .then(|| (Self::roles_shape(&g, &names, t), age > ROLES_TTL))
    }

    pub fn refresh_roles(&self, decode: &(dyn Fn(&[u8]) -> String + Sync)) {
        if let Ok(_run) = self.roles_run.try_lock() {
            self.roles_view_locked(false, decode);
        }
    }

    pub fn roles_view(&self, force: bool, decode: &(dyn Fn(&[u8]) -> String + Sync)) -> Value {
        let _run = self.roles_run.lock().unwrap();
        self.roles_view_locked(force, decode)
    }

    fn roles_view_locked(&self, force: bool, decode: &(dyn Fn(&[u8]) -> String + Sync)) -> Value {
        let t = now();
        let names = self.kc.hosts().names();
        let stale: Vec<_> = {
            let mut g = self.roles.lock().unwrap();
            names.iter().filter_map(|host| {
                let status = g.hosts.entry(host.clone()).or_default();
                (force || t - status.at > ROLES_TTL).then(|| (host, status.start_sample()))
            }).collect()
        };
        // The catalog and the installed-role lists are independent.
        let got: Vec<_> = std::thread::scope(|s| {
            let hs: Vec<_> = stale.into_iter().map(|(h, sample)| s.spawn(move || (h, sample, self.host_status(h, decode)))).collect();
            self.load_index(force, decode);
            hs.into_iter().filter_map(|j| j.join().ok()).collect()
        });
        let mut g = self.roles.lock().unwrap();
        for (h, sample, value) in got {
            g.hosts.get_mut(h).unwrap().complete(sample, t, value);
        }
        Self::roles_shape(&g, &names, t)
    }

    fn roles_shape(g: &RolesState, names: &[String], t: f64) -> Value {
        let hosts: Map<String, Value> = names.iter().map(|h| {
            (h.clone(), g.hosts.get(h).map_or(Value::Null, |s| s.value.clone()))
        }).collect();
        json!({"ok": true, "index": g.index.clone().unwrap_or(Value::Null), "hosts": hosts, "at": g.index_at, "now": t})
    }

    pub fn roles_post(&self, path: &str, body: &Map<String, Value>, decode: &(dyn Fn(&[u8]) -> String + Sync)) -> Res<Value> {
        let verb = path.rsplit('/').next().unwrap_or("");
        if verb != "install" && verb != "uninstall" {
            return Err(Fail::value("没有这个接口"));
        }
        let (host, agent, role) = (s_or(body, "host"), s_or(body, "agent"), s_or(body, "role"));
        if !self.kc.hosts().has(&host) {
            return Err(Fail::value(format!("不认识这台机器：{host}")));
        }
        if !AGENTS.contains(&agent.as_str()) {
            return Err(Fail::value("agent 只能是 claude 或 codex"));
        }
        let names: Vec<String> = {
            let g = self.roles.lock().unwrap();
            g.index.as_ref().and_then(|i| i.get("roles")).and_then(Value::as_array).map(|a| a.iter().map(|r| r.get("name").map(py_str).unwrap_or_default()).collect()).unwrap_or_default()
        };
        let b = role.as_bytes();
        let name_ok = !b.is_empty() && b.len() <= 64 && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit()) && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-');
        if !name_ok || (!names.is_empty() && !names.contains(&role)) {
            return Err(Fail::value(format!("角色库里没有 {role}")));
        }
        let r = match self.kc.call(&host, "kit-roles", &[verb.into(), role.clone(), "--agent".into(), agent.clone(), "--json".into()], 300, decode) {
            Ok(v) => v,
            Err(CallErr::Runtime(e)) => json!({"ok": false, "error": tail(&e, 300)}),
            Err(CallErr::Value(e)) => return Err(Fail::Value(e)),
        };
        let sample = self.roles.lock().unwrap().hosts.entry(host.clone()).or_default().invalidate();
        let st = self.host_status(&host, decode);
        self.roles.lock().unwrap().hosts.get_mut(&host).unwrap().complete(sample, now(), st);
        if !get_ok(&r) {
            return Err(Fail::value(format!("{host} 上没{}成：{}", if verb == "install" { "装" } else { "卸" }, py_str(r.get("error").unwrap_or(&Value::Null)))));
        }
        let mut v = self.roles_view(false, decode);
        v["result"] = r;
        Ok(v)
    }

    // ---------- 项目共享记忆（中枢的 kit-memory） ----------

    /// memory.op：参数整个 base64 过去（ensure_ascii=False）；不 ok 当远端出错
    fn mem_op(&self, timeout: u64, body: Value, decode: &dyn Fn(&[u8]) -> String) -> Result<Value, CallErr> {
        let arg = b64url(py::py_json(&body).as_bytes());
        let r = self.hub_call("kit-memory", &["json".into(), arg], timeout, decode)?;
        if !get_ok(&r) {
            let message = r.get("error").filter(|v| crate::config::truthy(Some(v))).map_or("kit-memory 没成功".into(), py_str);
            return Err(CallErr::Runtime(message));
        }
        Ok(r)
    }

    fn check_project(p: Option<&Value>) -> Res<String> {
        let p = if crate::config::truthy(p) { py_str(p.unwrap()) } else { String::new() };
        let p = py::strip(&p).to_string();
        let n = p.chars().count();
        if !(0 < n && n <= 256) {
            return Err(Fail::value("要 project（项目键）"));
        }
        Ok(p)
    }

    /// GET /api/memory[/projects]：回 (状态码, 回应)
    pub fn memory_get(&self, path: &str, q: &std::collections::HashMap<String, String>, decode: &dyn Fn(&[u8]) -> String) -> (u16, Value) {
        if path == "/api/memory/projects" {
            let projects = py::load_json(&self.state.join("memory_projects.json")).unwrap_or(json!({}));
            return (200, json!({"ok": true, "projects": projects}));
        }
        let res = (|| -> Result<Value, (u16, String)> {
            let p = Self::check_project(q.get("project").map(|s| json!(s)).as_ref()).map_err(|f| (400, f.text()))?;
            let lim = q.get("limit").filter(|s| !s.is_empty()).cloned().unwrap_or_else(|| "50".into());
            let limit = py::py_int(&json!(lim)).map_err(|f| (400, f.text()))?.clamp(1, 200);
            let qq = q.get("q").cloned().unwrap_or_default();
            let body = if qq.is_empty() { json!({"op": "list", "project": p, "limit": limit}) } else { json!({"op": "search", "project": p, "query": qq, "limit": limit}) };
            let r = self.mem_op(120, body, decode).map_err(|e| (502, e.text()))?;
            Ok(json!({"ok": true, "project": p, "q": qq, "items": r.get("items").cloned().unwrap_or(json!([]))}))
        })();
        match res {
            Ok(v) => (200, v),
            Err((code, e)) => (code, json!({"ok": false, "error": tail(&e, 300)})),
        }
    }

    /// POST /api/memory/delete、tidy_plan、tidy_apply（add 走阶段 6B 的独立开关）
    pub fn memory_post(&self, path: &str, body: &Map<String, Value>, decode: &dyn Fn(&[u8]) -> String) -> Res<Value> {
        match path {
            "/api/memory/delete" => {
                Self::check_project(body.get("project"))?;
                if !crate::config::truthy(body.get("id")) {
                    return Err(Fail::value("要 id"));
                }
                self.mem_op(120, json!({"op": "delete", "id": py_str(&body["id"])}), decode).map_err(|e| Fail::Remote(e.text()))?;
                Ok(json!({"ok": true}))
            }
            "/api/memory/tidy_plan" => {
                let model = if body.get("model") == Some(&json!("local-qwen")) { "local-qwen" } else { "cloud-mini" };
                let p = Self::check_project(body.get("project"))?;
                self.mem_op(700, json!({"op": "tidy_plan", "project": p, "model": model}), decode).map_err(|e| Fail::Value(tail(&e.text(), 400)))   // 本地模型冷启动一两分钟
            }
            "/api/memory/tidy_apply" => {
                let plan = if crate::config::truthy(body.get("plan")) { body["plan"].clone() } else { json!({}) };
                let plan = as_dict(&plan, "get")?;
                let list = |k: &str| -> Res<Vec<Value>> { if crate::config::truthy(plan.get(k)) { py::py_iter(&plan[k]) } else { Ok(vec![]) } };
                let mut merge = Vec::new();
                for m in list("merge")? {
                    let m = as_dict(&m, "get")?;
                    let from: Vec<Value> = if crate::config::truthy(m.get("from")) { py::py_iter(&m["from"])?.iter().map(|i| json!(py_str(i))).collect() } else { vec![] };
                    merge.push(json!({"from": from, "text": s_or(m, "text")}));
                }
                let mut drop = Vec::new();
                for d in list("drop")? {
                    drop.push(json!({"id": s_or(as_dict(&d, "get")?, "id")}));
                }
                let p = Self::check_project(body.get("project"))?;
                self.mem_op(120, json!({"op": "tidy_apply", "project": p, "plan": {"merge": merge, "drop": drop}}), decode).map_err(|e| Fail::Value(tail(&e.text(), 400)))
            }
            _ => Err(Fail::value("没有这个接口")),
        }
    }

    // ---------- 调模型的用量账（state/llm_usage.jsonl，原版 llm.record 在写） ----------

    pub fn llm_usage(&self) -> Value {
        let renamed = |w: &Value| if w == &json!("值班员分诊") { json!("值班员排紧急程度") } else { w.clone() };
        let month = py::local_time("%Y-%m", crate::sign::now() as i64);
        let (mut tokens, mut calls) = (0i64, 0i64);
        let mut by_who: Vec<(Value, i64)> = Vec::new();
        let mut by_model: Vec<(Value, i64)> = Vec::new();
        let add = |v: &mut Vec<(Value, i64)>, k: Value, n: i64| match v.iter_mut().find(|(x, _)| *x == k) {
            Some(x) => x.1 += n,
            None => v.push((k, n)),
        };
        let raw = std::fs::read(self.state.join("llm_usage.jsonl")).unwrap_or_default();
        for l in py::splitlines(&String::from_utf8_lossy(&raw)) {
            let Ok(Value::Object(x)) = serde_json::from_str::<Value>(l) else { continue };
            let t = match x.get("t") {
                None | Some(Value::Null) if x.contains_key("t") => now(),   // localtime(None) 是现在
                v => py::num_or0(v),
            };
            if py::local_time("%Y-%m", t.floor() as i64) != month {
                continue;
            }
            let n = if crate::config::truthy(x.get("tokens")) { py::py_int(&x["tokens"]).unwrap_or(0) } else { 0 };
            tokens += n;
            calls += 1;
            add(&mut by_who, renamed(x.get("who").unwrap_or(&Value::Null)), n);
            add(&mut by_model, x.get("model").cloned().unwrap_or(Value::Null), n);
        }
        let obj = |v: Vec<(Value, i64)>| Value::Object(v.into_iter().map(|(k, n)| (if k.is_null() { "null".into() } else { py_str(&k) }, json!(n))).collect());
        json!({"ok": true, "month": month, "tokens": tokens, "calls": calls, "by_who": obj(by_who), "by_model": obj(by_model)})
    }
}
