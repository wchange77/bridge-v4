//! 节点配对、有效期和连接。配对码只在内存，设备令牌只保存摘要。
mod install;
mod http;
mod wire;

use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use fancy_regex::Regex;
use ipnet::IpNet;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::config::{Config, expanduser, truthy};
use crate::gate::addr_in;
use crate::py::{self, Fail, JsonFile, Res, py_str};
use crate::sign;

pub(crate) use wire::RpcError;
use wire::Link;
use http::response_problem;

const PROTO: &str = "2";
pub(crate) const ACP_TOOLS: [&str; 3] = ["acp_session", "acp_prompt", "acp_interaction"];
const DAY: i64 = 86_400;
const CODE_TTL: i64 = 1800;
const REPLAY_TTL: f64 = 30.0;
const LIFE_MAX_DAYS: i64 = 3650;
const GUEST_DAYS: i64 = 7;
const GUEST_MAX_DAYS: i64 = 30;
const FAIL_WINDOW: f64 = 600.0;
const FAIL_MAX: usize = 10;
const MAX_CODES: usize = 20;

static HOST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:[A-Za-z0-9.-]{1,253}|\[[0-9A-Fa-f:.]{2,45}\])(?::[0-9]{1,5})?$").unwrap());
static DEVICE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._-]{7,127}$").unwrap());
static CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^pair_[A-Za-z0-9_-]{8,64}$").unwrap());

fn s(v: &Value) -> String {
    if truthy(Some(v)) { py_str(v) } else { String::new() }
}

fn yes(re: &Regex, s: &str) -> bool {
    re.is_match(s).unwrap_or(false)
}

fn digest(token: &str) -> String {
    sign::hex(&Sha256::digest(token.as_bytes()))
}

fn url_host(url: &str) -> &str {
    let host = url.split_once("://").map_or(url, |(_, v)| v);
    if let Some(inner) = host.strip_prefix('[').and_then(|v| v.split_once(']').map(|p| p.0)) {
        inner
    } else {
        host.rsplit_once(':').map_or(host, |(v, _)| v)
    }
}

fn private(ip: IpAddr) -> bool {
    // Python ipaddress 在宿主机的分类。CGNAT 另在 Tailscale 分支判断。
    const IN: &str = "0.0.0.0/8 10.0.0.0/8 127.0.0.0/8 169.254.0.0/16 172.16.0.0/12 192.0.0.0/24 192.0.2.0/24 192.168.0.0/16 198.18.0.0/15 198.51.100.0/24 203.0.113.0/24 240.0.0.0/4 ::1/128 ::/128 64:ff9b:1::/48 100::/64 2001::/23 2001:db8::/32 2002::/16 fc00::/7 fe80::/10";
    const OUT: &str = "192.0.0.9/32 192.0.0.10/32 2001:1::1/128 2001:1::2/128 2001:3::/32 2001:4:112::/48 2001:20::/28 2001:30::/28";
    static NETS: LazyLock<[Vec<IpNet>; 2]> = LazyLock::new(|| [IN, OUT].map(|s| s.split_whitespace().map(|v| v.parse().unwrap()).collect()));
    let a = match ip {
        IpAddr::V6(v) => v.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        _ => ip,
    };
    NETS[0].iter().any(|n| n.contains(&a)) && !NETS[1].iter().any(|n| n.contains(&a))
}

fn tailnet(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => matches!(v.octets(), [100, 64..=127, _, _]),
        IpAddr::V6(v) => matches!(v.segments(), [0xfd7a, 0x115c, 0xa1e0, ..]),
    }
}

fn location(value: &str) -> &'static str {
    match value.trim_matches(['[', ']']).parse::<IpAddr>() {
        Ok(ip) if ip.is_loopback() => "local",
        Ok(ip) if tailnet(ip) => "tailscale",
        Ok(ip) if private(ip) => "lan",
        _ => "other",
    }
}

fn entries(data: &Value) -> impl Iterator<Item = (&String, &Value)> {
    data["nodes"].as_object().into_iter().flatten()
}

