//! 在四台上跑 agent-kit 的工具（live.py 的 load_hosts / argv / call 那一段，阶段 5 先搬过来给代理、角色、记忆用）。
//! 机器清单来自 agent-kit 的 net/kitenv.conf，每台怎么到（local / hub / ssh / via-hub / ssh:<目标> / off）照 config 的 live_hosts，
//! 没写的按「中枢是不是本机」推。任务参数用 base64，定时任务走字面参数。

use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::config::{Config, expanduser};
use crate::py::{self, py_str};

const SSH_OPTS: [&str; 8] = ["-o", "BatchMode=yes", "-o", "ConnectTimeout=8", "-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=3"];

#[derive(Clone, Default)]
pub struct Hosts {
    /// 机器 → kit-env 的完整命令（kitenv.conf 的顺序）
    pub cmds: Vec<(String, String)>,
    pub routes: Vec<(String, String)>,
    pub error: Option<String>,
}

impl Hosts {
    pub fn has(&self, h: &str) -> bool {
        self.cmds.iter().any(|(x, _)| x == h)
    }
    pub fn names(&self) -> Vec<String> {
        self.cmds.iter().map(|(h, _)| h.clone()).collect()
    }
    pub fn route(&self, h: &str) -> &str {
        self.routes.iter().find(|(x, _)| x == h).map_or("off", |(_, r)| r.as_str())
    }
}

pub struct KitCall {
    kit: PathBuf,
    python: String,
    ssh: String,
    hub_cfg: serde_json::Map<String, Value>,
    pub hub_local: bool,
    /// 中枢叫什么（本机是中枢时就是本机名）
    pub hub: String,
    live_hosts: serde_json::Map<String, Value>,
    hosts: Mutex<(Option<Instant>, Hosts)>,
}

/// 远端的出错（原版的 RuntimeError）或者机器没接入（原版的 ValueError）
#[derive(Debug, Clone)]
pub enum CallErr {
    Runtime(String),
    Value(String),
}

impl CallErr {
    pub fn text(&self) -> String {
        match self {
            CallErr::Runtime(s) | CallErr::Value(s) => s.clone(),
        }
    }
}

