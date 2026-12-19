pub(crate) mod alerts;
pub(crate) mod clean_auth;
mod db;
pub(crate) mod decisions;
pub(crate) mod egress_guard;
pub(crate) mod files;
mod host;
#[cfg(unix)]
pub(crate) mod init;
pub(crate) mod intel_bridge;
mod join;
mod workspace;
mod sharing;
mod runs;
mod paths;
pub(crate) mod plugins;
pub(crate) mod pod;
#[cfg(test)]
#[path = "../../tests/support/property_rng.rs"]
pub(crate) mod property_rng;

use std::{net::{IpAddr, SocketAddr}, path::{Path, PathBuf}, sync::Arc};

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
    shared_db: PathBuf,
    shared_members: PathBuf,
    runs: runs::Coordinator,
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

fn parse_bind_ip(raw: &str) -> Result<IpAddr, String> {
    let ip: IpAddr = raw.trim().parse().map_err(|_| format!("舰艇监听地址无效：{raw}"))?;
    if join::is_forbidden_ip(ip) || !join::is_cleartext_allowed_ip(ip) {
        return Err(format!("舰艇仅允许监听回环、私网 LAN 或 Tailscale 地址，拒绝：{ip}"));
    }
    Ok(ip)
}

fn vessel_bind_ips(cfg: &Config, primary_bind: &str) -> Result<Vec<IpAddr>, String> {
    let mut ips = vec![parse_bind_ip(primary_bind)?];
    if let Some(raw) = cfg.get("bind_extra")
        && !raw.is_null()
    {
        let Some(items) = raw.as_array() else {
            return Err("bind_extra 须为 IP 字符串数组".into());
        };
        for item in items {
            let Some(text) = item.as_str() else {
                return Err("bind_extra 元素须为 IP 字符串".into());
            };
            let ip = parse_bind_ip(text)?;
            if !ips.contains(&ip) {
                ips.push(ip);
            }
        }
    }
    Ok(ips)
}

