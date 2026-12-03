//! 身份和门（计划 3.1「访问控制」，和 server.py 的 Allowlist、IPSet、Auth、guest_gate、allowed 一样）。
//!
//! - 白名单：本机、`allow_extra`（精确地址或网段）、`hosts_conf` 里每行的第二列；每 5 分钟重读，换 IP 不用重启；
//! - 访客网段 `guest_cidrs`：排在一切前面，只给节点协议的入口；
//! - 口令：`password_sha256`；cookie `bridge_auth=<到期>.<签名>`，签名 = HMAC-SHA256(state/secret, "到期|口令哈希")，和原版互认；
//!   同一地址 5 分钟内错 5 次先拒绝。

use hmac::{Hmac, Mac};
use ipnet::IpNet;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::config::{Config, expanduser, py_str};
use crate::sign::{hex, now_f64};

pub const COOKIE: &str = "bridge_auth";
pub const DAYS: u64 = 30;
pub const PUBLIC: [&str; 3] = ["/app.css", "/icon.svg", "/icon.ico"];

struct Allow {
    ips: HashSet<String>,
    nets: Vec<IpNet>,
    names: HashMap<String, String>,
    loaded: Option<Instant>,
}

pub struct Gate {
    allow: Mutex<Allow>,
    allow_extra: Vec<String>,
    pub ip_names: HashMap<String, String>,
    hosts_conf: PathBuf,
    pub allow_all: bool,
    guest_cidrs: Vec<String>,
    pub nodes_enabled: bool,
    pub auth: Auth,
    pub machine: String,
}

/// nodes.py 的 addr_in：精确地址或网段；写坏的项跳过。
pub fn addr_in(ip: &str, items: &[String]) -> bool {
    let Ok(a) = ip.parse::<IpAddr>() else { return false };
    items.iter().any(|x| {
        let x = x.trim();
        x.parse::<IpNet>().map(|n| n.contains(&a)).or_else(|_| x.parse::<IpAddr>().map(|b| b == a)).unwrap_or(false)
    })
}

/// nodes.py 的 guest_path：访客地址能用的几个节点入口。
pub fn guest_path(method: &str, path: &str) -> bool {
    if method == "POST" {
        return path == "/v1/nodes/pair";
    }
    method == "GET" && (path == "/v1/nodes/connect" || path == "/v1/nodes/setup" || path.starts_with("/v1/nodes/setup/") || path.starts_with("/v1/nodes/kit/"))
}

impl Gate {
    pub fn new(cfg: &Config, state: PathBuf) -> Gate {
        let ip_names = match cfg.get("ip_names") {
            Some(Value::Object(m)) => m.iter().map(|(k, v)| (k.clone(), py_str(v))).collect(),
            _ => HashMap::new(),
        };
        let guest_cidrs = match cfg.get("guest_cidrs") {
            Some(Value::String(s)) => vec![s.clone()],
            Some(Value::Array(a)) => a.iter().map(py_str).collect(),
            _ => vec![],
        };
        let machine = cfg.str("machine").filter(|s| !s.is_empty()).map(str::to_string).unwrap_or_else(|| {
            std::fs::read_to_string(expanduser("~/.config/agent-kit/host")).map(|s| s.trim().to_string())
                .unwrap_or_else(|_| std::fs::read_to_string("/proc/sys/kernel/hostname").map(|s| s.trim().to_string()).unwrap_or_default())
        });
        Gate {
            allow: Mutex::new(Allow { ips: HashSet::new(), nets: vec![], names: HashMap::new(), loaded: None }),
            allow_extra: cfg.strings("allow_extra"),
            ip_names,
            hosts_conf: expanduser(cfg.str("hosts_conf").unwrap_or("~/work/agent-kit/net/hosts.conf")),
            allow_all: cfg.truthy("allow_all"),
            guest_cidrs,
            nodes_enabled: cfg.truthy("nodes_enabled"),
            auth: Auth::new(cfg.str("password_sha256").unwrap_or(""), state),
            machine,
        }
    }