fn expires(node: &Value) -> Option<f64> {
    node.get("expires_at").filter(|v| truthy(Some(v))).map(|v| v.as_f64().unwrap_or(f64::NEG_INFINITY))
}

#[derive(Clone, Copy)]
enum Life {
    Days(i64),
    Until(i64),
}

impl Life {
    fn at(self, now: f64) -> i64 {
        match self {
            Self::Days(days) => (now + (days * DAY) as f64) as i64,
            Self::Until(t) => t,
        }
    }

    fn parse(body: &Value, now: f64) -> Res<Option<Self>> {
        let (days, until) = (&body["days"], &body["until"]);
        match (days.is_null(), until.is_null()) {
            (true, true) => Ok(None),
            (false, false) => Err(Fail::value("「几天」和「到某天」只选一个")),
            (false, true) => Ok(Some(Self::Days(valid_days(days, "天数")?))),
            (true, false) => until.as_f64().filter(|v| (now + 3600.0..=now + (LIFE_MAX_DAYS * DAY) as f64).contains(v))
                .map(|v| Some(Self::Until(v as i64))).ok_or_else(|| Fail::value("到期时间要在一小时以后、十年以内")),
        }
    }

    fn value(self) -> Value {
        match self {
            Self::Days(days) => json!({"days": days}),
            Self::Until(until) => json!({"until": until}),
        }
    }
}

fn valid_days(value: &Value, field: &str) -> Res<i64> {
    value.as_i64().filter(|v| (1..=LIFE_MAX_DAYS).contains(v))
        .ok_or_else(|| Fail::value(format!("{field}要是 1 到 {LIFE_MAX_DAYS} 的整数")))
}

#[derive(Clone)]
struct PairCode {
    exp: f64,
    note: String,
    agents: Vec<String>,
    name: String,
    life: Option<Life>,
    ws: String,
}

struct Paired {
    request: [String; 5],
    until: f64,
    reply: Value,
}

#[derive(Default)]
struct State {
    codes: HashMap<String, PairCode>,
    paired: VecDeque<Paired>,
    fails: HashMap<String, Vec<f64>>,
    conns: HashMap<String, Arc<Link>>,
    hellos: HashMap<String, Value>,
}

impl State {
    fn failures(&mut self, ip: &str, now: f64) -> &mut Vec<f64> {
        self.fails.retain(|_, times| {
            times.retain(|t| now - t < FAIL_WINDOW);
            !times.is_empty()
        });
        self.fails.entry(ip.into()).or_default()
    }
}

type Event = Box<dyn Fn(&str) + Send + Sync>;

pub(crate) struct Nodes {
    cfg: Config,
    file: JsonFile,
    state: PathBuf,
    memory: Mutex<State>,
    install: install::Kit,
    guests: Vec<String>,
    event: OnceLock<Event>,
    now: fn() -> f64,
}

impl Nodes {
    pub(crate) fn new(cfg: &Config, state: &Path) -> Self {
        let guests = match cfg.get("guest_cidrs") {
            Some(Value::String(s)) => vec![s.clone()],
            _ => cfg.strings("guest_cidrs"),
        };
        Self {
            cfg: cfg.clone(), file: JsonFile::new(state.join("nodes.json"), json!({"nodes": {}})),
            state: state.to_path_buf(), memory: Mutex::default(), guests, event: OnceLock::new(),
            install: install::Kit::new(expanduser(cfg.str("node_kit_dir").filter(|s| !s.is_empty()).unwrap_or("~/work/data/bridge/node-kit"))),
            now: sign::now_f64,
        }
    }

    pub(crate) fn events(&self, event: impl Fn(&str) + Send + Sync + 'static) {
        let _ = self.event.set(Box::new(event));
    }

    fn emit(&self, message: &str) {
        if let Some(event) = self.event.get() { event(message); }
    }