pub(crate) async fn serve(cfg: &Config, state: &Path, db: PathBuf, bind: &str, port: u16) {
    decisions::initialize(&db).unwrap_or_else(|e| fail(&format!("舰艇数据库不可用：{e}")));
    pod::initialize(&db).unwrap_or_else(|e| fail(&format!("舰艇项目舱不可用：{e}")));
    clean_auth::initialize(&db).unwrap_or_else(|e| fail(&format!("舰艇文件授权不可用：{e}")));
    vessel_intel::guard::initialize(&db).unwrap_or_else(|e| fail(&format!("舰艇门卫审计不可用：{e:?}")));
    plugins::initialize(&db).unwrap_or_else(|e| fail(&format!("舰艇插件表不可用：{e}")));
    let bind_ips = vessel_bind_ips(cfg, bind).unwrap_or_else(|e| fail(&e));
    let plugin_port_range = plugins::parse_plugin_port_range(cfg).unwrap_or_else(|e| fail(&e));
    let clean_signer = clean_auth::ManifestSigner::initialize(state)
        .unwrap_or_else(|e| fail(&format!("舰艇清理签名密钥不可用：{e}")));
    let app = Arc::new(Members::new(cfg, state, db.clone(), clean_signer));
    let primary_listener = tokio::net::TcpListener::bind((bind_ips[0], port)).await
        .unwrap_or_else(|e| fail(&format!("听不了 {}:{port}：{e}", bind_ips[0])));
    let addr = primary_listener.local_addr().unwrap_or_else(|e| fail(&format!("取不到监听地址：{e}")));
    let mut listeners = vec![primary_listener];
    let mut bound_addrs = vec![addr];
    for &extra_ip in &bind_ips[1..] {
        let extra = tokio::net::TcpListener::bind((extra_ip, addr.port())).await
            .unwrap_or_else(|e| fail(&format!("听不了 {extra_ip}:{}：{e}", addr.port())));
        let extra_addr = extra.local_addr().unwrap_or_else(|e| fail(&format!("取不到附加监听地址：{e}")));
        listeners.push(extra);
        bound_addrs.push(extra_addr);
    }
    let fixture = if cfg!(feature = "vessel-test-fixtures") && bound_addrs.iter().all(|a| a.ip().is_loopback()) {
        cfg.str("vessel_test_deepseek_reply").map(str::to_owned)
    } else { None };
    let hashes = intel_bridge::fingerprints(cfg).unwrap_or_else(|_| fail("舰艇隐私指纹配置无效"));
    let join = join::Metadata::configured(cfg, &bound_addrs, vessel_intel::Privacy::new(hashes.clone()))
        .unwrap_or_else(|e| fail(&e));
    let (intel, intel_app) = intel_bridge::router(cfg, &db, &bound_addrs, join.vessel_url.as_deref(), app.clone(), fixture)
        .unwrap_or_else(|e| fail(&format!("舰艇智力中枢不可用（检查 vessel_disabled_components / 受控出站配置）：{e:?}")));
    let migration = intel_bridge::Migration::open(&db, hashes.clone()).unwrap_or_else(|_| fail("迁移项目投影不可用"));
    let privacy = vessel_intel::Privacy::new(hashes.clone());
    let plugin_privacy = vessel_intel::Privacy::new(hashes.clone());
    let fleet = alerts::Fleet::new(&db, state, hashes).unwrap_or_else(|_| fail("舰艇健康服务不可用"));
    let plugin_vessel_url = match addr.ip() {
        IpAddr::V4(_) => format!("http://{addr}"),
        IpAddr::V6(ip) => format!("http://[{ip}]:{}", addr.port()),
    };
    let plugins = plugins::PluginManager::new(
        db.clone(),
        state.to_path_buf(),
        plugin_vessel_url,
        bind_ips,
        plugin_port_range,
        plugin_privacy,
    ).unwrap_or_else(|e| fail(&format!("舰艇插件管理器不可用：{}", e.status_and_message().1)));
    plugins.start_resident_plugins().await;
    let plugins_shutdown = plugins.clone();
    let links = intel_app.clone();
    let vessel = Arc::new(Vessel { shared_db: db.clone(), shared_members: cfg.app.join("shared-task-members.json"),
        runs: runs::Coordinator::new(state),
        members: app, fleet, migration, join, intel: intel_app, plugins, privacy });
    host::start(cfg, state, &db, vessel.clone()).await;
    let guard_state = egress_guard::EgressGuardState::new(vessel.plugins.clone());
    let router = egress_guard::wrap_router(
        Router::new()
            .route("/api/vessel/join-info", get(join_info))
            .route("/api/vessel/workspace", get(workspace::read).post(workspace::presence))
            .route("/api/vessel/shared-tasks", axum::routing::post(sharing::endpoint))
            .route("/api/vessel/runs", axum::routing::post(runs::endpoint))
            .route("/api/vessel/control", axum::routing::post(runs::control::endpoint))
            .fallback(handle)
            .with_state(vessel)
            .merge(intel),
        guard_state,
    );
    eprintln!("舰艇内核运行在 http://{addr} （Rust 后端）");
    for extra in &bound_addrs[1..] {
        eprintln!("舰艇内核附加监听在 http://{extra} （Rust 后端）");
    }
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let signal_tx = shutdown_tx.clone();
    let signal_task = tokio::spawn(async move {
        tokio::select! { _ = crate::platform::wait_terminate() => {}, _ = tokio::signal::ctrl_c() => {} }
        let _ = signal_tx.send(true);
    });
    let mut servers = tokio::task::JoinSet::new();
    for (listener, local_addr) in listeners.into_iter().zip(bound_addrs.iter().copied()) {
        let svc = router
            .clone()
            .layer(axum::Extension(join::ListenerAddr(local_addr)))
            .into_make_service_with_connect_info::<SocketAddr>();
        let mut rx = shutdown_rx.clone();
        let links = links.clone();
        servers.spawn(async move {
            axum::serve(listener, svc)
                .with_graceful_shutdown(async move {
                    let _ = rx.wait_for(|v| *v).await;
                    links.close_link_subscriptions();
                })
                .await
        });
    }
    let mut failure: Option<String> = None;
    while let Some(joined) = servers.join_next().await {
        match joined {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                if failure.is_none() { failure = Some(e.to_string()); }
                let _ = shutdown_tx.send(true);
            }
            Err(e) => {
                if failure.is_none() { failure = Some(e.to_string()); }
                let _ = shutdown_tx.send(true);
            }
        }
    }
    signal_task.abort();
    plugins_shutdown.shutdown_all().await;
    if let Some(e) = failure {
        fail(&format!("舰艇退出：{e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn vessel_bind_ips_allows_dual_lan_and_tailscale_and_rejects_wildcards() {
        let mut cfg = Config { raw: Default::default(), app: PathBuf::from("/fixture") };
        assert_eq!(vessel_bind_ips(&cfg, "127.0.0.1").unwrap(), vec!["127.0.0.1".parse::<IpAddr>().unwrap()]);

        let primary = IpAddr::from([172, 19, 42, 5]);
        let ts = IpAddr::from([100, 68, 42, 5]);
        cfg.raw.insert("bind_extra".into(), json!([ts, primary]));
        assert_eq!(
            vessel_bind_ips(&cfg, &primary.to_string()).unwrap(),
            vec![primary, ts]
        );

        let link4 = IpAddr::from([169, 254, 43, 12]).to_string();
        let link6 = IpAddr::from([0xfe80_u16, 0, 0, 0, 0, 0, 0, 1]).to_string();
        for bad in [
            "0.0.0.0",
            "::",
            &link4,
            "255.255.255.255",
            "8.8.8.8",
            "203.0.113.5",
            "198.51.100.7",
            "100.63.255.255",
            "100.128.0.1",
            "2001:db8::1",
            "::ffff:203.0.113.5",
            &link6,
            "not-an-ip",
        ] {
            let empty = Config { raw: Default::default(), app: PathBuf::from("/fixture") };
            assert!(vessel_bind_ips(&empty, bad).is_err(), "primary={bad}");
            let mut extra = Config { raw: Default::default(), app: PathBuf::from("/fixture") };
            extra.raw.insert("bind_extra".into(), json!([bad]));
            assert!(vessel_bind_ips(&extra, &primary.to_string()).is_err(), "extra={bad}");
        }
    }
}
