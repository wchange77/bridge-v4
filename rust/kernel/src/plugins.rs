//! 内核自己接的路由：core（health、whoami、ui、登录、登出、插件开关）、status（/api/status）和数据面（阶段 4，data.rs）。
//! 每个 JSON 回应都过一次过滤（server.py 的 send_json → vis），过滤结果按「名单版本」缓存；
//! /api/status 的另按「数据版本、身份、lite / part、上线告警」缓存——命中时不碰子进程。

use axum::body::Body;
use bytes::Bytes;
use http::{HeaderMap, Response};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use crate::filter::Stamp;
use crate::gate::{Auth, Login};
use crate::web::{self, Rendered};
use crate::Kernel;

pub struct Req {
    pub ip: String,
    pub method: String,
    pub target: String,
    pub path: String,
    pub query: String,
    pub headers: HeaderMap,
    pub(crate) members: Option<crate::members::Access>,
}

impl Req {
    pub fn header(&self, k: &str) -> Option<&str> {
        self.headers.get(k).and_then(|v| v.to_str().ok())
    }
    pub fn cookie(&self) -> Option<&str> {
        self.header("cookie")
    }
}

/// urllib 的 parse_qs（不留空值）：键 → 值的列表。
pub fn parse_qs(q: &str) -> HashMap<String, Vec<String>> {
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    for part in q.split(['&', ';']) {
        if part.is_empty() {
            continue;
        }
        let (k, v) = part.split_once('=').unwrap_or((part, ""));
        if v.is_empty() {
            continue;
        }
        let dec = |s: &str| {
            let s = s.replace('+', " ");
            let b = s.as_bytes();
            let mut o = Vec::new();
            let mut i = 0;
            while i < b.len() {
                if b[i] == b'%' && i + 2 < b.len() {
                    if let Ok(x) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                        o.push(x);
                        i += 3;
                        continue;
                    }
                }
                o.push(b[i]);
                i += 1;
            }
            String::from_utf8_lossy(&o).into_owned()
        };
        out.entry(dec(k)).or_default().push(dec(v));
    }
    out
}

#[derive(Default)]
struct Gen {
    stamp: Stamp,
    who: HashMap<Option<String>, Option<String>>,
    wider: HashMap<Option<String>, bool>,
    vis: RenderCache<([u8; 32], Option<String>)>,
    status_version: u64,
    status: RenderCache<StatusKey>,
    fleet_version: u64,
    fleet: RenderCache<Option<String>>,
    decisions_version: (u64, u64),
    decisions: RenderCache<Option<String>>,
    dups_version: u64,
    dups: RenderCache<(Option<String>, bool)>,
    scrub: HashMap<String, String>,
}

type StatusKey = (Option<String>, bool, bool, String);

impl Gen {
    fn status_at(&mut self, version: u64) -> Option<&mut RenderCache<StatusKey>> {
        if version > self.status_version {
            self.status_version = version;
            self.status.clear();
        }
        (version == self.status_version).then_some(&mut self.status)
    }

    fn fleet_at(&mut self, version: u64) -> Option<&mut RenderCache<Option<String>>> {
        if version > self.fleet_version {
            self.fleet_version = version;
            self.fleet.clear();
        }
        (version == self.fleet_version).then_some(&mut self.fleet)
    }

    fn decisions_at(&mut self, version: (u64, u64)) -> Option<&mut RenderCache<Option<String>>> {
        if version.0 >= self.decisions_version.0 && version.1 >= self.decisions_version.1
            && version != self.decisions_version
        {
            self.decisions_version = version;
            self.decisions.clear();
        }
        (version == self.decisions_version).then_some(&mut self.decisions)
    }

    fn dups_at(&mut self, version: u64) -> Option<&mut RenderCache<(Option<String>, bool)>> {
        if version > self.dups_version {
            self.dups_version = version;
            self.dups.clear();
        }
        (version == self.dups_version).then_some(&mut self.dups)
    }
}

const RENDER_CACHE_BYTES: usize = 8 * 1024 * 1024;
const RENDER_CACHE_ENTRIES: usize = 256;

#[derive(Default)]
struct RenderCache<K> {
    items: HashMap<K, Arc<Rendered>>,
    bytes: usize,
}

impl<K: Eq + std::hash::Hash> RenderCache<K> {
    fn clear(&mut self) {
        self.items.clear();
        self.bytes = 0;
    }

    fn insert(&mut self, key: K, key_bytes: usize, value: Arc<Rendered>) {
        let bytes = key_bytes.saturating_add(value.cache_bytes());
        if bytes > RENDER_CACHE_BYTES || self.items.contains_key(&key) {
            return;
        }
        if self.items.len() >= RENDER_CACHE_ENTRIES || self.bytes + bytes > RENDER_CACHE_BYTES {
            self.clear();
        }
        self.items.insert(key, value);
        self.bytes += bytes;
    }
}

