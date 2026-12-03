//! 状态缓存（计划 4.1「状态缓存」、ADR-024：主人是内核，原版经 `/_kernel/status` 来要）。
//!
//! 取数据和 `server.py` 的 `StatusCache` 一样：中枢在本机就跑 `kit-status`，不在就 ssh 过去跑；90 秒超时；
//! 失败时留着上一份数据、记下错误。和原版不一样的地方（rust/DIFFS.md 第 6 条，用户确认过）：
//!   - 没带 force、数据过期了：先回手上那份，后台刷新，请求不排队；
//!   - 带 force：等到一次在这个请求之后才开始的刷新做完（并发的 force 请求共用同一次）；
//!   - 还没有任何数据（刚启动、上次失败）：等；
//!   - `fetched_at` 始终是数据真正取到的时间；`peek` 只看手上那份，不触发刷新（原版的 `CACHE.data`）。

use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Mutex, RwLock};

use crate::config::{Config, expanduser};
use crate::sign::now_f64;

#[derive(Clone)]
pub struct Snapshot {
    /// kit-status 原样的输出（是合法 JSON 才留）；转给原版、交给过滤子进程都直接用它，数字和键序和原版一个字不差
    pub raw: Option<Arc<String>>,
    pub data: Option<Arc<Value>>,
    pub fetched_at: f64,
    pub error: Option<String>,
    pub took: Option<f64>,
    /// 每做完一次刷新（成没成都算）加一：过滤结果的缓存按它失效
    pub version: u64,
    /// 最近一次做完的刷新是什么时候开始的
    pub started: f64,
}

pub struct StatusCache {
    cmd: Vec<String>,
    ttl: f64,
    snap: RwLock<Snapshot>,
    run: Mutex<()>,
    bg: std::sync::atomic::AtomicBool,
    pub app_version: String,
}

impl StatusCache {
    pub fn new(cfg: &Config, python: &str, app_version: String) -> StatusCache {
        let hub = cfg.hub();
        let kit = hub.get("kit").and_then(Value::as_str).unwrap_or("~/work/agent-kit").to_string();
        let cmd = if crate::config::truthy(hub.get("local")) {
            vec![python.to_string(), expanduser(&format!("{kit}/bin/kit-status")).display().to_string()]
        } else {
            let mut c = vec![cfg.str("ssh").unwrap_or("ssh").to_string(), "-o".into(), "BatchMode=yes".into(), "-o".into(), "ConnectTimeout=8".into(),
                             "-o".into(), "StrictHostKeyChecking=accept-new".into()];
            if let Some(f) = hub.get("ssh_config").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                c.extend(["-F".into(), expanduser(f).display().to_string()]);
            }
            if let Some(f) = hub.get("identity").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                c.extend(["-i".into(), expanduser(f).display().to_string()]);
            }
            if let Some(f) = hub.get("known_hosts").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                c.extend(["-o".into(), format!("UserKnownHostsFile={}", expanduser(f).display())]);
            }
            c.push(hub.get("ssh_target").and_then(Value::as_str).unwrap_or("ubuntu").to_string());
            c.push(format!("python3 {kit}/bin/kit-status"));
            c
        };
        let ttl = cfg.get("cache_seconds").and_then(Value::as_f64).unwrap_or(30.0);
        StatusCache {
            cmd, ttl, app_version,
            snap: RwLock::new(Snapshot { raw: None, data: None, fetched_at: 0.0, error: None, took: None, version: 0, started: 0.0 }),
            run: Mutex::new(()),
            bg: std::sync::atomic::AtomicBool::new(false),
        }
    }

    pub async fn peek(&self) -> Snapshot {
        self.snap.read().await.clone()
    }

    pub async fn get(self: &Arc<Self>, force: bool) -> Snapshot {
        let asked = now_f64();
        if force {
            return self.refresh_after(asked).await;
        }
        let s = self.peek().await;
        if s.data.is_none() {
            return self.refresh_after(s.started + 1e-6).await;   // 还没有数据：等一次在上次之后开始的刷新（正在跑的那次也算）
        }
        if asked - s.fetched_at > self.ttl && !self.bg.swap(true, std::sync::atomic::Ordering::SeqCst) {
            let me = self.clone();
            tokio::spawn(async move {
                me.refresh_after(now_f64()).await;
                me.bg.store(false, std::sync::atomic::Ordering::SeqCst);
            });
        }
        s
    }

    /// 等到一次在 `after` 之后开始的刷新做完；没有就自己跑一次（同一时间只跑一个）。
    async fn refresh_after(&self, after: f64) -> Snapshot {
        let _g = self.run.lock().await;
        {
            let s = self.snap.read().await;
            if s.version > 0 && s.started >= after {
                return s.clone();
            }
        }
        let t0 = now_f64();
        let out = tokio::time::timeout(Duration::from_secs(90), tokio::process::Command::new(&self.cmd[0]).args(&self.cmd[1..])
            .stdin(std::process::Stdio::null()).kill_on_drop(true).output()).await;
        let mut s = self.snap.write().await;
        match out {
            Err(_) => s.error = Some("中枢 90 秒内没有返回".into()),
            Ok(Err(e)) => s.error = Some(e.to_string()),
            Ok(Ok(o)) if !o.status.success() => {
                let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
                let err = if err.is_empty() { format!("退出码 {}", o.status.code().unwrap_or(-1)) } else { err };
                let n = err.chars().count();
                s.error = Some(err.chars().skip(n.saturating_sub(400)).collect());
            }
            Ok(Ok(o)) => match String::from_utf8(o.stdout).map_err(|e| e.to_string()).and_then(|t| serde_json::from_str::<Value>(&t).map(|v| (t, v)).map_err(|e| e.to_string())) {
                Ok((text, v)) => {
                    s.raw = Some(Arc::new(text.trim().to_string()));
                    s.data = Some(Arc::new(v));
                    s.error = None;
                    s.fetched_at = now_f64();
                }
                Err(e) => s.error = Some(format!("kit-status 的输出不是 JSON：{e}")),
            },
        }
        s.took = Some(((now_f64() - t0) * 100.0).round() / 100.0);
        s.version += 1;
        s.started = t0;
        s.clone()
    }

    /// 原版的 `StatusCache.get` 回的那个形状：`{"ok","error","data","fetched_at","took","app_version"}`；data 照 kit-status 原文拼进去。
    pub fn shape(&self, s: &Snapshot) -> String {
        let data = s.raw.as_deref().map_or("null", |r| r.as_str());
        format!("{{\"ok\": {}, \"error\": {}, \"data\": {}, \"fetched_at\": {}, \"took\": {}, \"app_version\": {}}}",
                if s.error.is_none() { "true" } else { "false" },
                s.error.as_ref().map_or("null".into(), |e| serde_json::to_string(e).unwrap()),
                data, py_float(s.fetched_at), s.took.map_or("null".into(), py_float), serde_json::to_string(&self.app_version).unwrap())
    }
}

/// Python `json.dumps` 写浮点数的样子（`0.0`、`1795.12`）。
pub fn py_float(x: f64) -> String {
    if x.fract() == 0.0 && x.abs() < 1e16 { format!("{x:.1}") } else { format!("{x}") }
}
