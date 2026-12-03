//! 装机包、计划和 Win+R / curl 引导脚本。
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use fancy_regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{CODE, HOST, Nodes, location, problem, s, url_host, yes};
use crate::plugins::Req;
use crate::sign;

const SETUP: &str = "/v1/nodes/setup";
const KIT: &str = "/v1/nodes/kit/";
static ZIP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^node-v(\d+)\.(\d+)\.(\d+)-win-x64\.zip$").unwrap());
static TGZ: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^node-v(\d+)\.(\d+)\.(\d+)-(linux|darwin)-(x64|arm64)\.tar\.gz$").unwrap());
static EXE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^agentdock-(linux|darwin)-(amd64|arm64)$").unwrap());

#[derive(Clone, Copy)]
enum Platform<'a> {
    Windows,
    Unix(&'a str, &'a str),
}

struct Files {
    exe: Option<Value>,
    node: Option<Value>,
}

#[derive(PartialEq, Eq)]
struct Stamp {
    dev: u64,
    inode: u64,
    size: u64,
    mtime: (i64, i64),
    ctime: (i64, i64),
}

pub(super) struct Kit {
    root: PathBuf,
    hashes: Mutex<HashMap<PathBuf, (Stamp, String)>>,
}

impl Kit {
    pub(super) fn new(root: PathBuf) -> Self { Self { root, hashes: Mutex::default() } }

    fn stat(&self, path: &Path) -> io::Result<(u64, String)> {
        let (_, size, digest) = self.open_hash(path)?;
        Ok((size, digest))
    }

    fn open_hash(&self, path: &Path) -> io::Result<(File, u64, String)> {
        let mut file = File::open(path)?;
        let meta = file.metadata()?;
        if !meta.is_file() { return Err(io::Error::from(io::ErrorKind::NotFound)); }
        let size = meta.len();
        let (dev, inode) = crate::platform::dev_ino(&meta);
        let stamp = Stamp { dev, inode, size,
            mtime: crate::platform::mtime_parts(&meta), ctime: crate::platform::ctime_parts(&meta) };
        if let Some((_, key)) = self.hashes.lock().unwrap().get(path).filter(|(old, _)| *old == stamp) {
            return Ok((file, size, key.clone()));
        }
        let mut h = Sha256::new();
        let buf_len = (size as usize).clamp(4096, 256 << 10);
        let mut bytes = vec![0u8; buf_len];
        loop {
            let read = file.read(&mut bytes)?;
            if read == 0 { break; }
            h.update(&bytes[..read]);
        }
        let key = sign::hex(&h.finalize());
        file.rewind()?;
        self.hashes.lock().unwrap().insert(path.to_path_buf(), (stamp, key.clone()));
        Ok((file, size, key))
    }

    fn files(&self, n: &Nodes, platform: Platform<'_>) -> Files {
        let (exe, pin, re) = match platform {
            Platform::Windows => ("agentdock.exe".to_string(), n.cfg.str("node_exe_sha256").unwrap_or(""), &*ZIP),
            Platform::Unix(os, arch) => (format!("agentdock-{os}-{arch}"),
                n.cfg.get("node_exe_sha256_unix").and_then(|v| v[format!("{os}-{arch}")].as_str()).unwrap_or(""), &*TGZ),
        };
        let hash = self.stat(&self.root.join(&exe)).ok();
        let exe = hash.filter(|(_, h)| pin.is_empty() || h.eq_ignore_ascii_case(pin))
            .map(|(size, sha)| json!({"name": exe, "size": size, "sha256": sha}));
        let latest = std::fs::read_dir(&self.root).into_iter().flatten().filter_map(Result::ok).filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let m = re.captures(&name).ok()??;
            if let Platform::Unix(os, arch) = platform {
                if m.get(4)?.as_str() != os || m.get(5)?.as_str() != if arch == "amd64" { "x64" } else { "arm64" } { return None; }
            }
            let version: Vec<u64> = (1..=3).map(|i| m.get(i)?.as_str().parse().ok()).collect::<Option<_>>()?;
            Some((version, name))
        }).max();
        let node = latest.and_then(|(v, name)| {
            let (size, sha) = self.stat(&self.root.join(&name)).ok()?;
            Some(json!({"name": name, "version": format!("v{}.{}.{}", v[0], v[1], v[2]), "size": size, "sha256": sha}))
        });
        Files { exe, node }
    }
}

pub(super) fn url_ok(url: &str) -> bool {
    url.strip_prefix("http://").or_else(|| url.strip_prefix("https://")).is_some_and(|host| yes(&HOST, host))
}

pub(super) fn base(host: &str) -> String {
    if yes(&HOST, host) { format!("http://{host}") } else { String::new() }
}