    fn audit(&self, ip: &str, what: &str, extra: Value) {
        let mut record = json!({"t": (self.now)() as i64, "ip": ip, "what": what});
        if let Some(extra) = extra.as_object() {
            record.as_object_mut().unwrap().extend(extra.clone());
        }
        let write = || -> std::io::Result<()> {
            std::fs::create_dir_all(&self.state)?;
            std::fs::OpenOptions::new().create(true).append(true).open(self.state.join("nodes_audit.jsonl"))?
                .write_all(format!("{}\n", py::py_json(&record)).as_bytes())
        };
        if let Err(e) = write() { eprintln!("节点审计：{e}"); }
    }

    pub(crate) fn enabled(&self) -> bool { self.cfg.truthy("nodes_enabled") }
    fn guest(&self, ip: &str) -> bool { addr_in(ip, &self.guests) }
    fn guest_expiry_ok(&self, ip: &str, until: Option<f64>) -> bool {
        !self.guest(ip) || until.is_some_and(|at| at <= (self.now)() + (GUEST_MAX_DAYS * DAY) as f64)
    }

    fn near(&self, ip: &str, listed: bool) -> bool {
        self.cfg.truthy("nodes_allow_any") || listed || ip.parse::<IpAddr>().is_ok_and(|v| v.is_loopback() || private(v) || matches!(v, IpAddr::V4(_)) && tailnet(v))
    }

    fn urls(&self) -> Vec<String> {
        let mut out = Vec::new();
        for raw in self.cfg.strings("bridge_urls") {
            let url = raw.trim().trim_end_matches('/');
            if install::url_ok(url) && (url.starts_with("https://") || location(url_host(url)) != "other") && !out.iter().any(|v| v == url) {
                out.push(url.to_string());
            }
        }
        out
    }

    pub(crate) fn endpoints(&self) -> Vec<Value> {
        self.urls().into_iter().map(|url| {
            let w = location(url_host(&url));
            let label = match w {
                "lan" => "在同一个局域网", "tailscale" => "在外地（Tailscale）", "local" => "本机", _ => "公开地址",
            };
            json!({"label": label, "url": url, "where": w})
        }).collect()
    }

    pub(crate) fn online(&self, nid: &str) -> bool {
        self.memory.lock().unwrap().conns.get(nid).is_some_and(|link| !link.closed())
    }

    pub(crate) fn hello(&self, nid: &str) -> Value {
        self.memory.lock().unwrap().hellos.get(nid).cloned().unwrap_or_default()
    }

    fn new_code(&self, body: &Value, ip: &str) -> Res<Value> {
        let now = (self.now)();
        let life = Life::parse(body, now)?;
        let agents = if body["agents"].is_null() { vec![json!("codex")] } else {
            let agents = body["agents"].as_array().filter(|v| v.iter().all(|a| a == "codex"))
                .ok_or_else(|| Fail::value("新电脑上只允许 codex 接活"))?;
            agents.clone()
        };
        let name = s(&body["name"]).trim().to_string();
        if name.chars().count() > 60 || name.chars().any(|c| c <= '\u{1f}' || "\"'\u{60}$".contains(c)) {
            return Err(Fail::value("名字最多 60 个字，不要引号、反引号和 $"));
        }
        let note = py::cut(&s(&body["note"]), 100);
        let code = format!("pair_{}", crate::kitcall::b64url(&sign::random(18)));
        {
            let mut mem = self.memory.lock().unwrap();
            mem.codes.retain(|_, c| c.exp >= now);
            if mem.codes.len() >= MAX_CODES {
                return Err(Fail::value("没用掉的配对码已经有 20 个：等它们过期（30 分钟）再发"));
            }
            mem.codes.insert(code.clone(), PairCode {
                exp: now + CODE_TTL as f64, note: note.clone(), name: name.clone(), life, ws: String::new(),
                agents: (!agents.is_empty()).then(|| "codex".to_string()).into_iter().collect(),
            });
        }
        let mut extra = json!({"note": note, "name": name, "agents": agents});
        if let Some(life) = life { extra["life"] = life.value(); }
        self.audit(ip, "code", extra);
        Ok(json!({"ok": true, "code": code, "expires": CODE_TTL}))
    }