#[derive(Default)]
pub struct Caches {
    g: Mutex<Gen>,
    audit_last: Mutex<HashMap<(String, Option<String>, String, String), f64>>,
    pending_refresh: PendingRefreshes,
}

type RefreshKey = (&'static str, u64);
type PendingRefreshes = Arc<Mutex<HashSet<RefreshKey>>>;

struct RefreshTicket {
    pending: PendingRefreshes,
    key: RefreshKey,
}

impl RefreshTicket {
    fn start(pending: &PendingRefreshes, key: RefreshKey) -> Option<Self> {
        pending.lock().unwrap().insert(key).then(|| Self { pending: pending.clone(), key })
    }
}

impl Drop for RefreshTicket {
    fn drop(&mut self) {
        self.pending.lock().unwrap().remove(&self.key);
    }
}

impl Caches {
    fn fresh(&self, stamp: &Stamp) -> std::sync::MutexGuard<'_, Gen> {
        let mut g = self.g.lock().unwrap();
        if &g.stamp != stamp {
            *g = Gen { stamp: stamp.clone(), ..Default::default() };
        }
        g
    }
}

/// who = phone 的写接口里口令登录的手机能做的（server.py PHONE_PATHS）
const PHONE_OK: &str = "/api/cards/decide";

fn err(e: String) -> Response<Body> {
    let b = json!({"ok": false, "error": format!("输出过滤没就绪：{e}")}).to_string();
    Response::builder().status(503).header("content-type", "application/json; charset=utf-8").header("cache-control", "no-store")
        .header("content-length", b.len().to_string()).body(Body::from(b)).unwrap()
}

impl Kernel {
    pub(crate) fn refresh_read(
        self: &Arc<Self>,
        plugin: &'static str,
        refresh: impl FnOnce(Arc<Self>, tokio::runtime::Handle) + Send + 'static,
    ) {
        let Some(suite) = self.registry.suite(plugin).map(str::to_string) else { return };
        let Some(generation) = self.suites.generation(&suite) else { return };
        let Some(ticket) = RefreshTicket::start(&self.caches.pending_refresh, (plugin, generation)) else { return };
        let k = self.clone();
        let worker = k.clone();
        let rt = tokio::runtime::Handle::current();
        tokio::spawn(async move {
            let _ = k.suites.run_job(&suite, generation, plugin, move || {
                let _ticket = ticket;
                refresh(worker, rt);
            }).await;
        });
    }

    /// kitvis 的过滤主体。HTTP 权限角色不从 X-Agent 派生。
    pub async fn visibility_subject(&self, r: &Req) -> Result<Option<String>, String> {
        if self.gate.auth.valid(r.cookie()) {
            return Ok(Some("ops".into()));
        }
        let agent = r.header("x-agent").map(str::to_string);
        let stamp = self.filter.lists_stamp();
        let cached = self.caches.fresh(&stamp).who.get(&agent).cloned();
        if let Some(w) = cached {
            return Ok(w);
        }
        let v = self.filter.ask(&json!({"op": "who", "agent": agent})).await?;
        let w = v.get("who").and_then(Value::as_str).map(str::to_string);
        self.caches.fresh(&stamp).who.insert(agent, w.clone());
        Ok(w)
    }

    /// VIS_AUDIT.note：比未知身份看得多的请求记一行（同一组合 10 分钟一次），路径按未知身份打码。
    pub(crate) async fn audit(&self, r: &Req, who: &Option<String>) -> Result<(), String> {
        let stamp = self.filter.lists_stamp();
        let cached = self.caches.fresh(&stamp).wider.get(who).copied();
        let wider = match cached {
            Some(w) => w,
            None => {
                let v = self.filter.ask(&json!({"op": "wider", "who": who})).await?;
                let w = v.get("wider").and_then(Value::as_bool).unwrap_or(false);
                self.caches.fresh(&stamp).wider.insert(who.clone(), w);
                w
            }
        };
        if !wider {
            return Ok(());
        }
        let via = if self.gate.auth.valid(r.cookie()) { "cookie" } else { "header" }.to_string();
        let key = (r.ip.clone(), who.clone(), via.clone(), r.path.clone());
        let now = crate::sign::now_f64();
        {
            let mut last = self.caches.audit_last.lock().unwrap();
            if now - last.get(&key).copied().unwrap_or(0.0) < 600.0 {
                return Ok(());
            }
            last.insert(key, now);
        }
        let cached = self.caches.fresh(&stamp).scrub.get(&r.path).cloned();
        let scrubbed = match cached {
            Some(s) => s,
            None => {
                let v = self.filter.ask(&json!({"op": "scrub", "text": r.path})).await?;
                let s = v.get("text").and_then(Value::as_str).unwrap_or("").to_string();
                self.caches.fresh(&stamp).scrub.insert(r.path.clone(), s.clone());
                s
            }
        };
        let line = json!({"t": now as i64, "ip": r.ip, "who": who, "via": via, "path": scrubbed});
        let _ = std::fs::create_dir_all(&self.state);
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(self.state.join("visibility_audit.jsonl")) {
            let _ = writeln!(f, "{}", py_json(&line));
        }
        Ok(())
    }