pub fn b64url(b: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut o = String::new();
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..=c.len() {
            o.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    o
}

/// live.py 的 b64(args)：json.dumps(list(args))（ensure_ascii 默认是真）再 base64
pub fn b64_args(args: &[String]) -> String {
    b64url(py::py_json_ascii(&json!(args)).as_bytes())
}

/// shlex.quote
pub fn shquote(s: &str) -> String {
    if s.is_empty() {
        return "''".into();
    }
    if s.bytes().all(|b| b.is_ascii_alphanumeric() || b"@%+=:,./-_".contains(&b)) {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}

/// ^(local|ssh|hub|via-hub|off|ssh:[\w.@:-]+)$
fn route_ok(r: &str) -> bool {
    ["local", "ssh", "hub", "via-hub", "off"].contains(&r)
        || r.strip_prefix("ssh:").is_some_and(|t| !t.is_empty() && t.chars().all(|c| c.is_alphanumeric() || "_.@:-".contains(c)))
}

/// live.py 的 text(b)：远端的报错，Windows 的 cmd 输出是 GBK（不是 UTF-8 的交给调用方去解）
pub fn utf8(b: &[u8]) -> Option<String> {
    std::str::from_utf8(b).ok().map(str::to_string)
}

impl KitCall {
    pub fn new(cfg: &Config, kit: PathBuf, python: &str, machine: &str) -> KitCall {
        let hub_cfg = cfg.hub();
        let hub_local = crate::config::truthy(hub_cfg.get("local"));
        let hub = if hub_local { machine.to_string() } else { hub_cfg.get("name").map_or("ubuntu".into(), py_str) };
        let live_hosts = match cfg.get("live_hosts") {
            Some(Value::Object(m)) => m.clone(),
            _ => Default::default(),
        };
        KitCall { kit, python: python.to_string(), ssh: cfg.str("ssh").unwrap_or("ssh").to_string(), hub_cfg, hub_local, hub, live_hosts, hosts: Mutex::new((None, Hosts::default())) }
    }

    /// 到中枢的 ssh（和 /api/status 同一套钥匙设置）
    fn hub_ssh(&self) -> Vec<String> {
        let mut cmd: Vec<String> = vec![self.ssh.clone()];
        cmd.extend(SSH_OPTS.iter().map(|s| s.to_string()));
        cmd.extend(["-o".into(), "StrictHostKeyChecking=accept-new".into()]);
        let opt = |k: &str| self.hub_cfg.get(k).filter(|v| crate::config::truthy(Some(v))).map(|v| expanduser(&py_str(v)).to_string_lossy().into_owned());
        if let Some(f) = opt("ssh_config") {
            cmd.extend(["-F".into(), f]);
        }
        if let Some(f) = opt("identity") {
            cmd.extend(["-i".into(), f]);
        }
        if let Some(f) = opt("known_hosts") {
            cmd.extend(["-o".into(), format!("UserKnownHostsFile={f}")]);
        }
        cmd.push(self.hub_cfg.get("ssh_target").map_or("ubuntu".into(), py_str));
        cmd
    }

    /// load_hosts：读 kitenv.conf（本机没有 agent-kit 时去中枢读一份），算每台怎么到
    fn load(&self) -> Hosts {
        let path = self.kit.join("net/kitenv.conf");
        let mut err = None;
        let raw = match std::fs::read(&path) {
            Ok(b) => Some(String::from_utf8_lossy(&b).replace("\r\n", "\n").replace('\r', "\n")),
            Err(e) => {
                let mut raw = None;
                if !self.hub_local {
                    let kit = self.hub_cfg.get("kit").map_or("~/work/agent-kit".into(), py_str);
                    let argv = [self.hub_ssh(), vec![format!("cat {kit}/net/kitenv.conf")]].concat();
                    let mut cmd = std::process::Command::new(&argv[0]);
                    cmd.args(&argv[1..]);
                    if let Some((true, out, _)) = run(cmd, 20) {
                        raw = Some(String::from_utf8_lossy(&out).into_owned());
                    }
                }
                if raw.is_none() {
                    err = Some(format!("读不到 agent-kit 的 net/kitenv.conf：{}", py::os_fail(&e, &path).text()));
                }
                raw
            }
        };
        let mut cmds: Vec<(String, String)> = Vec::new();
        for line in py::splitlines(raw.as_deref().unwrap_or("")) {
            if py::strip(line).is_empty() || line.starts_with('#') || !line.contains('\t') {
                continue;
            }
            let (h, c) = line.trim_end_matches('\r').split_once('\t').unwrap();
            if c.ends_with("kit-env") {
                let h = py::strip(h).to_string();
                match cmds.iter_mut().find(|(x, _)| *x == h) {
                    Some(x) => x.1 = c.to_string(),
                    None => cmds.push((h, c.to_string())),
                }
            }
        }
        let routes = cmds.iter().map(|(h, _)| {
            let dflt = if *h == self.hub && self.hub_local { "local" } else if *h == self.hub { "hub" } else if self.hub_local { "ssh" } else { "via-hub" };
            let r = self.live_hosts.get(h).filter(|v| crate::config::truthy(Some(v))).map_or(dflt.to_string(), py_str);
            (h.clone(), if route_ok(&r) { r } else { "off".into() })
        }).collect();
        Hosts { cmds, routes, error: err }
    }

    /// 机器清单：没读过、或者读过 5 分钟了就重读（原版实时页的管理线程每 5 分钟重读一次）
    pub fn hosts(&self) -> Hosts {
        let mut g = self.hosts.lock().unwrap();
        if g.0.is_none_or(|t| t.elapsed() > Duration::from_secs(300)) || g.1.cmds.is_empty() {
            *g = (Some(Instant::now()), self.load());
        }
        g.1.clone()
    }

    pub(crate) fn invalidate_hosts(&self) {
        self.hosts.lock().unwrap().0 = None;
    }

    fn tool_cmd(h: &Hosts, host: &str, tool: &str) -> Result<String, CallErr> {
        let c = h.cmds.iter().find(|(x, _)| x == host).map(|(_, c)| c.as_str()).ok_or_else(|| CallErr::Value(format!("net/kitenv.conf 里没有 {host}")))?;
        Ok(format!("{}{tool}", &c[..c.len() - "kit-env".len()]))
    }

    /// argv：在 host 上运行 agent-kit 某个工具的完整命令
    pub fn argv(&self, host: &str, tool: &str, args: &[String]) -> Result<Vec<String>, CallErr> {
        let h = self.hosts();
        let route = h.route(host).to_string();
        if route == "off" {
            return Err(CallErr::Value(format!("{host} 没有接入（live_hosts 里是 off，或 kitenv.conf 里没有）")));
        }
        let local = |t: &str, a: &[String]| [vec![self.python.clone(), self.kit.join("bin").join(t).to_string_lossy().into_owned()], a.to_vec()].concat();
        if route == "local" {
            return Ok(local(tool, args));
        }
        let mut args = args.to_vec();
        if tool == "kit-job" {
            let on = [vec!["--on".to_string(), host.to_string()], args.clone()].concat();
            if route == "ssh" {
                return Ok(local("kit-job", &on));
            }
            if route == "via-hub" {
                return Ok([self.hub_ssh(), vec![format!("{} --argv64 {}", Self::tool_cmd(&h, &self.hub, "kit-job")?, b64_args(&on))]].concat());
            }
            args = vec!["--argv64".into(), b64_args(&args)];
        } else if tool == "kit-cron" {
            args = args.iter().map(|arg| shquote(arg)).collect();
        }
        let cmd = [vec![Self::tool_cmd(&h, host, tool)?], args].concat().join(" ");
        if route == "hub" {
            return Ok([self.hub_ssh(), vec![cmd]].concat());
        }
        if route == "via-hub" {
            let inner = [vec!["ssh".to_string()], SSH_OPTS.iter().map(|s| s.to_string()).collect(), vec![shquote(host), shquote(&cmd)]].concat().join(" ");
            return Ok([self.hub_ssh(), vec![inner]].concat());
        }
        let target = if route == "ssh" { host.to_string() } else { route[4..].to_string() };
        Ok([vec![self.ssh.clone()], SSH_OPTS.iter().map(|s| s.to_string()).collect(), vec![target, cmd]].concat())
    }

    /// call：跑一次，回最后一行的 JSON；失败回远端的报错（原版 RuntimeError）。不是 UTF-8 的报错由 decode 去解（GBK）。
    pub fn call(&self, host: &str, tool: &str, args: &[String], timeout: u64, decode: &dyn Fn(&[u8]) -> String) -> Result<Value, CallErr> {
        let argv = self.argv(host, tool, args)?;
        let mut cmd = std::process::Command::new(&argv[0]);
        cmd.args(&argv[1..]);
        let Some((_, out, err)) = run_full(cmd, timeout).map_err(|e| CallErr::Runtime(format!("{host}：{e}")))? else {
            return Err(CallErr::Runtime(format!("{host}：{timeout} 秒内没有返回")));
        };
        let text = String::from_utf8_lossy(&out.1).into_owned();
        let text = py::strip(&text);
        if !text.is_empty() {
            if let Some(last) = py::splitlines(text).last() {
                if let Ok(v) = serde_json::from_str::<Value>(last) {
                    return Ok(v);
                }
            }
        }
        let e = utf8(&err).unwrap_or_else(|| decode(&err));
        let e = py::strip(&e);
        let msg = if e.is_empty() { text.to_string() } else { e.to_string() };
        let n = msg.chars().count();
        let tail: String = msg.chars().skip(n.saturating_sub(300)).collect();
        Err(CallErr::Runtime(format!("{host}：{}", if tail.is_empty() { format!("退出码 {}", out.0) } else { tail })))
    }

    /// 在中枢（ubuntu）或本机直接运行原生 CLI（如 tailscale），不经 Python 薄壳；失败或超时回 CallErr
    pub(crate) fn run_hub_cli(
        &self,
        remote_prog: &str,
        local_candidates: &[&str],
        args: &[String],
        timeout: u64,
        decode: &dyn Fn(&[u8]) -> String,
    ) -> Result<(bool, i32, String), CallErr> {
        let cmd = if self.hub_local {
            let exe = find_exe(local_candidates).ok_or_else(|| CallErr::Value(format!("本机没有安装 {remote_prog}")))?;
            let mut c = std::process::Command::new(exe);
            c.args(args);
            #[cfg(target_os = "macos")]
            c.env("SHLVL", std::env::var("SHLVL").unwrap_or_else(|_| "1".into()));
            c
        } else {
            let remote_cmd = std::iter::once(shquote(remote_prog))
                .chain(args.iter().map(|a| shquote(a)))
                .collect::<Vec<_>>()
                .join(" ");
            let argv = [self.hub_ssh(), vec![remote_cmd]].concat();
            let mut c = std::process::Command::new(&argv[0]);
            c.args(&argv[1..]);
            c
        };
        let Some((ok, (code, stdout), stderr)) = run_full(cmd, timeout).map_err(|e| CallErr::Runtime(format!("{}：{e}", self.hub)))? else {
            return Err(CallErr::Runtime(format!("{}：{timeout} 秒内没有返回", self.hub)));
        };
        let out_s = utf8(&stdout).unwrap_or_else(|| decode(&stdout));
        let err_s = utf8(&stderr).unwrap_or_else(|| decode(&stderr));
        let combined = match (out_s.trim().is_empty(), err_s.trim().is_empty()) {
            (false, false) => format!("{}\n{}", out_s.trim_end(), err_s.trim_end()),
            (false, true) => out_s,
            (true, false) => err_s,
            (true, true) => String::new(),
        };
        Ok((ok, code, combined))
    }
}

fn find_exe(candidates: &[&str]) -> Option<PathBuf> {
    for c in candidates {
        let p = std::path::Path::new(c);
        if p.components().count() > 1 {
            if p.is_file() {
                return Some(p.to_path_buf());
            }
            continue;
        }
        if let Some(paths) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&paths) {
                let full = dir.join(c);
                if full.is_file() {
                    return Some(full);
                }
            }
        }
    }
    None
}

