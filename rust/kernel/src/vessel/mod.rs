pub(crate) mod alerts;
pub(crate) mod clean_auth;
mod db;
pub(crate) mod decisions;
pub(crate) mod files;
mod host;
#[cfg(unix)]
pub(crate) mod init;
pub(crate) mod intel_bridge;
mod join;
mod paths;
pub(crate) mod plugins;
pub(crate) mod pod;
#[cfg(test)]
#[path = "../../tests/support/property_rng.rs"]
pub(crate) mod property_rng;

use std::{net::SocketAddr, path::{Path, PathBuf}, sync::Arc};

use axum::{Router, extract::{ConnectInfo, Request, State}, response::Response, routing::get};

use crate::{client_ip, config::Config, fail, members::Members};

pub(crate) struct VesselCtx<'a> {
    pub(crate) fleet: &'a alerts::Fleet,
    pub(crate) migration: Option<&'a intel_bridge::Migration>,
    pub(crate) intel: Option<&'a vessel_intel::App>,
    pub(crate) plugins: Option<&'a Arc<plugins::PluginManager>>,
    pub(crate) privacy: Option<&'a vessel_intel::Privacy>,
}

struct Vessel {
    members: Arc<Members>,
    fleet: alerts::Fleet,
    migration: Option<intel_bridge::Migration>,
    join: join::Metadata,
    intel: vessel_intel::App,
    plugins: Arc<plugins::PluginManager>,
    privacy: vessel_intel::Privacy,
}

async fn handle(State(app): State<Arc<Vessel>>, ConnectInfo(addr): ConnectInfo<SocketAddr>, req: Request) -> Response {
    let ctx = VesselCtx {
        fleet: &app.fleet,
        migration: app.migration.as_ref(),
        intel: Some(&app.intel),
        plugins: Some(&app.plugins),
        privacy: Some(&app.privacy),
    };
    app.members.vessel_request(client_ip(&addr), req, ctx).await
}

async fn join_info(State(app): State<Arc<Vessel>>, req: Request) -> Response {
    app.join.response(&app.members, &req)
}

pub(crate) async fn serve(cfg: &Config, state: &Path, db: PathBuf, bind: &str, port: u16) {
    decisions::initialize(&db).unwrap_or_else(|e| fail(&format!("舰艇数据库不可用：{e}")));
    pod::initialize(&db).unwrap_or_else(|e| fail(&format!("舰艇项目舱不可用：{e}")));
    clean_auth::initialize(&db).unwrap_or_else(|e| fail(&format!("舰艇文件授权不可用：{e}")));
    vessel_intel::guard::initialize(&db).unwrap_or_else(|e| fail(&format!("舰艇门卫审计不可用：{e:?}")));
    plugins::initialize(&db).unwrap_or_else(|e| fail(&format!("舰艇插件表不可用：{e}")));
    let clean_signer = clean_auth::ManifestSigner::initialize(state)
        .unwrap_or_else(|e| fail(&format!("舰艇清理签名密钥不可用：{e}")));
    let app = Arc::new(Members::new(cfg, state, db.clone(), clean_signer));
    let listener = tokio::net::TcpListener::bind((bind, port)).await
        .unwrap_or_else(|e| fail(&format!("听不了 {bind}:{port}：{e}")));
    let addr = listener.local_addr().unwrap_or_else(|e| fail(&format!("取不到监听地址：{e}")));
    let fixture = if cfg!(feature = "vessel-test-fixtures") && addr.ip().is_loopback() {
        cfg.str("vessel_test_deepseek_reply").map(str::to_owned)
    } else { None };
    let hashes = intel_bridge::fingerprints(cfg).unwrap_or_else(|_| fail("舰艇隐私指纹配置无效"));
    let join = join::Metadata::configured(cfg, addr, vessel_intel::Privacy::new(hashes.clone()))
        .unwrap_or_else(|e| fail(&e));
    let (intel, intel_app) = intel_bridge::router(cfg, &db, addr, join.vessel_url.as_deref(), app.clone(), fixture)
        .unwrap_or_else(|e| fail(&format!("舰艇智力中枢不可用（检查 vessel_disabled_components 等配置）：{e:?}")));
    let migration = intel_bridge::Migration::open(&db, hashes.clone()).unwrap_or_else(|_| fail("迁移项目投影不可用"));
    let privacy = vessel_intel::Privacy::new(hashes.clone());
    let plugin_privacy = vessel_intel::Privacy::new(hashes.clone());
    let fleet = alerts::Fleet::new(&db, state, hashes).unwrap_or_else(|_| fail("舰艇健康服务不可用"));
    let plugin_vessel_url = if addr.ip().is_unspecified() {
        format!("http://127.0.0.1:{}", addr.port())
    } else {
        match addr.ip() {
            std::net::IpAddr::V4(_) => format!("http://{addr}"),
            std::net::IpAddr::V6(ip) => format!("http://[{ip}]:{}", addr.port()),
        }
    };
    let plugins = plugins::PluginManager::new(
        db.clone(),
        state.to_path_buf(),
        plugin_vessel_url,
        addr.ip(),
        plugin_privacy,
    ).unwrap_or_else(|e| fail(&format!("舰艇插件管理器不可用：{}", e.status_and_message().1)));
    plugins.start_resident_plugins().await;
    let plugins_shutdown = plugins.clone();
    let vessel = Arc::new(Vessel { members: app, fleet, migration, join, intel: intel_app, plugins, privacy });
    host::start(cfg, state, &db, vessel.clone()).await;
    let router = Router::new().route("/api/vessel/join-info", get(join_info)).fallback(handle)
        .with_state(vessel).merge(intel);
    eprintln!("舰艇内核运行在 http://{addr} （Rust 后端）");
    let served = axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>())
        .with_graceful_shutdown(async move {
            tokio::select! { _ = crate::platform::wait_terminate() => {}, _ = tokio::signal::ctrl_c() => {} }
        }).await;
    plugins_shutdown.shutdown_all().await;
    served.unwrap_or_else(|e| fail(&format!("舰艇退出：{e}")));
}
