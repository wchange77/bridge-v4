//! Start a clean copy of the kernel on a private loopback port and exercise the HTTP boundary.
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use http::Method;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{http_client, members::registry::{Registry, WriteBy}, sign};

const PASSWORD: &str = "bridge isolated self-test only";
type Result<T> = std::result::Result<T, String>;

struct Temp(PathBuf);

impl Temp {
    fn new() -> std::io::Result<Self> {
        let path = std::env::temp_dir().join(format!("bridge-native-selftest-{}", sign::hex(&sign::random(12))));
        crate::platform::create_dir_0700(&path, false)?;
        Ok(Self(path))
    }
}

impl Drop for Temp {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
}

struct Instance {
    proc: Child,
    addr: SocketAddr,
}

impl Drop for Instance {
    fn drop(&mut self) {
        let _ = self.proc.kill();
        let _ = self.proc.wait();
    }
}

fn fixture(root: &Path, company: bool) -> std::io::Result<()> {
    for dir in ["static", "kit/bin", "kit/net", "kit/inventory", "home", "cache", "state", "git"] {
        fs::create_dir_all(root.join(dir))?;
    }
    fs::write(root.join("static/index.html"), "<title>bridge-test</title>")?;
    fs::write(root.join("static/login.html"), "<title>bridge-login-test</title>")?;
    fs::write(root.join("static/app.js"), "/* bridge-test */")?;
    fs::write(root.join("static/app.css"), "/* bridge-test */")?;
    fs::write(root.join("kit/bin/kitvis.py"), concat!(
        "def canon(agent): return agent\n",
        "def wider(agent): return False\n",
        "def scrub(text, agent): return text\n",
        "def redact(value, agent): return value\n",
        "def summary(agent, alerts): return {}\n",
        "def read_salt(): return 'bridge-selftest-salt'\n",
    ))?;
    fs::write(root.join("kit/bin/kit-status"),
        "print('{\"generated\":\"fixture\",\"kit_version\":\"fixture\",\"machines\":[],\"projects\":[],\"projects_live\":{},\"alerts\":[]}')\n")?;
    fs::write(root.join("kit/net/hosts.conf"), "fixture 127.0.0.1 fixture ts=100.64.0.1\n")?;
    let kit = root.join("kit");
    let mut cfg = json!({
        "port": 0, "bind": "127.0.0.1", "machine": "fixture", "public_url": "http://fixture.invalid",
        "kit_dir": kit, "hosts_conf": kit.join("net/hosts.conf"), "kit_cache": root.join("cache"),
        "hub": {"local": true, "name": "fixture", "kit": kit}, "live_hosts": {"fixture": "off"},
        "files_db": root.join("cache/files.db"), "history_dir": root.join("cache/history"),
        "nodes_enabled": false, "records": {"on": false}, "digest": {"on": false},
        "password_sha256": sign::hex(&Sha256::digest(PASSWORD)),
    });
    if company {
        cfg["members_enabled"] = json!(true);
        cfg["members_git_root"] = json!(root.join("git"));
    } else {
        cfg["live_hosts"]["fixture"] = json!("local");
        cfg["nodes_enabled"] = json!(true);
        fs::write(root.join("kit/net/kitenv.conf"), "fixture\tpython3 /fake/kit-env\n")?;
        fs::write(root.join("kit/bin/kit-pulse"), concat!(
            "import os, time\n",
            "from pathlib import Path\n",
            "with open(Path(__file__).parents[2] / 'cache' / 'pulse-pids', 'a') as f:\n",
            "    print(os.getpid(), file=f)\n",
            "print('{\"ts\": 1}', flush=True)\n",
            "time.sleep(60)\n",
        ))?;
    }
    fs::write(root.join("config.json"), cfg.to_string())
}

