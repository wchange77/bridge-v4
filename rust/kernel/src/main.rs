//! 舰桥的 Rust 内核（计划第 4.1 节、阶段 1）。
//!
//! 接管端口；内核自己接的路由（插件清单里登记的）在这里答，其余转给 Python 原版（`server.py --behind-kernel`）。
//! 两种起法：
//!   bridge --app <舰桥目录> [--state <目录>] [--port N] [--python python3]   默认独立运行，需要模块回退时才起原版
//!   bridge --app <目录> --upstream 127.0.0.1:<端口> [--port N]              原版已经由别人起好（rust/front.py 搭测试环境用），签名密钥从环境变量 BRIDGE_KERNEL_KEY 来

mod cards;
mod auth;
mod cluster;
mod cluster_http;
mod committer;
mod config;
mod curate;
mod data;
mod files;
mod filter;
mod fleet;
mod gate;
mod git_gate;
mod http_client;
mod kitcall;
mod llm;
mod maintenance;
mod modules;
mod platform;
mod plugins;
mod proc;
mod pow;
mod proxy;
mod py;
mod pyup;
mod records;
mod digest;
mod cron;
mod ask;
mod ask_data;
mod live;
mod nodes;
mod onboard;
mod ops;
mod members;
mod summary;
mod registry;
mod remote;
mod sign;
mod static_files;
mod status;
mod selftest;
mod suites;
mod usage;
mod vessel;
mod web;

use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, Request, State};
use axum::response::Response;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

pub struct Kernel {
    pub cfg: config::Config,
    pub up: Option<proxy::Upstream>,
    pub state: PathBuf,
    pub status: Arc<status::StatusCache>,
    pub gate: gate::Gate,
    pub(crate) pair_codes: maintenance::PairCodes,
    pub(crate) shutdown: tokio::sync::watch::Sender<bool>,
    pub filter: filter::Filter,
    pub caches: plugins::Caches,
    pub registry: registry::Registry,
    pub statics: static_files::Static,
    pub gzip_min: usize,
    pub suites: suites::Suites,
    pub committer: Arc<committer::Committer>,
    pub data: data::Data,
    pub remote: remote::Remote,
    pub files: files::Files,
    pub curate: curate::Curate,
    /// 原版起来了没有：没起来时除了 /_kernel/*，别的请求先等着（原版起来时薄壳就要问内核，所以内核先开门）
    pub ready: tokio::sync::watch::Receiver<bool>,
    /// 内核往原版要东西（/_py/*，阶段 6 整簇切换）
    pub py: Arc<pyup::PyUp>,
    /// 起原版用的 Python
    pub python: String,
    /// 阶段 6 后半搬进来、现在归内核的模块（rust/PHASE6B.md）
    pub owned: Vec<String>,
    /// 办公室用量（usage.py 的 Rust 版）
    pub usage: usage::Usage,
    /// 工作记录库
    pub records: records::Records,
    pub digest: digest::Digest,
    pub(crate) cron: cron::Cron,
    pub(crate) ask: ask::Ask,
    pub(crate) live: std::sync::OnceLock<Arc<live::Live>>,
    pub(crate) nodes: Option<Arc<nodes::Nodes>>,
    pub(crate) onboard: Option<onboard::Onboard>,
    /// 个人舰桥的审批卡
    pub cluster: std::sync::OnceLock<Arc<cluster::Cluster>>,
}

impl Kernel {
    fn plugin_enabled(&self, plugin: &str) -> bool {
        self.registry.suite(plugin).is_some_and(|suite| self.suites.enabled(suite))
    }

    fn check_card_choice(&self, kind: &str, choice: &str) -> py::Res<()> {
        let plugin = match kind {
            kind if kind.starts_with("room-") || matches!(kind, "duty-finish" | "acp-perm") => {
                return Err(py::Fail::value("原版任务已退役，请去发起任务的舰桥处理"));
            }
            onboard::KIND if choice == "go" => "onboard",
            _ => return Ok(()),
        };
        if self.plugin_enabled(plugin) { Ok(()) }
        else { Err(py::Fail::value("套件已关闭，打开后再处理这张卡")) }
    }
}

const GUEST: &str = "这个地址是访客：只能接入节点，别的都不开放。";