    fn peek(&self, code: &str, ip: &str) -> Option<PairCode> {
        let now = (self.now)();
        {
            let mut mem = self.memory.lock().unwrap();
            if mem.failures(ip, now).len() < FAIL_MAX {
                if let Some(c) = mem.codes.get(code).filter(|c| c.exp >= now) {
                    return Some(c.clone());
                }
                mem.fails.get_mut(ip).unwrap().push(now);
            }
        }
        self.audit(ip, "kit-denied", Value::Null);
        None
    }

    fn pair(&self, body: &Value, ip: &str, base: &str) -> Res<(u16, Value)> {
        let now = (self.now)();
        let mut mem = self.memory.lock().unwrap();
        if mem.failures(ip, now).len() >= FAIL_MAX {
            return Ok(problem(429, "配对失败太多次，10 分钟后再试"));
        }
        let code = s(&body["code"]);
        let device = s(&body["device_id"]);
        let name = s(&body["name"]).trim().to_string();
        if !yes(&DEVICE, &device) || !(1..=100).contains(&name.chars().count()) {
            return Ok(problem(400, "device_id 或 name 不合规"));
        }
        let request = [code.clone(), ip.into(), device.clone(), name.clone(), base.into()];
        mem.paired.retain(|p| p.until >= now);
        if let Some(prev) = mem.paired.iter().find(|p| p.request == request) {
            let db = self.file.read_checked()?;
            let id = prev.reply["node"]["id"].as_str().unwrap_or("");
            let row = &db["nodes"][id];
            if truthy(row.get("enabled")) && !expires(row).is_some_and(|t| now >= t) {
                return Ok((201, prev.reply.clone()));
            }
        }
        let Some(c) = mem.codes.get(&code).filter(|c| c.exp >= now).cloned() else {
            mem.codes.remove(&code);
            mem.fails.get_mut(ip).unwrap().push(now);
            drop(mem);
            self.audit(ip, "pair-denied", Value::Null);
            return Ok(problem(403, "配对码不对、过期了或已经用过"));
        };
        if entries(&self.file.read_checked()?).any(|(_, n)| n["device_id"] == device) {
            return Ok(problem(409, "这个 device_id 已经配对过：在那台重新执行配对命令（每次配对会换一个新的）"));
        }
        let guest = self.guest(ip);
        let ws = (!guest && !c.ws.is_empty() && c.ws != base).then_some(c.ws);
        let unbounded = c.life.or_else(|| guest.then_some(Life::Days(GUEST_DAYS))).map(|life| life.at(now));
        let cap = (now + (GUEST_MAX_DAYS * DAY) as f64) as i64;
        let capped = guest && unbounded.is_some_and(|v| v > cap);
        let mut extra = Map::new();
        if let Some(ws) = &ws { extra.insert("ws".into(), json!(ws)); }
        if let Some(e) = unbounded { extra.insert("expires_at".into(), json!(if capped { cap } else { e })); }
        if guest { extra.insert("guest".into(), json!(true)); }
        if capped { extra.insert("capped".into(), json!(true)); }
        let nid = format!("node_{}", sign::hex(&sign::random(13)));
        let token = format!("{}{}", crate::auth::NodeScope::Nodes.prefix(), crate::kitcall::b64url(&sign::random(32)));
        let mut record = json!({"device_id": device, "name": name, "token_sha256": digest(&token), "enabled": true,
            "paired_at": now as i64, "paired_ip": ip, "note": c.note, "last_seen": null, "hello": null});
        record.as_object_mut().unwrap().extend(extra.clone());
        self.file.update_checked(|db| {
            let nodes = py::setdefault(db, "nodes", json!({}))?;
            nodes.as_object_mut().ok_or_else(|| Fail::value("节点表格式不对"))?.insert(nid.clone(), record);
            Ok(())
        })?;
        // 设备唯一检查、落盘、耗掉码都在一把锁下。写盘失败后码还能重试。
        mem.codes.remove(&code);
        let mut out = json!({"node": {"id": nid}, "device_token": token});
        if let Some(ws) = ws { out["websocket_endpoint"] = json!(ws); }
        if mem.paired.len() == MAX_CODES { mem.paired.pop_front(); }
        mem.paired.push_back(Paired { request, until: (now + REPLAY_TTL).min(c.exp), reply: out.clone() });
        drop(mem);
        extra.insert("node".into(), json!(nid));
        extra.insert("name".into(), json!(name));
        self.audit(ip, "pair", Value::Object(extra));
        self.emit(&format!("新节点配对：{name}（{ip}）"));
        Ok((201, out))
    }