fn raw_query<'a>(query: &'a str, key: &str) -> &'a str {
    query.split('&').filter_map(|s| s.split_once('=')).find_map(|(k, v)| (k == key).then_some(v)).unwrap_or("")
}

fn unix_os(name: &str) -> Option<&'static str> {
    match name.to_ascii_lowercase().as_str() {
        "linux" => Some("linux"),
        "mac" | "macos" | "darwin" => Some("darwin"),
        _ => None,
    }
}

fn unix_arch(name: &str) -> Option<&'static str> {
    match name.to_ascii_lowercase().as_str() {
        "amd64" | "x86_64" | "x64" => Some("amd64"),
        "arm64" | "aarch64" => Some("arm64"),
        _ => None,
    }
}

pub(super) enum Install {
    Json(u16, Value),
    Text(String),
    File(File, u64, String),
}

impl Install {
    fn error(code: u16, msg: &str) -> Self {
        let (_, body) = problem(code, msg);
        Self::Json(code, body)
    }

    fn open(path: &Path, name: &str) -> Self {
        if let Ok(file) = File::open(path) {
            if let Ok(meta) = file.metadata() {
                if meta.is_file() { return Self::File(file, meta.len(), name.into()); }
            }
        }
        Self::error(404, &format!("舰桥这边没有 {name}"))
    }
}

impl Nodes {
    pub(super) fn plan(&self, code: &str, base: &str, ip: &str, ws: &str) -> Value {
        self.make_plan(code, base, ip, ws, Platform::Windows)
    }

    fn make_plan(&self, code: &str, base: &str, ip: &str, ws: &str, platform: Platform<'_>) -> Value {
        let mut record = if code.is_empty() { None } else { self.peek(code, ip) };
        let files = self.install.files(self, platform);
        let guest = self.guest(ip);
        let urls = self.urls();
        let alt = (!ws.is_empty() && ws.len() <= 2 && ws.bytes().all(|b| b.is_ascii_digit())).then(|| ws.parse::<usize>().ok()).flatten()
            .and_then(|i| urls.get(i)).filter(|u| !guest && u.as_str() != base && location(url_host(u)) == "tailscale");
        let mut mem = self.memory.lock().unwrap();
        if let (Some(u), Some(r), Some(c)) = (alt, &mut record, mem.codes.get_mut(code)) {
            c.ws = u.clone();
            r.ws = u.clone();
        }
        let db = self.file.read();
        let online = record.as_ref().and_then(|_| mem.conns.iter().filter(|(id, c)| c.ip == ip && !c.closed() && db["nodes"][*id].is_object())
            .min_by_key(|(_, c)| c.since).map(|(id, _)| json!({"id": id, "name": db["nodes"][id]["name"]})));
        let mut out = json!({
            "ok": true, "bridge": base, "ip": ip, "code_ok": record.is_some(),
            "expires_in": record.as_ref().map_or(0, |r| (r.exp - (self.now)()) as i64),
            "agents": record.as_ref().map_or_else(|| json!(["codex"]), |r| json!(r.agents)),
            "name": record.as_ref().map_or("", |r| &r.name), "online_node": online,
            "exe": if record.is_some() { files.exe } else { None }, "node": files.node,
            "proxy": if guest || record.is_none() { String::new() } else { s(&self.cfg.get("node_proxy").cloned().unwrap_or_default()) },
            "npm_registry": self.cfg.get("node_npm_registry").map_or_else(|| "https://registry.npmmirror.com".into(), s),
            "bridge_urls": if guest || urls.is_empty() { vec![base.to_string()] } else { urls },
            "ws": record.as_ref().map_or("", |r| &r.ws)
        });
        if let Platform::Unix(os, arch) = platform {
            out["os"] = json!(os);
            out["arch"] = json!(arch);
        }
        out
    }