/// 当前提交号（`/api/health` 的 version，`tools/update.sh` 拿它对；和 server.py 的 git_version 一样）。
fn git_version(cfg: &config::Config) -> String {
    std::process::Command::new(cfg.str("git").unwrap_or("git")).arg("-C").arg(&cfg.app).args(["rev-parse", "--short", "HEAD"])
        .output().ok().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).filter(|v| !v.is_empty()).unwrap_or_else(|| "dev".into())
}

/// 原版的薄壳来要状态（GET /_kernel/status[?force=1|?peek=1]）：只收本机、签名对的（X-Bridge-Kernel: <时间戳> <签名>）。
/// 原版的薄壳来内核要东西（/_kernel/status、/_kernel/commit）：只收本机、签名对的（X-Bridge-Kernel: <时间戳> <签名>，签 用途|时间戳|路径）。
fn kernel_signed(k: &Kernel, ip: &str, req: &Request) -> bool {
    let Some(up) = &k.up else { return false; };
    let target = req.uri().path_and_query().map_or("/".to_string(), |p| p.as_str().to_string());
    let purpose = req.uri().path().trim_start_matches("/_kernel/").to_string();
    ip == "127.0.0.1" && req.headers().get("x-bridge-kernel").and_then(|v| v.to_str().ok()).and_then(|v| v.split_once(' ')).is_some_and(|(ts, sig)| {
        ts.parse::<u64>().is_ok_and(|t| t.abs_diff(sign::now()) < 120) && sign::same(sig, &sign::hex_hmac(&up.key, &[&purpose, ts, &target]))
    })
}

/// 原版的提交器薄壳（阶段 3）：GET 要状态和还没提交的路径；POST {msg, path} 登记一次修改。
async fn kernel_commit(k: &Kernel, req: Request) -> Response<Body> {
    use http_body_util::BodyExt;
    let post = req.method() == http::Method::POST;
    let out = if post {
        let raw = req.into_body().collect().await.map(|b| b.to_bytes()).unwrap_or_default();
        let v: serde_json::Value = serde_json::from_slice(&raw).unwrap_or_default();
        let (msg, path) = (v["msg"].as_str().unwrap_or(""), v["path"].as_str().unwrap_or(""));
        match k.committer.kick(msg, path) {
            Ok(state) => serde_json::json!({"ok": true, "state": state}),
            Err(e) => serde_json::json!({"ok": false, "error": e}),
        }
    } else {
        serde_json::json!({"ok": true, "state": k.committer.state(), "paths": k.committer.pending()})
    };
    Response::builder().status(200).header("content-type", "application/json; charset=utf-8").body(Body::from(out.to_string())).unwrap()
}

async fn kernel_status(k: &Kernel, req: Request) -> Response<Body> {
    let q = req.uri().query().unwrap_or("").to_string();
    drop(req);
    let snap = if q == "peek=1" { k.status.peek().await } else { k.status.get(q == "force=1").await };
    let body = k.status.shape(&snap);
    Response::builder().status(200).header("content-type", "application/json; charset=utf-8").body(Body::from(body)).unwrap()
}

struct Args {
    app: PathBuf,
    profile: Option<config::Profile>,
    state: Option<PathBuf>,
    port: Option<u16>,
    upstream: Option<SocketAddr>,
    python: String,
}

fn args() -> Args {
    let mut a = Args { app: PathBuf::from("."), profile: None, state: None, port: None, upstream: None, python: "python3".into() };
    let mut it = std::env::args().skip(1);
    while let Some(x) = it.next() {
        let mut val = || it.next().unwrap_or_else(|| fail(&format!("{x} 后面要跟值")));
        match x.as_str() {
            "--app" => a.app = PathBuf::from(val()),
            "--profile" => a.profile = Some(config::Profile::parse(&val()).unwrap_or_else(|e| fail(e))),
            "--state" => a.state = Some(PathBuf::from(val())),
            "--port" => a.port = Some(val().parse().unwrap_or_else(|_| fail("--port 要是数"))),
            "--upstream" => a.upstream = Some(val().parse().unwrap_or_else(|_| fail("--upstream 要是 地址:端口"))),
            "--python" => a.python = val(),
            "-h" | "--help" => {
                println!("{}", include_str!("../USAGE.txt"));
                std::process::exit(0);
            }
            other => fail(&format!("不认识的参数 {other}")),
        }
    }
    a
}