    async fn vis_render(&self, text: String, who: &Option<String>) -> Result<Arc<Rendered>, String> {
        let v = self.filter.ask(&json!({"op": "vis", "obj": text, "who": who})).await?;
        Ok(Arc::new(Rendered::new(
            v["body"].as_str().unwrap_or("").to_string(),
            v["etag"].as_str().unwrap_or("").to_string(),
        )))
    }

    /// send_json：过滤（缓存）→ ETag / 304 / gzip。
    pub async fn send_json(&self, r: &Req, code: u16, obj: &Value, extra: &[(&str, String)]) -> Response<Body> {
        let who = match self.visibility_subject(r).await {
            Ok(w) => w,
            Err(e) => return err(e),
        };
        if let Err(e) = self.audit(r, &who).await {
            return err(e);
        }
        let stamp = self.filter.lists_stamp();
        use sha2::{Digest, Sha256};
        let text = obj.to_string();
        let key = (Sha256::digest(text.as_bytes()).into(), who.clone());
        let hit = self.caches.fresh(&stamp).vis.items.get(&key).cloned();
        let rendered = match hit {
            Some(x) => x,
            None => match self.vis_render(text, &who).await {
                Ok(x) => {
                    let mut g = self.caches.g.lock().unwrap();
                    if g.stamp == stamp {
                        let key_bytes = key.0.len() + key.1.as_ref().map_or(0, String::capacity);
                        g.vis.insert(key, key_bytes, x.clone());
                    }
                    x
                }
                Err(e) => return err(e),
            },
        };
        web::json(&r.method, &r.target, &r.headers, code, &rendered, extra, self.gzip_min)
    }

    /// GET /api/plugins：10 个套件、各自的插件和页面、开没开；页面清单给前端（core/shell.js、app.js 按它只出开着的页）。
    fn plugins_view(&self) -> Value {
        let mut on_plugins = Vec::new();
        let mut pages = Vec::new();
        let suites: Vec<Value> = self.suites.order().iter().enumerate().map(|(i, s)| {
            let on = self.suites.enabled(s);
            let list: Vec<Value> = self.registry.plugins.iter().filter(|p| &p.suite == s).map(|p| {
                if on {
                    on_plugins.push(json!(p.id));
                    pages.extend(p.pages.iter().map(|g| json!(g)));
                }
                json!({"id": p.id, "name": p.name, "pages": p.pages})
            }).collect();
            json!({"id": s, "on": on, "required": i == 0, "plugins": list})
        }).collect();
        json!({"ok": true, "suites": suites, "plugins": on_plugins, "pages": pages})
    }