    pub(super) fn setup(&self, req: &Req) -> Install {
        let ip = &req.ip;
        let base = base(req.header("host").unwrap_or(""));
        if base.is_empty() { return Install::error(400, "Host 不对"); }
        let (path, query) = (req.path.as_str(), req.query.as_str());
        let os = raw_query(query, "os");
        if path == SETUP || path.starts_with("/v1/nodes/setup/") {
            let code = path.strip_prefix("/v1/nodes/setup/").unwrap_or("");
            if !code.is_empty() && !yes(&CODE, code) { return Install::error(404, "这一行不对：重新去舰桥「节点」页复制"); }
            let ua = req.header("user-agent").unwrap_or("").to_ascii_lowercase();
            let shell = unix_os(os).is_some() || !os.eq_ignore_ascii_case("windows") && (ua.starts_with("curl/") || ua.starts_with("wget/"));
            return Install::Text(setup_script(&base, code, shell));
        }

        let name = path.strip_prefix(KIT).unwrap_or("");
        let code = raw_query(query, "code");
        let code = if code.is_empty() || yes(&CODE, code) { code } else { "pair_x" };
        let arch = unix_arch(raw_query(query, "arch"));
        let os = unix_os(os);
        let ws = raw_query(query, "ws");
        if name == "plan.env" || name == "plan.json" && os.is_some() {
            let (Some(os), Some(arch)) = (os, arch) else {
                return Install::error(400, "要带 os=linux|mac 和 arch=amd64|arm64");
            };
            let p = self.make_plan(code, &base, ip, ws, Platform::Unix(os, arch));
            return if name == "plan.env" { Install::Text(plan_env(&p)) } else { Install::Json(200, p) };
        }
        if name == "plan.json" { return Install::Json(200, self.plan(code, &base, ip, ws)); }
        if matches!(name, "node_install.ps1" | "node_install.sh") {
            return Install::open(&self.cfg.app.join("tools").join(name), name);
        }

        let unix_exe = EXE.captures(name).ok().flatten();
        let unix_node = TGZ.captures(name).ok().flatten();
        let platform = if let Some(m) = &unix_exe {
            Platform::Unix(m.get(1).unwrap().as_str(), m.get(2).unwrap().as_str())
        } else if let Some(m) = &unix_node {
            Platform::Unix(m.get(4).unwrap().as_str(), if m.get(5).unwrap().as_str() == "x64" { "amd64" } else { "arm64" })
        } else { Platform::Windows };
        let files = self.install.files(self, platform);
        if unix_exe.is_some() || name == "agentdock.exe" {
            let unavailable = || {
                let msg = if unix_exe.is_some() { format!("舰桥的装机包目录里没有能给的 {name}") }
                    else { "舰桥的装机包目录里没有能给的节点程序".into() };
                Install::error(404, &msg)
            };
            let Some(exe) = files.exe else { return unavailable() };
            if code.is_empty() || self.peek(code, ip).is_none() {
                return Install::error(403, "节点程序要带有效的配对码才给");
            }
            let Ok((file, size, digest)) = self.install.open_hash(&self.install.root.join(name)) else { return unavailable() };
            if exe["sha256"] != digest { return unavailable(); }
            self.audit(ip, "kit-exe", if unix_exe.is_some() { json!({"file": name}) } else { Value::Null });
            return Install::File(file, size, name.into());
        } else if files.node.as_ref().is_none_or(|v| v["name"] != name) {
            return Install::error(404, "没有这个文件");
        }
        Install::open(&self.install.root.join(name), name)
    }
}

fn plan_env(p: &Value) -> String {
    let urls = p["bridge_urls"].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|s| url_ok(s)).collect::<Vec<_>>().join(" ");
    let agents = p["agents"].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|&a| a == "codex").collect::<Vec<_>>().join(" ");
    let text = |v: &Value| if v.is_null() { String::new() } else { super::py_str(v) };
    let rows = [
        ("OK", "1".to_string()), ("CODE_OK", if p["code_ok"] == true { "1" } else { "0" }.into()), ("EXPIRES_IN", text(&p["expires_in"])),
        ("IP", text(&p["ip"])), ("NAME", text(&p["name"])), ("AGENTS", agents), ("ONLINE_NODE", text(&p["online_node"]["name"])),
        ("BRIDGE_URLS", urls), ("OS", text(&p["os"])), ("ARCH", text(&p["arch"])),
        ("EXE_NAME", text(&p["exe"]["name"])), ("EXE_SIZE", text(&p["exe"]["size"])), ("EXE_SHA256", text(&p["exe"]["sha256"])),
        ("NODE_NAME", text(&p["node"]["name"])), ("NODE_VERSION", text(&p["node"]["version"])), ("NODE_SIZE", text(&p["node"]["size"])),
        ("NODE_SHA256", text(&p["node"]["sha256"])), ("PROXY", text(&p["proxy"])), ("NPM_REGISTRY", text(&p["npm_registry"])),
        ("WS", p["ws"].as_str().filter(|s| url_ok(s)).unwrap_or("").into()),
    ];
    let mut out = "# 舰桥接入计划（node_install.sh 按行读）\n".to_string();
    use std::fmt::Write;
    for (key, value) in rows { writeln!(out, "{key}={}", value.replace(['\r', '\n', '\0'], " ")).unwrap(); }
    out
}

fn setup_script(base: &str, code: &str, shell: bool) -> String {
    let template = if shell { include_str!("setup.sh") } else { include_str!("setup.ps1") };
    template.replace("@BRIDGE@", base).replace("@CODE@", code)
}