fn fail(msg: &str) -> ! {
    eprintln!("bridge：{msg}");
    std::process::exit(2)
}

fn client_ip(addr: &SocketAddr) -> String {
    match addr.ip() {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or_else(|| v6.to_string(), |v4| v4.to_string()),
        IpAddr::V4(v4) => v4.to_string(),
    }
}

async fn handle(State(k): State<Arc<Kernel>>, ConnectInfo(addr): ConnectInfo<SocketAddr>, req: Request) -> Response<Body> {
    let ip = client_ip(&addr);
    let path = req.uri().path().to_string();
    if (path == "/_kernel/status" || path == "/_kernel/commit" || (path == "/_kernel/cluster" && k.cluster.get().is_some())
        || (path == "/_kernel/modules" && req.method() == http::Method::POST))
        && kernel_signed(&k, &ip, &req) {   // 签名不对的当普通请求照常处理（外面看不出这里有内部入口）
        return match path.as_str() {
            "/_kernel/status" => kernel_status(&k, req).await,
            "/_kernel/commit" => kernel_commit(&k, req).await,
            "/_kernel/modules" => k.kernel_modules(req).await,
            _ => k.kernel_cluster(req).await,
        };
    }
    if !*k.ready.borrow() {   // 原版还没起来：等它（和先前没开门时一样，只是 /_kernel/* 不用等）
        let mut rx = k.ready.clone();
        let _ = rx.wait_for(|v| *v).await;
    }
    let method = req.method().as_str().to_string();
    let target = req.uri().path_and_query().map_or("/".to_string(), |p| p.as_str().to_string());
    let device_path = gate::guest_path(&method, &path);
    if let Some(token) = auth::bearer(req.headers())
        && (token.starts_with("bm_") || auth::NodeScope::of(token).is_some_and(|scope|
            scope != auth::NodeScope::Nodes || path != "/v1/nodes/connect" || !device_path))
    {
        return web::empty(&target, 403);
    }
    // 访客那一关（原版 guest_gate）：排在一切前面，只给节点协议的几个入口
    if matches!(method.as_str(), "GET" | "HEAD" | "POST") && k.gate.guest(&ip) && !(k.gate.nodes_enabled && device_path) {
        return web::text(&method, &target, 403, GUEST);
    }
    let plugin = if device_path {
        Some("nodes")
    } else {
        k.registry.declared(&method, &path).map(|r| r.plugin.as_str())
    };
    if plugin.is_some_and(|id| !k.plugin_enabled(id)) {
        return suite_not_found(&method, &target, req.headers(), k.gzip_min);
    }
    if k.nodes.as_ref().is_some_and(|n| n.enabled()) && device_path {
        return k.device(ip, req).await;
    }
    let route = k.registry.find(&method, &path).filter(|_| method != "HEAD" || path != "/pair").cloned();
    let page = route.is_none() && matches!(method.as_str(), "GET" | "HEAD") && !path.starts_with("/api/")
        && path != "/pair" && (k.up.is_none() || !path.starts_with("/v1/"));
    if let Some(up) = k.up.as_ref().filter(|_| route.is_none() && !page) {
        return proxy::forward(up, &ip, req).await;
    }
    let (parts, body) = req.into_parts();
    let r = plugins::Req { ip: ip.clone(), method: method.clone(), target: target.clone(), path: path.clone(),
        query: parts.uri.query().unwrap_or("").to_string(), headers: parts.headers, members: None };
    if method == "POST" && path == "/api/ingest" && route.is_some() && !k.gate.listed(&ip) {   // 上报只收四台：排在登录之前（原版 do_POST 开头）
        return k.ingest_reject(r, body).await;
    }
    // 原版的 allowed()（HEAD 走 do_HEAD：没登录的只回 401 / 403 和空正文）
    let public_route = route.as_ref().is_some_and(|x| x.spec.who == "public" || (x.spec.who == "login" && k.gate.auth.on()));
    if !public_route && !k.gate.trusted(&ip, r.cookie()) {
        let public = method == "GET" && gate::PUBLIC.contains(&path.as_str());
        if method == "HEAD" {
            return web::empty(&target, if k.gate.auth.on() { 401 } else { 403 });
        }
        if !(k.gate.auth.on() && public) {
            if !k.gate.auth.on() {
                return web::text(&method, &target, 403, &format!("舰桥只对四台机器开放。你的地址 {ip} 不在 agent-kit/net/hosts.conf 里。"));
            }
            if path.starts_with("/api/") {
                return k.send_json(&r, 401, &serde_json::json!({"ok": false, "error": "需要登录", "login": true}), &[]).await;
            }
            let page = tokio::fs::read(k.statics.dir.join("login.html")).await.unwrap_or_default();
            return web::html(&method, &target, 200, bytes::Bytes::from(page));
        }
    }
    match route {
        Some(x) => k.handle_native(&x.spec, &x.plugin, r, body).await,
        None if page => k.statics.serve(&method, &target, &r.headers).await,
        None => k.unregistered(r, body).await,
    }
}