    pub async fn handle_native(self: &Arc<Self>, spec: &crate::registry::RouteSpec, plugin: &str, r: Req, body: Body) -> Response<Body> {
        let handler = spec.handler.as_str();
        match (plugin, handler) {
            ("core", "plugins") => self.send_json(&r, 200, &self.plugins_view(), &[]).await,
            ("core", "health") => self.send_json(&r, 200, &json!({"ok": true, "version": self.status.app_version}), &[]).await,
            ("core", "pair_login") => self.pair_login(&r).await,
            ("core", "visibility_salt") => self.visibility_salt(&r).await,
            ("core", "shutdown") => self.shutdown_api(&r).await,
            ("core", "ui") => {
                let nav = crate::config::truthy(Some(self.cfg.get("nav_groups").unwrap_or(&Value::Bool(true))));
                self.send_json(&r, 200, &json!({"ok": true, "nav_groups": nav}), &[]).await
            }
            ("core", "whoami") => {
                let listed = self.gate.allow_all || self.gate.listed(&r.ip);
                let host = if r.ip == "127.0.0.1" || r.ip == "::1" { Some(self.gate.machine.clone()) } else { self.gate.name_of(&r.ip) };
                let owner = self.gate.auth.valid(r.cookie());
                let who = if owner { crate::auth::Who::Owner } else if self.gate.listed(&r.ip) {
                    crate::auth::Who::Member
                } else { crate::auth::Who::Public };
                let mut m = Map::new();
                m.insert("ok".into(), json!(true));
                m.insert("ip".into(), json!(r.ip));
                m.insert("host".into(), json!(host));
                m.insert("auth".into(), json!(if listed { "ip" } else { "cookie" }));
                m.insert("who".into(), json!(who.name()));
                m.insert("owner".into(), json!(owner));
                m.insert("can_unlock".into(), json!(self.gate.auth.on()));
                self.send_json(&r, 200, &Value::Object(m), &[]).await
            }
            ("status", "status") => self.status_api(r).await,
            ("status", "fleet") => self.fleet_api(r).await,
            _ if spec.cluster && spec.method == "POST" => match self.post_body(spec, &r, body).await {
                Ok(b) => self.cluster_post(handler, r, b).await,
                Err(resp) => resp,
            },
            _ if spec.cluster => self.cluster_get(handler, r).await,
            _ if spec.module.is_some() && spec.method == "POST" => match self.post_body(spec, &r, body).await {
                Ok(b) => self.module_post(handler, r, b).await,
                Err(resp) => resp,
            },
            _ if spec.module.is_some() => self.module_get(handler, r).await,
            _ if spec.method == "POST" => match self.post_body(spec, &r, body).await {
                Ok(b) => self.post(spec, r, b).await,
                Err(resp) => resp,
            },
            _ => self.data_get(handler, r).await,
        }
    }

    /// POST 一律先验请求头、大小和 JSON 对象，再按具体路由校验权限。
    async fn parse_post(&self, r: &Req, body: Body) -> Result<Map<String, Value>, Response<Body>> {
        if r.header("x-bridge") != Some("1") {
            return Err(self.send_json(r, 403, &json!({"ok": false, "error": "缺少 X-Bridge 请求头"}), &[]).await);
        }
        let n: u64 = match r.header("content-length").map(|v| v.trim().parse::<u64>()) {
            None => 0,
            Some(Ok(n)) => n,
            Some(Err(_)) => return Err(self.send_json(r, 400, &json!({"ok": false, "error": "Content-Length 不是数"}), &[]).await),
        };
        if n > 2 << 20 {
            return Err(self.send_json(r, 413, &json!({"ok": false, "error": "请求太大"}), &[]).await);
        }
        // 原版只读 Content-Length 声明的字节数。没有长度时按空对象处理。
        let raw = if n == 0 && !r.headers.contains_key("transfer-encoding") {
            Bytes::new()
        } else {
            match axum::body::to_bytes(body, n as usize).await {
                Ok(b) if n > 0 && b.len() == n as usize => b,
                _ => return Err(self.send_json(r, 400, &json!({"ok": false, "error": "请求体不是合法的 JSON"}), &[]).await),
            }
        };
        let parsed = match std::str::from_utf8(&raw) {
            Ok(t) => serde_json::from_str::<Value>(if t.is_empty() { "{}" } else { t }).map_err(|_| "请求体不是合法的 JSON".to_string()),   // rust/DIFFS.md 第 2 条
            Err(_) => Err("请求体不是合法的 JSON".to_string()),
        };
        match parsed {
            Ok(Value::Object(m)) => Ok(m),
            Ok(_) => Err(self.send_json(r, 400, &json!({"ok": false, "error": "请求体要是 JSON 对象"}), &[]).await),
            Err(e) => Err(self.send_json(r, 400, &json!({"ok": false, "error": e}), &[]).await),
        }
    }

    async fn post_body(&self, spec: &crate::registry::RouteSpec, r: &Req, body: Body) -> Result<Map<String, Value>, Response<Body>> {
        let body = self.parse_post(r, body).await?;
        let phone = spec.who == "phone" && r.path == PHONE_OK && self.cfg.truthy("cards_allow_login") && self.gate.auth.valid(r.cookie());   // 口令登录的手机（config 放开时）
        if matches!(spec.who.as_str(), "four" | "phone" | "member") && !self.gate.listed(&r.ip) && !phone {
            let deny = spec.deny.clone().unwrap_or_else(|| "只能在四台机器上操作".into());
            return Err(self.send_json(r, 403, &json!({"ok": false, "error": deny}), &[]).await);
        }
        if let Some(a) = &spec.audit {
            let mut line = json!({"t": crate::sign::now() as i64, "ip": r.ip, "path": r.path});
            if spec.audit_what.as_deref() == Some("memory") {
                let g = |k: &str| body.get(k).cloned().unwrap_or(Value::Null);
                let text = body.get("text").filter(|v| crate::config::truthy(Some(v))).map(crate::py::py_str).unwrap_or_default();
                for (k, v) in [("project", g("project")), ("caller", g("caller")), ("id", g("id")), ("chars", json!(text.chars().count()))] {
                    line[k] = v;
                }
            } else {
                line["body"] = Value::Object(body.clone());
            }
            let _ = std::fs::create_dir_all(&self.state);
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(self.state.join(a)) {
                let _ = writeln!(f, "{}", py_json(&line));
            }
        }
        Ok(body)
    }