    fn note_expired(&self, nid: &str, ip: &str) {
        let now = (self.now)();
        let mem = self.memory.lock().unwrap();
        let db = self.file.read();
        let old = &db["nodes"][nid];
        if !expires(old).is_some_and(|e| now >= e) || old["expires_at"] == old["expired_noted"] {
            return;
        }
        if self.file.update_checked(|d| {
            let row = d.get_mut("nodes").and_then(|rows| rows.get_mut(nid))
                .filter(|row| row.is_object() && row["expires_at"] == old["expires_at"])
                .ok_or_else(|| Fail::value("节点的有效期已变更"))?;
            row["expired_noted"] = old["expires_at"].clone();
            Ok(())
        }).is_err() {
            return;
        }
        drop(mem);
        self.audit(ip, "expired", json!({"node": nid, "expires_at": old["expires_at"]}));
        self.emit(&format!("节点 {} 的有效期到了：已断开，设备令牌不再收", py_str(&old["name"])));
    }

    pub(crate) fn view(&self) -> Value {
        if !self.enabled() { return json!({"ok": true, "enabled": false, "protocol": PROTO, "nodes": [], "codes": 0}); }
        let now = (self.now)();
        let db = self.file.read();
        for (id, _) in entries(&db).filter(|(_, n)| n["expires_at"] != n["expired_noted"] && expires(n).is_some_and(|e| now >= e)) {
            self.note_expired(id, "");
        }
        let mem = self.memory.lock().unwrap();
        let count = mem.codes.values().filter(|v| v.exp >= now).count();
        let db = self.file.read();
        let mut records: Vec<_> = entries(&db).collect();
        records.sort_by_key(|(_, n)| n["paired_at"].as_i64().unwrap_or(0));
        let mut rows = Vec::with_capacity(records.len());
        for (id, n) in records {
            let expired = expires(n).is_some_and(|e| now >= e);
            if expired {
                if let Some(link) = mem.conns.get(id) { link.close(1008); }
            }
            let conn = mem.conns.get(id).filter(|c| !c.closed());
            let ip = conn.map(|c| c.ip.as_str()).or_else(|| n["last_ip"].as_str().filter(|s| !s.is_empty())).or_else(|| n["paired_ip"].as_str());
            let mut loc = ip.map(location);
            if loc == Some("tailscale") && truthy(n.get("ws")) && matches!(location(n["paired_ip"].as_str().unwrap_or("")), "lan" | "local") {
                loc = Some("lan_ts");
            }
            let mut row = json!({"id": id, "name": n["name"], "note": n["note"], "enabled": truthy(n.get("enabled")),
                "paired_at": n["paired_at"], "paired_ip": n["paired_ip"], "online": conn.is_some(), "ip": conn.map(|c| &c.ip),
                "since": conn.map(|c| c.since), "last_seen": conn.map_or_else(|| n["last_seen"].clone(), |c| json!(c.seen())),
                "hello": n["hello"], "where": loc, "guest": truthy(n.get("guest")) || ip.is_some_and(|ip| self.guest(ip)),
                "rtt_ms": conn.and_then(|c| c.rtt()), "ws": n["ws"], "expires_at": n["expires_at"], "expired": expired});
            if truthy(n.get("capped")) { row["capped"] = json!(true); }
            rows.push(row);
        }
        let mut out = json!({"ok": true, "enabled": true, "protocol": PROTO, "nodes": rows, "codes": count});
        if !self.urls().is_empty() || !self.guests.is_empty() || self.cfg.truthy("node_rtt") { out["remote"] = json!(true); }
        if !self.guests.is_empty() { out["guest_max_days"] = json!(GUEST_MAX_DAYS); }
        out
    }