fn suite_not_found(method: &str, target: &str, headers: &http::HeaderMap, gzip_min: usize) -> Response<Body> {
    static NOT_FOUND: std::sync::OnceLock<web::Rendered> = std::sync::OnceLock::new();
    let body = NOT_FOUND.get_or_init(|| web::Rendered::new(r#"{"ok": false, "error": "没有这个接口"}"#.into(), String::new()));
    web::json(method, target, headers, 404, body, &[], gzip_min)
}

async fn wait_up(addr: SocketAddr, secs: u64) -> bool {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    while tokio::time::Instant::now() < deadline {
        if tokio::net::TcpStream::connect(addr).await.is_ok() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if let Some(action) = args.first() {
        let outcome = match action.as_str() {
            "members" => Some(("舰桥成员", git_gate::members_cli(&args[1..]).map_err(|e| e.to_string()))),
            "git-gate" => Some(("舰桥门卫", git_gate::run(&args[1..]).map_err(|e| e.to_string()))),
            "ops" => Some(("舰桥运维", ops::run(&args[1..]))),
            "selftest" => Some(("舰桥自检", selftest::run(&args[1..]))),
            _ => None,
        };
        if let Some((prefix, result)) = outcome {
            if let Err(e) = result { eprintln!("{prefix}：{e}"); std::process::exit(1); }
            return;
        }
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        // Large JSON buffers should unmap when freed instead of fragmenting per-thread arenas.
        let arenas = libc::mallopt(libc::M_ARENA_MAX, 2);
        let mmap = libc::mallopt(libc::M_MMAP_THRESHOLD, 128 * 1024);
        if arenas == 0 || mmap == 0 {
            eprintln!("舰桥：glibc 分配器设置未全部生效（arena={arenas}, mmap={mmap}）");
        }
    }
    serve();
}

#[tokio::main(flavor = "multi_thread", worker_threads = 4)]
async fn serve() {
    let a = args();
    let app = std::fs::canonicalize(&a.app).unwrap_or_else(|e| fail(&format!("--app {}：{e}", a.app.display())));
    let vessel_state = config::vessel_state(a.state.as_deref());
    let mut cfg = config::Config::load(&app, a.profile, &vessel_state)
        .unwrap_or_else(|e| fail(&format!("读不了舰艇配置：{e}")));
    let profile = cfg.profile(a.profile).unwrap_or_else(|e| fail(e));
    let is_vessel = profile == config::Profile::Vessel;
    let db = profile.db(&cfg, if is_vessel { Some(&vessel_state) } else { a.state.as_deref() });
    let default_port = if is_vessel { config::VESSEL_PORT } else { 8765 };
    let port = a.port.or_else(|| cfg.get("port").and_then(|v| v.as_u64())
        .and_then(|port| u16::try_from(port).ok())).unwrap_or(default_port);
    let bind = cfg.str("bind").unwrap_or("127.0.0.1").to_string();
    if is_vessel {
        if a.upstream.is_some() || cfg.strings("kernel_off").iter().any(|m| m == "members") {
            fail("vessel 只使用原生共享接口，不能回退到个人后端");
        }
        return vessel::serve(&cfg, &vessel_state, db, &bind, port).await;
    }
    if cfg.str("files_db").is_none() && (cfg.str("db_path").is_some() || db.is_file()) {
        cfg.raw.insert("files_db".into(), serde_json::json!(db));
    }
    let state = a.state.clone().map_or_else(|| app.join("state"), |s| std::fs::canonicalize(&s).unwrap_or(s));

    let offs: Vec<String> = cfg.get("kernel_off").and_then(|v| v.as_array()).map(|a| a.iter().map(py::py_str).collect()).unwrap_or_default();
    let listed = std::env::var("BRIDGE_KERNEL_MODULES").ok();
    let selected = |m: &str| !offs.iter().any(|v| v == m) && match &listed {
        Some(l) => l.split(',').any(|x| x == m),
        None => a.upstream.is_none(),
    };
    let cluster_on = cfg.get("kernel_cluster").is_none_or(|v| config::truthy(Some(v)))
        && match std::env::var("BRIDGE_KERNEL_CLUSTER").ok().as_deref() { Some("1") => true, Some(_) => false, None => a.upstream.is_none() };
    let mut registry = registry::Registry::load().unwrap_or_else(|e| fail(&e));
    let suites = suites::Suites::load(&state, registry::suite_order());   // 先判是不是全新安装，再启动可能写 state 的原版
    let modules: Vec<_> = registry.modules().into_iter().filter(|m| m != "members").collect();
    let rollback = !cluster_on || modules.iter().any(|m| !selected(m));
    if rollback && a.upstream.is_none() {
        fail("原版已退役。请清除 kernel_off / kernel_cluster 等回退设置，或指定显式 --upstream");
    }
    let owned: Vec<_> = modules.into_iter().filter(|m| selected(m)).collect();
    let up = match a.upstream {
        Some(addr) => {
            let key = std::env::var("BRIDGE_KERNEL_KEY").ok().and_then(|h| sign::unhex(&h)).filter(|k| k.len() >= 32)
                .unwrap_or_else(|| fail("--upstream：要有环境变量 BRIDGE_KERNEL_KEY（64 位以上的十六进制）"));
            Some(proxy::Upstream { addr, key })
        }
        None => None,
    };
    let version = git_version(&cfg);
    let status = Arc::new(status::StatusCache::new(&cfg, &a.python, version));
    if !cluster_on {
        registry.drop_cluster();
    }
    registry.keep_modules(&owned);
    let gate = gate::Gate::new(&cfg, state.clone());
    if gate.auth.on() {
        gate.auth.secret();   // 先把 state/secret 定下来，原版之后读到的是同一把
    }
    let filter = filter::Filter::new(&cfg, &a.python);
    let dir = app.join(registry.static_dir().unwrap_or("static"));
    let exts = static_files::extensions(&dir);
    let mime = match filter.ask(&serde_json::json!({"op": "mime", "exts": exts})).await {
        Ok(v) => v["types"].as_object().map(|m| m.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or("application/octet-stream").to_string())).collect()).unwrap_or_default(),
        Err(e) => fail(&format!("过滤子进程起不来（{e}）：内核不开张（fail closed）")),
    };
    let gzip_min = cfg.get("gzip_min_bytes").and_then(|v| v.as_u64()).unwrap_or(8192) as usize;
    let committer = Arc::new(committer::Committer::new(filter.kit.clone(), cfg.str("git").unwrap_or("git").to_string(), gate.machine.clone()));
    let data = data::Data::new(&cfg, filter.kit.clone(), state.clone());
    let files = files::Files::new(&cfg);
    let curate = curate::Curate::new(&cfg, filter.kit.clone(), &a.python);
    let remote = remote::Remote::new(kitcall::KitCall::new(&cfg, filter.kit.clone(), &a.python, &gate.machine), state.clone());
    let py = Arc::new(pyup::PyUp::new(up.as_ref().map(|u| u.addr), up.as_ref().map_or_else(Vec::new, |u| u.key.clone())));
    let (ready_tx, ready) = tokio::sync::watch::channel(false);
    let (shutdown, mut shutting_down) = tokio::sync::watch::channel(false);
    let usage = usage::Usage::new(&cfg);
    let kit_cache = config::expanduser(cfg.str("kit_cache").unwrap_or("~/.cache/kit-status"));
    let hub_local = config::truthy(cfg.hub().get("local"));
    let records = records::Records::new(cfg.get("records").unwrap_or(&serde_json::Value::Null), &state, &filter.kit, &kit_cache, hub_local);
    let digest = digest::Digest::new(cfg.get("digest"), &state, &kit_cache, hub_local);
    let ask = ask::Ask::new(cfg.get("ask"), &state, hub_local);
    let nodes = owned.iter().any(|m| m == "nodes").then(|| Arc::new(nodes::Nodes::new(&cfg, &state)));
    let onboard = owned.iter().any(|m| m == "onboard").then(|| onboard::Onboard::new(&cfg, &state));
    let k = Arc::new(Kernel { cfg, up, state, status, gate, pair_codes: Default::default(), shutdown, filter, caches: Default::default(), registry,
                              statics: static_files::Static { dir, mime }, gzip_min,
                              suites, committer, data, remote, files, curate, ready, py, python: a.python.clone(), cluster: Default::default(),
                              owned, usage, records, digest, cron: Default::default(), ask,
                              live: Default::default(), nodes, onboard });
    if k.owns("live") {
        let _ = k.live.set(live::Live::from_kernel(&k));
    }
    if let Some(nodes) = &k.nodes {
        let weak = Arc::downgrade(&k);
        nodes.events(move |text| {
            if let Some(k) = weak.upgrade() {
                if let Err(e) = k.live_event(&k.gate.machine, "info", text, "nodes", "") { eprintln!("节点事件：{e}"); }
            }
        });
    }
    let s = k.status.clone();
    tokio::spawn(async move { s.get(false).await; });
    if cluster_on {   // 读审批卡并登记本机卡种
        let c = cluster::Cluster::build(k.clone());
        let _ = k.cluster.set(c.clone());
        k.onboard_hooks(&tokio::runtime::Handle::current());
        c.start();
    }
    let router = Router::new().fallback(handle).with_state(k.clone());
    let listener = tokio::net::TcpListener::bind((bind.as_str(), port)).await.unwrap_or_else(|e| fail(&format!("听不了 {bind}:{port}：{e}")));
    let addr = listener.local_addr().unwrap_or_else(|e| fail(&format!("取不到监听地址：{e}")));
    let mut server_shutdown = shutting_down.clone();
    let server = axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>())
        .with_graceful_shutdown(async move { let _ = server_shutdown.wait_for(|s| *s).await; });
    let serving = tokio::spawn(async move { server.await });   // 先开门（原版起来时薄壳就要问内核），别的请求在 handle 里等原版起来
    if let Some(up) = &k.up && !wait_up(up.addr, 60).await {
        fail(&format!("原版 60 秒内没在 {} 上起来", up.addr));
    }
    let live_manager = if let Some(page) = k.live.get() {
        let suite = k.registry.suite("live").unwrap();
        let running = if let Some(generation) = k.suites.generation(suite) {
            Some((generation, page.start().await.unwrap_or_else(|| fail("实时页采样管理器没起来"))))
        } else {
            None
        };
        Some(tokio::spawn(page.clone().watch_suite(k.clone(), running, shutting_down.clone())))
    } else {
        None
    };
    k.py.ready.store(true, std::sync::atomic::Ordering::Release);
    ready_tx.send_replace(true);
    k.start_modules();
    eprintln!("舰桥内核运行在 http://{addr} {}", k.up.as_ref().map_or_else(|| "（Rust 后端）".into(), |up| format!("（原版在 {}）", up.addr)));
    let failed = tokio::select! {
        r = serving => match r {
            Ok(Err(e)) => { eprintln!("bridge：{e}"); true }
            Err(e) => { eprintln!("bridge：{e}"); true }
            Ok(Ok(())) => false,
        },
        _ = platform::wait_terminate() => false,
        _ = tokio::signal::ctrl_c() => false,
        _ = async {
            let _ = shutting_down.wait_for(|s| *s).await;
            tokio::time::sleep(Duration::from_secs(2)).await;
        } => false,
    };
    k.shutdown.send_replace(true);
    if let Some(manager) = live_manager {
        let _ = manager.await;
    }
    if failed { std::process::exit(1); }
}