    pub(crate) async fn unregistered(&self, r: Req, body: Body) -> Response<Body> {
        if r.method == "POST" {
            if let Err(response) = self.parse_post(&r, body).await { return response; }
        } else if r.method == "HEAD" {
            return web::error_page("HEAD", &r.target, 404, "File not found", "Nothing matches the given URI");
        } else if r.method != "GET" {
            return web::error_page(&r.method, &r.target, 501, &format!("Unsupported method ('{}')", r.method), "Server does not support this operation");
        }
        self.send_json(&r, 404, &json!({"ok": false, "error": "没有这个接口"}), &[]).await
    }

    /// 写接口：过了门（post_body）以后交给处理。
    async fn post(&self, spec: &crate::registry::RouteSpec, r: Req, body: Map<String, Value>) -> Response<Body> {
        match spec.handler.as_str() {
            "pair_new" => self.pair_new(&r).await,
            "plugins_set" => {
                let suite = body.get("suite").and_then(Value::as_str).unwrap_or("");
                let Some(on) = body.get("on").and_then(Value::as_bool) else {
                    return self.send_json(&r, 400, &json!({"ok": false, "error": "on 要是 true / false"}), &[]).await;
                };
                match self.suites.set(suite, on) {
                    Ok(()) => self.send_json(&r, 200, &self.plugins_view(), &[]).await,
                    Err(e) => self.send_json(&r, 400, &json!({"ok": false, "error": e}), &[]).await,
                }
            }
            "login" => {
                if !self.gate.auth.on() {
                    return self.send_json(&r, 400, &json!({"ok": false, "error": "这台舰桥没有设口令，只对白名单里的地址开放"}), &[]).await;
                }
                let pw = match body.get("password") {
                    None | Some(Value::Null) => String::new(),
                    Some(v) if !crate::config::truthy(Some(v)) => String::new(),
                    Some(v) => crate::config::py_str(v),
                };
                match self.gate.auth.login(&pw, &r.ip) {
                    Login::TooMany => self.send_json(&r, 429, &json!({"ok": false, "error": "口令错了太多次，5 分钟后再试"}), &[]).await,
                    Login::Wrong => self.send_json(&r, 401, &json!({"ok": false, "error": "口令不对"}), &[]).await,
                    Login::Ok(token) => self.send_json(&r, 200, &json!({"ok": true}), &[("set-cookie", Auth::cookie(&token, crate::gate::DAYS * 86400))]).await,
                }
            }
            "logout" => self.send_json(&r, 200, &json!({"ok": true}), &[("set-cookie", Auth::cookie("", 0))]).await,
            other => self.data_post(other, r, body).await,
        }
    }

    /// GET /api/fleet：按 StatusCache 快照版本号 + 名单版本 + 身份缓存预序列化字节，刷新立即失效。
    async fn fleet_api(&self, r: Req) -> Response<Body> {
        let snap = self.status.get(false).await;
        let who = match self.visibility_subject(&r).await {
            Ok(w) => w,
            Err(e) => return err(e),
        };
        if let Err(e) = self.audit(&r, &who).await {
            return err(e);
        }
        let stamp = self.filter.lists_stamp();
        let hit = self.caches.fresh(&stamp).fleet_at(snap.version)
            .and_then(|cache| cache.items.get(&who).cloned());
        let rendered = match hit {
            Some(x) => x,
            None => match self.vis_render(crate::fleet::view(&snap).to_string(), &who).await {
                Ok(x) => {
                    let mut g = self.caches.g.lock().unwrap();
                    if g.stamp == stamp && let Some(cache) = g.fleet_at(snap.version) {
                        let key_bytes = who.as_ref().map_or(0, String::capacity);
                        cache.insert(who, key_bytes, x.clone());
                    }
                    x
                }
                Err(e) => return err(e),
            },
        };
        web::json(&r.method, &r.target, &r.headers, 200, &rendered, &[], self.gzip_min)
    }