impl Instance {
    fn command(root: &Path) -> Result<Command> {
        let mut cmd = Command::new(std::env::current_exe().map_err(|e| e.to_string())?);
        cmd.arg("--app").arg(root).arg("--port").arg("0").arg("--state").arg(root.join("state"))
            .current_dir(root).env_clear()
            .env("HOME", root.join("home")).env("USERPROFILE", root.join("home"))
            .env("TMPDIR", root).env("TEMP", root).env("TMP", root)
            .env("LANG", "C.UTF-8").env("TZ", "Asia/Shanghai").env("PYTHONDONTWRITEBYTECODE", "1");
        #[cfg(unix)]
        cmd.env("PATH", "/usr/bin:/bin");
        #[cfg(windows)]
        {
            if let Some(v) = std::env::var_os("PATH") { cmd.env("PATH", v); }
            if let Some(v) = std::env::var_os("SYSTEMROOT") { cmd.env("SYSTEMROOT", v); }
            if let Some(v) = std::env::var_os("COMSPEC") { cmd.env("COMSPEC", v); }
        }
        Ok(cmd)
    }

    fn start(root: &Path) -> Result<Self> {
        let mut proc = Self::command(root)?
            .stdout(Stdio::null()).stderr(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
        let log = proc.stderr.take().unwrap();
        let (tx, rx) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let mut tx = Some(tx);
            for line in BufReader::new(log).lines().map_while(std::result::Result::ok) {
                if let Some(addr) = line.strip_prefix("舰桥内核运行在 http://").or_else(|| line.strip_prefix("舰艇内核运行在 http://"))
                    .and_then(|s| s.split_whitespace().next())
                    .and_then(|s| s.parse::<SocketAddr>().ok())
                    && let Some(tx) = tx.take()
                {
                    let _ = tx.send(addr);
                }
            }
        });
        match rx.recv_timeout(Duration::from_secs(15)) {
            Ok(addr) if addr.ip().is_loopback() && addr.port() > 0 => Ok(Self { proc, addr }),
            _ => {
                let _ = proc.kill();
                let _ = proc.wait();
                Err("隔离内核未报出回环端口".into())
            }
        }
    }

    fn stop(&mut self, cookie: Option<&str>) -> Result<()> {
        let header = cookie.map(|v| ("cookie", v));
        self.check(Method::GET, "/api/shutdown", None, header.as_slice(), 200)?;
        self.wait_stopped()
    }

    fn wait_stopped(&mut self) -> Result<()> {
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until {
            match self.proc.try_wait().map_err(|e| e.to_string())? {
                Some(code) if code.success() => return Ok(()),
                Some(code) => return Err(format!("隔离内核关闭失败（{code}）")),
                None => std::thread::sleep(Duration::from_millis(25)),
            }
        }
        Err("隔离内核关闭超时".into())
    }

    fn check(&self, method: Method, path: &str, data: Option<&Value>, headers: &[(&str, &str)], want: u16) -> Result<Reply> {
        let payload = data.map(Value::to_string).unwrap_or_default();
        let label = path.split('?').next().unwrap_or(path);
        let mut headers: Vec<_> = headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        if data.is_some() { headers.push(("content-type".into(), "application/json".into())); }
        let (code, _, headers, body) = http_client::exchange(method.clone(), &format!("http://{}{path}", self.addr),
            payload.as_bytes(), &headers, 5.0, false).map_err(|e| format!("{method} {label}：{e}"))?;
        require(code == want, &format!("{method} {label} 应回 {want}，收到 {code}"))?;
        Ok(Reply { headers, body })
    }

    fn get(&self, path: &str, want: u16) -> Result<Reply> {
        self.check(Method::GET, path, None, &[], want)
    }

    fn post(&self, path: &str, data: Value, cookie: Option<&str>, want: u16) -> Result<Reply> {
        let mut headers = vec![("x-bridge", "1")];
        if let Some(cookie) = cookie { headers.push(("cookie", cookie)); }
        self.check(Method::POST, path, Some(&data), &headers, want)
    }

    fn live(&self) -> Result<TcpStream> {
        let os = |e: std::io::Error| format!("实时页 SSE：{e}");
        let mut socket = TcpStream::connect_timeout(&self.addr, Duration::from_secs(3)).map_err(os)?;
        socket.set_read_timeout(Some(Duration::from_secs(3))).map_err(os)?;
        write!(socket, "GET /api/live/stream HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n", self.addr).map_err(os)?;
        let mut data = Vec::new();
        let mut buf = [0; 128];
        while data.len() < 8192 {
            let n = socket.read(&mut buf).map_err(os)?;
            if n == 0 { break; }
            data.extend_from_slice(&buf[..n]);
            if data.windows(b"event: snap".len()).any(|part| part == b"event: snap") { break; }
        }
        let got = String::from_utf8_lossy(&data);
        require(got.starts_with("HTTP/1.1 200") && got.contains("text/event-stream") && got.contains("event: snap"), "实时页 SSE 首帧")?;
        Ok(socket)
    }
}

