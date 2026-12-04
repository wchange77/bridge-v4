//! 舰艇报自己那台机器（第 3 步「设备看护」：用户 12-04 定了舰艇自己报自己那台）。
//!
//! 和成员的舰桥一样按一台设备上报：只有固定的盘名、字节数和占用，没有路径、主机名。
//! 名字是 `_vessel:host`（见 `alerts::HOST_MEMBER`），告警只给管理员。
//! 配置 `vessel_host_health: false` 关掉；关掉后起服务时把这台从设备里去掉。

use std::{path::{Path, PathBuf}, sync::Arc, time::Duration};

use serde_json::{Value, json};

use super::{Vessel, alerts::Fleet};
use crate::{config::{self, Config}, members::Members, platform};

/// 多久报一次，和舰桥的健康上报一样。
const EVERY: Duration = Duration::from_secs(60);

type Volumes = Vec<(&'static str, PathBuf)>;

/// 要看的盘，按顺序：状态目录、数据库、仓库、共享文件。几样在同一块盘上只报第一样。
fn volumes(cfg: &Config, state: &Path, db: &Path) -> Volumes {
    let mut volumes = vec![("data", state.to_owned())];
    volumes.extend(db.parent().map(|dir| ("db", dir.to_owned())));
    volumes.push(("repos", cfg.vessel_git_root()));
    volumes.push(("shared", cfg.vessel_shared_root()));
    volumes
}

/// 量一次。量不到的盘（目录不在、系统不支持）不报。
fn sample(volumes: &[(&'static str, PathBuf)], now: i64) -> Value {
    let mut seen = Vec::new();
    let disks: Vec<_> = volumes.iter().filter_map(|(id, path)| {
        let (device, _) = platform::dev_ino(&std::fs::metadata(path).ok()?);
        if seen.contains(&device) { return None; }
        seen.push(device);
        let space = platform::disk_space(path)?;
        Some(json!({"id": id, "used_pct": space.used_pct(), "used": space.used, "total": space.total, "free": space.free}))
    }).collect();
    json!({"status": "online", "sampled_at": now, "disks": disks})
}

/// 报一次；报上了回 `None`，没报上回原因。拿着成员写锁，和舰桥的上报一样。
fn report(members: &Members, fleet: &Fleet, volumes: &[(&'static str, PathBuf)]) -> Option<String> {
    let Ok(_lock) = members.intel_write_lock() else { return Some("拿不到成员写锁".into()) };
    let now = crate::sign::now() as i64;
    match fleet.report_host(sample(volumes, now), now) {
        Ok(Some(_)) => None,
        Ok(None) => Some("设备快照还是旧格式，等成员的舰桥报上来以后再报".into()),
        Err(err) => Some(format!("写不进设备快照（{err:?}）")),
    }
}

async fn report_once(vessel: &Arc<Vessel>, volumes: &Arc<Volumes>) -> Option<String> {
    let (app, volumes) = (vessel.clone(), volumes.clone());
    tokio::task::spawn_blocking(move || report(&app.members, &app.fleet, &volumes)).await
        .unwrap_or_else(|_| Some("上报中途出错".into()))
}

/// 只在情况变了时记一行，不每分钟刷屏。
fn note(before: Option<&str>, now: Option<&str>) {
    if before == now { return; }
    match now {
        Some(why) => eprintln!("舰艇本机的健康没报上：{why}"),
        None => eprintln!("舰艇本机的健康恢复上报"),
    }
}

/// 打开时：起服务前先报一次，页面一打开就有这台；之后每分钟一次。关掉时去掉这台。
pub(super) async fn start(cfg: &Config, state: &Path, db: &Path, vessel: Arc<Vessel>) {
    if !cfg.get("vessel_host_health").is_none_or(|on| config::truthy(Some(on))) {
        let app = vessel.clone();
        let forgot = tokio::task::spawn_blocking(move || {
            let _lock = app.members.intel_write_lock().ok()?;
            app.fleet.forget_host(crate::sign::now() as i64).ok()
        }).await;
        if matches!(forgot, Ok(Some(true))) { eprintln!("舰艇不再报本机，设备里去掉了这台"); }
        return;
    }
    let volumes = Arc::new(volumes(cfg, state, db));
    let mut last = report_once(&vessel, &volumes).await;
    note(None, last.as_deref());
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + EVERY, EVERY);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            let now = report_once(&vessel, &volumes).await;
            note(last.as_deref(), now.as_deref());
            last = now;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_each_disk_once_with_fixed_names_and_no_paths() {
        let base = platform::preferred_tmp_dir().join(format!("bridge-vessel-host-sample-{}", crate::sign::hex(&crate::sign::random(8))));
        std::fs::create_dir(&base).unwrap();
        struct Temp(PathBuf);
        impl Drop for Temp { fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); } }
        let _cleanup = Temp(base.clone());
        let volumes = vec![("data", base.clone()), ("db", base.join(".")), ("repos", base.join("missing"))];
        let report = sample(&volumes, 42);
        assert_eq!((&report["status"], &report["sampled_at"]), (&json!("online"), &json!(42)));
        let text = report.to_string();
        assert!(!text.contains(base.to_string_lossy().as_ref()));
        let disks = report["disks"].as_array().unwrap();
        #[cfg(unix)]
        {
            assert_eq!(disks.len(), 1, "same disk reported once, missing directory skipped");
            assert_eq!(disks[0]["id"], "data");
            assert!(disks[0]["total"].as_u64().is_some_and(|total| total > 0));
            assert!(disks[0]["used_pct"].as_f64().is_some_and(|pct| (0.0..=100.0).contains(&pct)));
        }
        #[cfg(not(unix))]
        assert!(disks.is_empty());

        // What the vessel sends passes the same checks as a member's bridge.
        let fleet = Fleet::new(&base.join("vessel.db"), &base, vec![]).unwrap();
        let now = crate::sign::now() as i64;
        assert!(fleet.report_host(sample(&volumes, now), now).unwrap().is_some());
        assert_eq!(fleet.view(now).unwrap()["devices"][0]["hub"], true);
    }
}