    /// GET /api/decisions：按决策文件版本 + 提交器状态版本 + 名单版本 + 身份缓存预序列化字节。
    pub(crate) async fn decisions_api(&self, r: Req) -> Response<Body> {
        let who = match self.visibility_subject(&r).await {
            Ok(w) => w,
            Err(e) => return err(e),
        };
        if let Err(e) = self.audit(&r, &who).await {
            return err(e);
        }
        let stamp = self.filter.lists_stamp();
        let ver = (self.data.decisions_version(), self.committer.state_version());
        let hit = self.caches.fresh(&stamp).decisions_at(ver)
            .and_then(|cache| cache.items.get(&who).cloned());
        let rendered = match hit {
            Some(x) => x,
            None => {
                let (cver, commit) = self.committer.state_with_version();
                let (dver, view) = self.data.decisions_view_versioned(commit);
                match self.vis_render(view.to_string(), &who).await {
                    Ok(x) => {
                        let mut g = self.caches.g.lock().unwrap();
                        if g.stamp == stamp && let Some(cache) = g.decisions_at((dver, cver)) {
                            let key_bytes = who.as_ref().map_or(0, String::capacity);
                            cache.insert(who, key_bytes, x.clone());
                        }
                        x
                    }
                    Err(e) => return err(e),
                }
            }
        };
        web::json(&r.method, &r.target, &r.headers, 200, &rendered, &[], self.gzip_min)
    }

    /// GET /api/dups：按 dups.tsv 版本 + full + 名单版本 + 身份缓存预序列化字节，避免每次克隆 600 组目录对并重序列化。
    pub(crate) async fn dups_api(&self, r: Req, full: bool) -> Response<Body> {
        let who = match self.visibility_subject(&r).await {
            Ok(w) => w,
            Err(e) => return err(e),
        };
        if let Err(e) = self.audit(&r, &who).await {
            return err(e);
        }
        let ver = match tokio::task::block_in_place(|| self.data.dups_cached_version()) {
            Ok(v) => v,
            Err(f) => return self.reply(&r, Err(f), crate::data::Errs::Data).await,
        };
        let stamp = self.filter.lists_stamp();
        let key = (who.clone(), full);
        let hit = ver.and_then(|v| {
            self.caches.fresh(&stamp).dups_at(v).and_then(|cache| cache.items.get(&key).cloned())
        });
        let rendered = match hit {
            Some(x) => x,
            None => {
                let (ver, view) = match tokio::task::block_in_place(|| self.data.dups_cached(full)) {
                    Ok(pair) => pair,
                    Err(f) => return self.reply(&r, Err(f), crate::data::Errs::Data).await,
                };
                match self.vis_render(view.to_string(), &who).await {
                    Ok(x) => {
                        let mut g = self.caches.g.lock().unwrap();
                        if g.stamp == stamp && let Some(cache) = g.dups_at(ver) {
                            let key_bytes = key.0.as_ref().map_or(0, String::capacity);
                            cache.insert(key, key_bytes, x.clone());
                        }
                        x
                    }
                    Err(e) => return err(e),
                }
            }
        };
        web::json(&r.method, &r.target, &r.headers, 200, &rendered, &[], self.gzip_min)
    }

    /// server.py get_status：状态缓存（内核里）→ 受限项目去掉 → 上线告警 → 匿名汇总 → part / lite → 过滤。整条按缓存键缓存。
    async fn status_api(&self, r: Req) -> Response<Body> {
        let q = parse_qs(&r.query);
        let force = q.contains_key("force");
        let lite = q.contains_key("lite");
        let part = q.get("part").is_some_and(|v| v.len() == 1 && v[0] == "decisions");
        let snap = self.status.get(force).await;
        let who = match self.visibility_subject(&r).await {
            Ok(w) => w,
            Err(e) => return err(e),
        };
        if let Err(e) = self.audit(&r, &who).await {
            return err(e);
        }
        let alerts = deploy_alerts();
        let deploy = if alerts.is_empty() { String::new() } else { serde_json::to_string(&alerts).unwrap() };
        let stamp = self.filter.lists_stamp();
        let key = (who.clone(), lite, part && snap.data.is_some(), deploy);
        let hit = self.caches.fresh(&stamp).status_at(snap.version)
            .and_then(|cache| cache.items.get(&key).cloned());
        let rendered = match hit {
            Some(x) => x,
            None => {
                let meta = json!({"ok": snap.error.is_none(), "error": snap.error, "fetched_at": snap.fetched_at, "took": snap.took, "app_version": self.status.app_version});
                let mut req = json!({"op": "status", "ver": snap.version, "data": Value::Null, "meta": meta, "who": who, "lite": lite, "part": part, "deploy": Value::Array(alerts)});
                let mut v = self.filter.ask(&req).await;
                if v.as_ref().is_ok_and(|v| v.get("need_data").is_some()) {
                    req["data"] = json!(snap.raw.as_deref().map(|s| s.as_str()));
                    req["full"] = json!(true);
                    v = self.filter.ask(&req).await;
                }
                match v {
                    Ok(v) if v.get("body").is_none() => return err("过滤子进程没回正文".into()),
                    Ok(v) => {
                        let x = Arc::new(Rendered::new(v["body"].as_str().unwrap_or("").to_string(), v["etag"].as_str().unwrap_or("").to_string()));
                        let mut g = self.caches.g.lock().unwrap();
                        if g.stamp == stamp && let Some(cache) = g.status_at(snap.version) {
                            let key_bytes = key.3.capacity() + key.0.as_ref().map_or(0, String::capacity);
                            cache.insert(key, key_bytes, x.clone());
                        }
                        x
                    }
                    Err(e) => return err(e),
                }
            }
        };
        web::json(&r.method, &r.target, &r.headers, 200, &rendered, &[], self.gzip_min)
    }
}