    pub(crate) fn post(&self, path: &str, body: &Value, ip: &str) -> Res<Value> {
        if !self.enabled() {
            return Err(Fail::value("节点功能没打开：在舰桥的 config.json 里把 nodes_enabled 设成 true 再重启"));
        }
        let action = path.strip_prefix("/api/nodes/").unwrap_or("");
        if action == "pair-code" { return self.new_code(body, ip); }
        let id = s(&body["id"]);
        let mut mem = self.memory.lock().unwrap();
        let mut extra = json!({});
        self.file.update_checked(|db| {
            let records = db.get_mut("nodes").and_then(Value::as_object_mut).ok_or_else(|| Fail::value("节点表格式不对"))?;
            let n = records.get_mut(&id).filter(|r| r.is_object()).ok_or_else(|| Fail::value("没有这个节点"))?;
            match action {
                "rename" => {
                    let name = py::strip(&s(&body["name"])).to_string();
                    if !(1..=100).contains(&name.chars().count()) { return Err(Fail::value("名字要 1–100 个字")); }
                    n["name"] = json!(name);
                }
                "enable" => n["enabled"] = json!(truthy(body.get("on"))),
                "remove" => { records.remove(&id); }
                "expiry" => {
                    let c = mem.conns.get(&id);
                    let guest = truthy(n.get("guest"))
                        || [n["paired_ip"].as_str(), n["last_ip"].as_str(), c.map(|c| c.ip.as_str())].into_iter().flatten().any(|ip| self.guest(ip));
                    let exp = self.set_expiry(n, body, guest)?;
                    let fields = n.as_object_mut().unwrap();
                    fields.remove("expired_noted");
                    fields.remove("capped");
                    if let Some(e) = exp { fields.insert("expires_at".into(), json!(e)); }
                    else { fields.remove("expires_at"); }
                    extra["expires_at"] = json!(exp);
                }
                _ => return Err(Fail::value("没有这个接口")),
            }
            Ok(())
        })?;
        if action == "remove" || action == "enable" && !truthy(body.get("on")) {
            if let Some(c) = mem.conns.get(&id) { c.close(1000); }
        }
        if action == "remove" { mem.hellos.remove(&id); }
        drop(mem);
        let mut audit = extra.clone();
        audit["node"] = json!(id);
        self.audit(ip, action, audit);
        extra["ok"] = json!(true);
        Ok(extra)
    }

    fn set_expiry(&self, node: &Value, body: &Value, guest: bool) -> Res<Option<i64>> {
        let now = (self.now)();
        let e = if body["forever"] == true {
            if guest { return Err(Fail::value("访客的设备只能有时效，不能改成永久")); }
            return Ok(None);
        } else if !body["renew"].is_null() {
            let days = valid_days(&body["renew"], "续期天数")?;
            let until = expires(node).ok_or_else(|| Fail::value("这台是永久的，不用续期"))?;
            (now.max(until) + (days * DAY) as f64) as i64
        } else {
            Life::parse(body, now)?.ok_or_else(|| Fail::value("要给几天（days）、到哪天（until），或者改成永久（forever）"))?.at(now)
        };
        let cap = (now + (GUEST_MAX_DAYS * DAY) as f64) as i64;
        if guest && e > cap {
            let date = py::local_time("%m 月 %d 日", cap).split_whitespace().map(|s| s.trim_start_matches('0')).collect::<Vec<_>>().join(" ");
            return Err(Fail::value(format!("访客的设备最多给到 {GUEST_MAX_DAYS} 天后（{date}）：要更久，快到期时再续期")));
        }
        Ok(Some(e))
    }
}

fn problem(status: u16, error: &str) -> (u16, Value) {
    (status, json!({"ok": false, "error": error}))
}

#[cfg(test)]
mod tests;