    fn reload(&self) -> std::sync::MutexGuard<'_, Allow> {
        let mut a = self.allow.lock().unwrap();
        if a.loaded.is_none_or(|t| t.elapsed() > Duration::from_secs(300)) {
            let mut items: Vec<String> = vec!["127.0.0.1".into(), "::1".into()];
            items.extend(self.allow_extra.iter().cloned());
            let mut names = self.ip_names.clone();
            if let Ok(text) = std::fs::read_to_string(&self.hosts_conf) {
                for line in text.lines() {
                    let parts: Vec<&str> = line.split('#').next().unwrap_or("").split_whitespace().collect();
                    if parts.len() >= 2 {
                        items.push(parts[1].to_string());
                        names.entry(parts[1].to_string()).or_insert_with(|| parts[0].to_string());
                    }
                }
            }
            a.ips = items.iter().filter(|x| !x.contains('/')).cloned().collect();
            a.nets = items.iter().filter(|x| x.contains('/')).filter_map(|x| x.parse::<IpNet>().ok()).collect();
            a.names = names;
            a.loaded = Some(Instant::now());
        }
        a
    }

    /// `ip in ALLOW.get()`
    pub fn listed(&self, ip: &str) -> bool {
        let a = self.reload();
        a.ips.contains(ip) || ip.parse::<IpAddr>().is_ok_and(|x| a.nets.iter().any(|n| n.contains(&x)))
    }

    pub fn name_of(&self, ip: &str) -> Option<String> {
        self.reload().names.get(ip).cloned()
    }

    pub fn guest(&self, ip: &str) -> bool {
        addr_in(ip, &self.guest_cidrs)
    }

    /// Handler.trusted（成员模式不经内核）：allow_all、白名单、有效的口令 cookie。
    pub fn trusted(&self, ip: &str, cookie: Option<&str>) -> bool {
        self.allow_all || self.listed(ip) || self.auth.valid(cookie)
    }
}

pub struct Auth {
    hash: String,
    state: PathBuf,
    key: Mutex<Option<Vec<u8>>>,
    fails: Mutex<HashMap<String, Vec<f64>>>,
}

pub enum Login {
    Ok(String),
    Wrong,
    TooMany,
}

impl Auth {
    fn new(sha: &str, state: PathBuf) -> Auth {
        let mut hash = sha.trim().to_ascii_lowercase();
        if !hash.is_empty() && !(hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())) {
            eprintln!("config 的 password_sha256 不是 64 位十六进制，口令登录不启用");
            hash.clear();
        }
        Auth { hash, state, key: Mutex::new(None), fails: Mutex::new(HashMap::new()) }
    }

    pub fn on(&self) -> bool {
        !self.hash.is_empty()
    }

    /// state/secret：没有就生成（0600）。内核启动时先调一次，原版之后读到的是同一把。
    pub fn secret(&self) -> Vec<u8> {
        let mut k = self.key.lock().unwrap();
        if k.is_none() {
            let path = self.state.join("secret");
            let mut key = std::fs::read_to_string(&path).ok().and_then(|t| crate::sign::unhex(t.trim())).unwrap_or_default();
            if key.len() < 32 {
                key = crate::sign::random(32);
                let _ = std::fs::create_dir_all(&self.state);
                use std::io::Write;
                if let Ok(mut f) = crate::platform::open_private_truncate(&path) {
                    let _ = f.write_all(hex(&key).as_bytes());
                }
            }
            *k = Some(key);
        }
        k.clone().unwrap()
    }

    fn sign(&self, exp: u64) -> String {
        let mut m = Hmac::<Sha256>::new_from_slice(&self.secret()).unwrap();
        m.update(format!("{exp}|{}", self.hash).as_bytes());
        hex(&m.finalize().into_bytes())
    }

    pub fn valid(&self, cookie_header: Option<&str>) -> bool {
        let Some(h) = cookie_header.filter(|h| self.on() && !h.is_empty()) else { return false };
        let value = h.split(';').map(|p| p.trim()).find_map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (k == COOKIE).then_some(v)
        }).unwrap_or("");
        let (exp, sig) = value.split_once('.').unwrap_or((value, ""));
        if exp.is_empty() || !exp.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        let Ok(e) = exp.parse::<u64>() else { return false };
        (e as f64) > now_f64() && crate::sign::same(sig, &self.sign(e))
    }

    pub fn issue(&self) -> String {
        let exp = crate::sign::now() + DAYS * 86400;
        format!("{exp}.{}", self.sign(exp))
    }

    pub fn login(&self, password: &str, ip: &str) -> Login {
        let now = now_f64();
        {
            let mut f = self.fails.lock().unwrap();
            f.retain(|_, v| v.last().is_some_and(|t| now - t < 300.0));
            if f.get(ip).is_some_and(|v| v.len() >= 5) {
                return Login::TooMany;
            }
            let got = hex(&Sha256::digest(password.as_bytes()));
            if !crate::sign::same(&got, &self.hash) {
                f.entry(ip.to_string()).or_default().push(now);
                return Login::Wrong;
            }
            f.remove(ip);
        }
        Login::Ok(self.issue())
    }

    pub fn cookie(value: &str, max_age: u64) -> String {
        format!("{COOKIE}={value}; Max-Age={max_age}; Path=/; HttpOnly; SameSite=Lax")
    }
}