/// server.py deploy_alerts：tools/update.sh 退回过 / 没法复验时补的告警（读 ~/apps/bridge-update.rollback、.unverified）。
fn deploy_alerts() -> Vec<Value> {
    let mut out = Vec::new();
    for (name, level) in [("~/apps/bridge-update.rollback", "crit"), ("~/apps/bridge-update.unverified", "warn")] {
        let Ok(text) = std::fs::read_to_string(crate::config::expanduser(name)) else { continue };
        let Ok(Value::Object(r)) = serde_json::from_str::<Value>(&text) else { continue };
        let f = |k: &str, n: usize| r.get(k).map(crate::config::py_str).unwrap_or_default().chars().take(n).collect::<String>();
        let (bad, good, state, why) = (f("bad", 12), f("good", 12), f("state", 60), f("why", 300));
        if !(7..=12).contains(&bad.len()) || !bad.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
            continue;
        }
        let short = |s: &str| s.chars().take(7).collect::<String>();
        let why_p = if why.is_empty() { String::new() } else { format!("{why}。") };
        if level == "crit" {
            out.push(json!({"level": "crit", "kind": "deploy", "where": "ubuntu · 舰桥", "key": format!("deploy|{bad}"),
                "title": format!("上线后复验没过：{} {} {}", short(&bad), state, short(&good)),
                "detail": format!("{why_p}修好推新提交会再上线；过程看 ubuntu ~/apps/bridge-update.log")}));
        } else {
            out.push(json!({"level": "warn", "kind": "deploy", "where": "ubuntu · 舰桥", "key": format!("deploy-unverified|{bad}"),
                "title": format!("上线后没法复验：{} 照常上线了", short(&bad)),
                "detail": format!("{why_p}这次上线的关没起作用；把验证环境修好（多半是 Node 或浏览器），下次复验通过就消失")}));
        }
    }
    out
}