struct Reply {
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Reply {
    fn json(&self) -> Result<Value> { serde_json::from_slice(&self.body).map_err(|e| format!("正文不是 JSON：{e}")) }
    fn header(&self, key: &str) -> Result<&str> {
        self.headers.iter().find_map(|(k, v)| (k == key).then_some(v.as_str())).ok_or_else(|| format!("缺少 {key} 响应头"))
    }
    fn cookie(&self) -> Result<&str> { self.header("set-cookie").map(|s| s.split(';').next().unwrap_or("")) }
}

fn require(yes: bool, label: &str) -> Result<()> {
    if yes { Ok(()) } else { Err(label.into()) }
}

fn wait_for(label: &str, mut check: impl FnMut() -> bool) -> Result<()> {
    let until = Instant::now() + Duration::from_secs(5);
    while Instant::now() < until {
        if check() { return Ok(()); }
        std::thread::sleep(Duration::from_millis(25));
    }
    Err(label.into())
}

fn personal(root: &Path) -> Result<()> {
    let mut app = Instance::start(root)?;
    let listed = app.get("/api/plugins", 200)?.json()?;
    let enabled: Vec<_> = listed["suites"].as_array().ok_or("缺少套件清单")?.iter()
        .filter(|suite| suite["on"] == true).map(|suite| &suite["id"]).collect();
    require(enabled == [&json!("基础")], "全新安装只开基础套件")?;
    for path in ["/api/rooms", "/api/duty", "/api/live/stream", "/api/seat", "/v1/nodes/connect"] {
        app.get(path, 404)?;
    }
    app.post("/api/jobs/submit", json!({}), None, 404)?;
    for path in ["/api/tailscale/netcheck", "/api/tailscale/ping", "/api/tailscale/clear-exit", "/api/tailscale/up"] {
        app.post(path, json!({}), None, 404)?;
    }
    app.get("/api/cards", 200)?;
    let pulses = || fs::read_to_string(root.join("cache/pulse-pids")).unwrap_or_default();
    require(pulses().is_empty(), "机器套件没打开时启动了采样")?;
    for suite in ["协作", "机器", "接入"] {
        app.post("/api/plugins", json!({"suite": suite, "on": true}), None, 200)?;
    }
    for path in ["/api/ui", "/api/status", "/api/fleet", "/api/cards", "/api/nodes", "/api/onboard", "/api/busy", "/api/decisions"] {
        require(app.get(path, 200)?.json()?.is_object(), path)?;
    }
    app.post("/api/tailscale/down", json!({}), None, 404)?;
    app.post("/api/tailscale/set-exit", json!({"target": "mac"}), None, 404)?;
    app.get("/api/tailscale/netcheck", 404)?;
    app.check(Method::POST, "/api/tailscale/netcheck", Some(&json!({})), &[], 403)?;
    let bad_ping = app.post("/api/tailscale/ping", json!({"target": "-rf"}), None, 400)?;
    require(bad_ping.json()?["ok"] == false, "ping 拒绝 - 参数")?;
    wait_for("tailscale 写审计未落盘", || {
        fs::read_to_string(root.join("state/tailscale_audit.jsonl")).is_ok_and(|s| s.contains("/api/tailscale/ping"))
    })?;
    app.get("/v1/nodes/connect", 401)?;
    for prefix in ["bvl_", "bm_", "cells_"] {
        let token = format!("Bearer {prefix}{}", "x".repeat(43));
        app.check(Method::GET, "/v1/nodes/connect", None, &[("authorization", &token)], 403)?;
    }
    let health = app.get("/api/health", 200)?;
    require(health.json()?["ok"] == true, "健康检查")?;
    let etag = health.header("etag")?;
    app.check(Method::GET, "/api/health", None, &[("If-None-Match", etag)], 304)?;
    require(app.check(Method::HEAD, "/api/health", None, &[], 200)?.body.is_empty(), "HEAD 正文为空")?;
    require(app.get("/route/for/frontend", 200)?.body == b"<title>bridge-test</title>", "前端深链接")?;
    app.get("/api/not-a-route", 404)?;
    app.post("/api/not-a-route", json!({}), None, 404)?;
    app.check(Method::POST, "/api/not-a-route", Some(&json!({})), &[], 403)?;
    let unknown_memory = app.post("/api/memory/unknown", json!({}), None, 400)?;
    require(unknown_memory.json()?["error"] == "没有这个接口", "记忆写入口保留前缀门")?;
    app.get("/api/rooms", 404)?;
    require(app.get("/api/visibility/salt", 200)?.json()?["salt"] == "bridge-selftest-salt", "可见性盐")?;
    app.post("/api/login", json!({"password": "wrong"}), None, 401)?;
    let login = app.post("/api/login", json!({"password": PASSWORD}), None, 200)?;
    require(login.header("set-cookie")?.contains("HttpOnly"), "登录 cookie")?;
    let code = app.post("/api/pair", json!({}), None, 200)?.json()?;
    let url = code["urls"][0]["url"].as_str().ok_or("扫码 URL 缺失")?;
    let (_, target) = url.split_once("fixture.invalid").ok_or("扫码 URL 主机错误")?;
    require(app.get(target, 302)?.header("location")? == "/", "扫码登录跳转")?;
    app.get(target, 403)?;
    let mut stream = app.live()?;
    wait_for("机器套件开启后采样没有启动", || !pulses().is_empty())?;
    let before = pulses();
    let pid: u32 = before.lines().next().unwrap().parse().map_err(|_| "采样进程号无效")?;
    app.post("/api/plugins", json!({"suite": "机器", "on": false}), None, 200)?;
    stream.read_to_end(&mut Vec::new()).map_err(|e| format!("关掉机器套件后的 SSE：{e}"))?;
    wait_for("关掉机器套件后采样进程仍在", || !Path::new("/proc").join(pid.to_string()).exists())?;
    app.get("/api/live/stream", 404)?;
    app.post("/api/plugins", json!({"suite": "机器", "on": true}), None, 200)?;
    wait_for("重新打开机器套件后采样未重启", || pulses() != before)?;
    let mut reopened = app.live()?;
    let before = pulses();
    let pid: u32 = before.lines().last().unwrap().parse().map_err(|_| "重启的采样进程号无效")?;
    app.post("/api/plugins", json!({"suite": "机器", "on": false}), None, 200)?;
    app.post("/api/plugins", json!({"suite": "机器", "on": true}), None, 200)?;
    reopened.read_to_end(&mut Vec::new()).map_err(|e| format!("快速关开后的旧 SSE：{e}"))?;
    wait_for("快速关开后旧采样进程仍在", || !Path::new("/proc").join(pid.to_string()).exists())?;
    wait_for("快速关开后新采样未启动", || pulses() != before)?;
    drop(app.live()?);
    app.post("/api/plugins", json!({"suite": "协作", "on": false}), None, 200)?;
    require(app.check(Method::HEAD, "/api/memory", None, &[], 404)?.body.is_empty(), "关闭套件后的 HEAD")?;
    app.post("/api/memory/unknown", json!({}), None, 404)?;
    app.post("/api/cards/ask", json!({
        "title": "selftest card", "reason": "fixture", "source": "selftest", "ref": "fixture",
        "rec": "yes", "why": "fixture",
        "options": [{"key": "yes", "label": "同意"}, {"key": "no", "label": "拒绝"}]
    }), None, 200)?;
    app.stop(None)?;
    let mut restarted = Instance::start(root)?;
    require(restarted.get("/api/cards", 200)?.json()?.to_string().contains("selftest card"), "审批卡重启后保留")?;
    restarted.get("/api/rooms", 404)?;
    restarted.post("/api/memory/unknown", json!({}), None, 404)?;
    restarted.stop(None)?;
    let settings = root.join("state/plugins.json");
    fs::write(&settings, "{坏的套件配置").map_err(|e| e.to_string())?;
    let mut damaged = Instance::start(root)?;
    damaged.get("/api/cards", 200)?;
    damaged.get("/api/rooms", 404)?;
    damaged.post("/api/plugins", json!({"suite": "机器", "on": true}), None, 400)?;
    require(fs::read_to_string(settings).map_err(|e| e.to_string())? == "{坏的套件配置", "损坏的开关文件保留原样")?;
    damaged.stop(None)?;
    println!("隔离个人实例通过：状态、访问门、扫码、套件启停、SSE、审批卡重启与关闭");
    Ok(())
}

fn company(root: &Path) -> Result<()> {
    let cfg_path = root.join("config.json");
    let mut cfg: Value = serde_json::from_str(&fs::read_to_string(&cfg_path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    fs::write(&cfg_path, cfg.to_string()).map_err(|e| e.to_string())?;
    let rejected = Instance::command(root)?.output().map_err(|e| e.to_string())?;
    require(rejected.status.code() == Some(2) && String::from_utf8_lossy(&rejected.stderr).contains("--profile vessel"),
        "旧 members_enabled 必须显式选择 vessel")?;
    cfg["profile"] = json!("vessel");
    cfg["nodes_enabled"] = json!(true);
    fs::write(&cfg_path, cfg.to_string()).map_err(|e| e.to_string())?;
    let reg = Registry::new(&root.join("state"), 12.0, 30.0);
    reg.add_member("boss", "测试管理员", "owner", PASSWORD, WriteBy::Local).map_err(|e| e.to_string())?;
    let mut app = Instance::start(root)?;
    app.get("/api/status", 401)?;
    let owner = app.post("/api/login", json!({"member": "boss", "password": PASSWORD}), None, 200)?;
    let owner = owner.cookie()?;
    app.post("/api/members/add", json!({"id": "alice", "password": PASSWORD}), Some(owner), 200)?;
    let member = app.post("/api/login", json!({"member": "alice", "password": PASSWORD}), None, 200)?;
    let member = member.cookie()?;
    require(app.check(Method::GET, "/api/whoami", None, &[("cookie", owner)], 200)?.json()?["who"] == "owner", "舰艇 owner")?;
    for path in ["/api/rooms", "/api/live", "/api/files", "/api/nodes", "/api/cells", "/api/office", "/api/spider", "/api/proxy", "/api/tailscale", "/views/net.js"] {
        app.check(Method::GET, path, None, &[("cookie", owner)], 404)?;
    }
    for path in ["/api/tailscale/netcheck", "/api/tailscale/ping", "/api/tailscale/clear-exit", "/api/tailscale/up"] {
        app.post(path, json!({}), Some(owner), 404)?;
    }
    let fleet = app.check(Method::GET, "/api/fleet", None, &[("cookie", member)], 200)?.json()?;
    require(fleet["devices"].as_array().is_some_and(|devices| devices.len() == 1)
        && fleet["devices"][0]["name"] == "_vessel:host" && fleet["devices"][0]["hub"] == true
        && fleet["devices"][0]["status"] == "online", "舰艇报了自己那台")?;
    require(root.join("state/vessel.db").is_file(), "舰艇 SQLite 落在独立状态目录")?;
    require(app.check(Method::GET, "/api/members/me", None, &[("cookie", member)], 200)?.json()?["member"]["id"] == "alice", "成员登录")?;
    app.post("/api/members/token", json!({"member": "alice"}), Some(member), 403)?;
    app.post("/api/members/status", json!({"member": "alice", "active": false}), Some(owner), 200)?;
    app.check(Method::GET, "/api/members/me", None, &[("cookie", member)], 401)?;
    require(crate::platform::terminate_child(&mut app.proc), "停止隔离舰艇")?;
    app.wait_stopped()?;
    println!("隔离舰艇实例通过：显式 profile、舰队、个人路由拒绝、成员和会话撤销");
    Ok(())
}

pub(crate) fn run(args: &[String]) -> Result<()> {
    if !args.is_empty() {
        return Err("用 bridge selftest（启动两个回环隔离实例）".into());
    }
    let tmp = Temp::new().map_err(|e| e.to_string())?;
    for (name, test, co) in [("personal", personal as fn(&Path) -> Result<()>, false), ("company", company, true)] {
        let root = tmp.0.join(name);
        fixture(&root, co).map_err(|e| e.to_string())?;
        test(&root)?;
    }
    Ok(())
}