/// 跑外部命令、最多等 secs 秒：回 (成功了没有, 标准输出, 标准错误)；超时 None
fn run(cmd: std::process::Command, secs: u64) -> Option<(bool, Vec<u8>, Vec<u8>)> {
    run_full(cmd, secs).ok().flatten().map(|(ok, out, err)| (ok, out.1, err))
}

type Out = (bool, (i32, Vec<u8>), Vec<u8>);

/// 起不来回 Err（原版那里是没接住的 OSError；这里当远端的出错回，ADR-037）
fn run_full(mut cmd: std::process::Command, secs: u64) -> Result<Option<Out>, String> {
    Ok(crate::proc::run(&mut cmd, secs)?.map(|d| (d.status.success(), (d.status.code().unwrap_or(-1), d.out), d.err)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn b64_and_quote() {
        assert_eq!(b64url(b"[\"a\"]"), "WyJhIl0");
        assert_eq!(b64url(b"ab"), "YWI");
        assert_eq!(b64_args(&["select".into(), "AI 组".into()]), b64url("[\"select\", \"AI \\u7ec4\"]".as_bytes()));
        assert_eq!(shquote("a b"), "'a b'");
        assert_eq!(shquote("it's"), "'it'\"'\"'s'");
        assert_eq!(shquote("host-1.x"), "host-1.x");
        assert!(route_ok("ssh:u@h:22") && !route_ok("ssh:") && !route_ok("tcp"));
    }
}