pub use crate::py::py_json;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_responses_are_bounded_by_bytes() {
        let mut cache = RenderCache::default();
        for key in 0..10 {
            let body = "x".repeat(2 * 1024 * 1024);
            cache.insert(key, body.len(), Arc::new(Rendered::new(body, String::new())));
        }
        assert_eq!(cache.items.len(), 1);
        assert!(cache.items.contains_key(&9));
        assert!(cache.bytes <= RENDER_CACHE_BYTES);
        cache.insert(10, RENDER_CACHE_BYTES, Arc::new(Rendered::new("large".into(), String::new())));
        assert!(!cache.items.contains_key(&10));
    }

    #[test]
    fn only_current_status_generation_can_retain_responses() {
        let mut g = Gen::default();
        let key = (None, true, false, String::new());
        let body = Arc::new(Rendered::new("status".into(), String::new()));
        g.status_at(12).unwrap().insert(key.clone(), 0, body.clone());
        assert!(g.status_at(12).unwrap().items.contains_key(&key));
        assert!(g.status_at(13).unwrap().items.is_empty());
        assert!(g.status_at(12).is_none());
        assert_eq!(Arc::strong_count(&body), 1);
    }

    #[test]
    fn pending_refresh_is_scoped_to_generation_and_released_on_drop() {
        let pending = PendingRefreshes::default();
        let first = RefreshTicket::start(&pending, ("proxy", 1)).unwrap();
        assert!(RefreshTicket::start(&pending, ("proxy", 1)).is_none());
        let second = RefreshTicket::start(&pending, ("proxy", 2)).unwrap();
        drop(first);
        assert!(RefreshTicket::start(&pending, ("proxy", 1)).is_some());
        assert!(RefreshTicket::start(&pending, ("proxy", 2)).is_none());
        drop(second);
        assert!(pending.lock().unwrap().is_empty());
    }

    #[test]
    fn filtered_responses_do_not_cross_identity_or_policy_stamp() {
        let cache = Caches::default();
        let policy_v1 = vec![Some((1, 2, 3))];
        let policy_v2 = vec![Some((2, 2, 3))];
        let ops = ([42; 32], Some("ops".into()));
        let anonymous = ([42; 32], None);
        let body = Arc::new(Rendered::new("ops response".into(), String::new()));
        cache.fresh(&policy_v1).vis.insert(ops.clone(), 32, body);
        assert!(!cache.fresh(&policy_v1).vis.items.contains_key(&anonymous));
        assert!(!cache.fresh(&policy_v2).vis.items.contains_key(&ops));
    }

    #[test]
    fn fleet_decisions_and_dups_caches_hit_exact_bytes_and_invalidate_on_version_or_stamp() {
        let cache = Caches::default();
        let stamp_v1 = vec![Some((1, 2, 3))];
        let stamp_v2 = vec![Some((2, 2, 3))];
        let ops = Some("ops".to_string());

        let fleet_v1 = Arc::new(Rendered::new(r#"{"ok":true,"devices":[{"name":"hub"}]}"#.into(), r#"W/"abc""#.into()));
        cache.fresh(&stamp_v1).fleet_at(5).unwrap().insert(ops.clone(), 3, fleet_v1.clone());
        let hit = cache.fresh(&stamp_v1).fleet_at(5).unwrap().items.get(&ops).cloned().unwrap();
        assert!(Arc::ptr_eq(&hit, &fleet_v1));
        assert_eq!(hit.body, fleet_v1.body);
        // Snapshot version bump immediately invalidates fleet cache and rejects stale generation.
        assert!(cache.fresh(&stamp_v1).fleet_at(6).unwrap().items.is_empty());
        assert!(cache.fresh(&stamp_v1).fleet_at(5).is_none());
        let fleet_v2 = Arc::new(Rendered::new(r#"{"ok":true,"devices":[{"name":"hub"},{"name":"mac"}]}"#.into(), r#"W/"def""#.into()));
        cache.fresh(&stamp_v1).fleet_at(6).unwrap().insert(ops.clone(), 3, fleet_v2.clone());
        assert_eq!(cache.fresh(&stamp_v1).fleet_at(6).unwrap().items.get(&ops).unwrap().body, fleet_v2.body);

        // Decisions cache invalidates when either file version or committer state version advances.
        let dec_v1 = Arc::new(Rendered::new(r#"{"ok":true,"decisions":{"projects":{}}}"#.into(), r#"W/"d1""#.into()));
        cache.fresh(&stamp_v1).decisions_at((2, 1)).unwrap().insert(ops.clone(), 3, dec_v1.clone());
        assert!(Arc::ptr_eq(cache.fresh(&stamp_v1).decisions_at((2, 1)).unwrap().items.get(&ops).unwrap(), &dec_v1));
        assert!(cache.fresh(&stamp_v1).decisions_at((1, 1)).is_none());
        assert!(cache.fresh(&stamp_v1).decisions_at((2, 2)).unwrap().items.is_empty());
        assert!(cache.fresh(&stamp_v1).decisions_at((2, 1)).is_none());
        assert!(cache.fresh(&stamp_v1).decisions_at((3, 2)).unwrap().items.is_empty());

        // Dups cache separates slim vs full and invalidates on version bump or policy stamp change.
        let slim = Arc::new(Rendered::new(r#"{"ok":true,"pairs":[]}"#.into(), r#"W/"s1""#.into()));
        let full = Arc::new(Rendered::new(r#"{"ok":true,"pairs":[],"full":true}"#.into(), r#"W/"f1""#.into()));
        cache.fresh(&stamp_v1).dups_at(1).unwrap().insert((ops.clone(), false), 3, slim.clone());
        cache.fresh(&stamp_v1).dups_at(1).unwrap().insert((ops.clone(), true), 3, full.clone());
        assert!(Arc::ptr_eq(cache.fresh(&stamp_v1).dups_at(1).unwrap().items.get(&(ops.clone(), false)).unwrap(), &slim));
        assert!(Arc::ptr_eq(cache.fresh(&stamp_v1).dups_at(1).unwrap().items.get(&(ops.clone(), true)).unwrap(), &full));
        assert!(cache.fresh(&stamp_v1).dups_at(2).unwrap().items.is_empty());
        // Policy stamp change clears everything including latest fleet generation.
        assert!(cache.fresh(&stamp_v2).fleet_at(6).unwrap().items.is_empty());
    }
}
