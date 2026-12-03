//! 定时任务时间轴（cron.py）：从各台读列表，只能重跑授权的任务。
use serde_json::{Map, Value, json};
use std::sync::Mutex;

use crate::config::truthy;
use crate::kitcall::CallErr;
use crate::py::{self, Fail, Res, py_str};

const TTL: f64 = 300.0;
const STALE_SECS: f64 = 60.0;

pub(crate) trait CronEnv: Sync {
    fn hosts(&self) -> Vec<String>;
    fn call(&self, host: &str, args: &[&str]) -> Result<Value, CallErr>;
    fn schedule(&self) -> String;
    fn event(&self, host: &str, msg: &str, ip: &str);
    fn now(&self) -> f64 { crate::sign::now_f64() }
}

#[derive(Default)]
struct Cache {
    hosts: Map<String, Value>,
    at: f64,
    revision: u64,
}

#[derive(Default)]
pub(crate) struct Cron {
    cache: Mutex<Cache>,
    run: Mutex<()>,
}

fn allowed(t: &Value, schedule: &str) -> bool {
    truthy(t.get("agent_kit")) || ["name", "label"].iter().any(|k|
        t.get(*k).and_then(Value::as_str).is_some_and(|s| !s.is_empty() && schedule.contains(s)))
}

impl Cron {
    pub fn recent(&self, now: f64) -> Option<(Value, bool)> {
        let saved = self.cache.lock().unwrap();
        let age = now - saved.at;
        (!saved.hosts.is_empty() && saved.at > 0.0 && (0.0..TTL + STALE_SECS).contains(&age))
            .then(|| (Self::shape(&saved, now), age > TTL))
    }

    pub fn refresh(&self, env: &dyn CronEnv) {
        if let Ok(_run) = self.run.try_lock() {
            let _ = self.view_locked(env, false);
        }
    }

    pub fn view(&self, env: &dyn CronEnv, force: bool) -> Res<Value> {
        let _run = self.run.lock().unwrap();
        self.view_locked(env, force)
    }

    fn view_locked(&self, env: &dyn CronEnv, force: bool) -> Res<Value> {
        for _ in 0..2 {
            let revision = {
                let saved = self.cache.lock().unwrap();
                let now = env.now();
                if !force && !saved.hosts.is_empty() && saved.at > 0.0 && (0.0..=TTL).contains(&(now - saved.at)) {
                    return Ok(Self::shape(&saved, now));
                }
                saved.revision
            };
            let hosts = Self::collect(env)?;
            let mut saved = self.cache.lock().unwrap();
            if saved.revision == revision {
                saved.hosts = hosts;
                saved.at = env.now();
                return Ok(Self::shape(&saved, env.now()));
            }
        }
        Err(Fail::other("RuntimeError", "采集期间有任务重跑，请刷新列表"))
    }

    fn collect(env: &dyn CronEnv) -> Res<Map<String, Value>> {
        let mut hosts: Map<String, Value> = std::thread::scope(|s| -> Res<_> {
            let children: Vec<_> = env.hosts().into_iter().map(|host| s.spawn(move || {
                let v = env.call(&host, &["list", "--json"]).unwrap_or_else(|e| json!({"ok": false, "error": e.text()}));
                (host, v)
            })).collect();
            children.into_iter().map(|t| t.join().map_err(|_| Fail::other("RuntimeError", "读定时任务线程异常"))).collect()
        })?;
        let schedule = env.schedule();
        for v in hosts.values_mut() {
            if let Some(tasks) = v.get_mut("tasks").and_then(Value::as_array_mut) {
                for t in tasks {
                    let can = allowed(t, &schedule);
                    let task = t.as_object_mut().ok_or_else(|| Fail::other("TypeError", "定时任务要是字典"))?;
                    task.insert("rerun".into(), json!(can));
                }
            }
        }
        Ok(hosts)
    }

    fn shape(saved: &Cache, now: f64) -> Value {
        json!({"ok": true, "at": saved.at, "now": now, "hosts": saved.hosts})
    }

    fn invalidate(&self) {
        let mut saved = self.cache.lock().unwrap();
        saved.at = 0.0;
        saved.revision += 1;
    }

    pub fn rerun(&self, env: &dyn CronEnv, b: &Map<String, Value>, ip: &str) -> Res<Value> {
        let arg = |k| b.get(k).filter(|x| truthy(Some(x))).map_or(String::new(), py_str);
        let (host, id) = (arg("host"), arg("id"));
        if !env.hosts().contains(&host) {
            return Err(Fail::value("没有这台机器"));
        }
        let view = self.view(env, false)?;
        let task = view["hosts"][&host]["tasks"].as_array().and_then(|a| a.iter().find(|t| t["id"].as_str() == Some(&id)))
            .ok_or_else(|| Fail::value("那台没有这个定时任务（刷新一下列表）"))?;
        if !truthy(task.get("rerun")) {
            return Err(Fail::value("只能重跑 agent-kit 的、或 ops/schedule.md 里登记过的定时任务"));
        }
        let mut r = env.call(&host, &["rerun", &id, "--json"]).map_err(|e| Fail::value(format!("重跑没成：{}", e.text())))?;
        self.invalidate();
        let name = task["name"].as_str().ok_or_else(|| Fail::other("TypeError", "定时任务名要是字符串"))?;
        env.event(&host, &format!("{ip} 在舰桥上重跑了定时任务 {}", py::cut(name, 80)), ip);
        let ok = truthy(r.get("ok"));
        r.as_object_mut().ok_or_else(|| Fail::other("TypeError", "重跑结果要是字典"))?.insert("ok".into(), json!(ok));
        Ok(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Tape<'a> {
        spec: &'a Value,
        now: f64,
        calls: Mutex<Vec<Value>>,
        events: Mutex<Vec<Value>>,
    }

    impl CronEnv for Tape<'_> {
        fn hosts(&self) -> Vec<String> {
            self.spec["hosts"].as_array().unwrap().iter().map(py_str).collect()
        }
        fn call(&self, host: &str, args: &[&str]) -> Result<Value, CallErr> {
            self.calls.lock().unwrap().push(json!([host, "kit-cron", args, 120]));
            if host == "w3" {
                return Err(CallErr::Runtime("离线".into()));
            }
            match args {
                ["list", "--json"] => Ok(json!({"ok": true, "tasks": if host == "hub1" { self.spec["tasks"].clone() } else { Value::Null }})),
                ["rerun", "error", "--json"] => Err(CallErr::Runtime("拒绝执行".into())),
                ["rerun", id, "--json"] => Ok(json!({"ok": if *id == "false" { 0 } else { 1 }, "id": id, "extra": "保留"})),
                _ => panic!("没有录制的参数 {args:?}"),
            }
        }
        fn schedule(&self) -> String {
            self.spec["schedule"].as_str().unwrap().into()
        }
        fn event(&self, host: &str, msg: &str, ip: &str) {
            self.events.lock().unwrap().push(json!([host, "info", msg, "job", ip]));
        }
        fn now(&self) -> f64 { self.now }
    }

    #[test]
    fn same_as_python() {
        let spec: Value = serde_json::from_str(include_str!("../tests-data/cron_cases.json")).unwrap();
        let mut t = Tape { spec: &spec, now: spec["start"].as_f64().unwrap(), calls: Mutex::default(), events: Mutex::default() };
        let cron = Cron::default();
        for (i, s) in spec["steps"].as_array().unwrap().iter().enumerate() {
            let b = &s["input"];
            t.now += b["add"].as_f64().unwrap_or(0.0);
            let result = if b["op"] == json!("view") {
                cron.view(&t, truthy(b.get("force")))
            } else {
                cron.rerun(&t, b.as_object().unwrap(), spec["ip"].as_str().unwrap())
            }.unwrap_or_else(|e| json!({"error": e.text()}));
            assert_eq!(result, s["result"], "step {i} {b}");
            let calls = t.calls.get_mut().unwrap();
            calls.sort_by_key(py::py_json);
            assert_eq!(json!(calls), s["calls"], "step {i} {b} calls");
            calls.clear();
            let events = t.events.get_mut().unwrap();
            assert_eq!(json!(events), s["events"], "step {i} {b} events");
            events.clear();
        }
    }

    #[test]
    fn only_recent_results_can_be_served_while_refreshing() {
        let cron = Cron::default();
        {
            let mut saved = cron.cache.lock().unwrap();
            saved.at = 1000.0;
            saved.hosts.insert("hub1".into(), json!({"ok": true}));
        }
        assert!(!cron.recent(1300.0).unwrap().1);
        let (reply, expired) = cron.recent(1330.0).unwrap();
        assert!(expired);
        assert_eq!((reply["at"].as_f64(), reply["now"].as_f64()), (Some(1000.0), Some(1330.0)));
        assert!(cron.recent(1360.0).is_none());
        cron.cache.lock().unwrap().at = 0.0;
        assert!(cron.recent(10.0).is_none());
    }

    #[test]
    fn refresh_tries_again_if_rerun_invalidates_the_first_collection() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct Recording<'a> {
            cron: &'a Cron,
            collections: AtomicUsize,
        }
        impl CronEnv for Recording<'_> {
            fn hosts(&self) -> Vec<String> { vec!["hub".into()] }
            fn call(&self, _host: &str, args: &[&str]) -> Result<Value, CallErr> {
                assert_eq!(args, ["list", "--json"]);
                let attempt = self.collections.fetch_add(1, Ordering::Relaxed);
                if attempt == 0 { self.cron.invalidate(); }
                Ok(json!({"ok": true, "attempt": attempt}))
            }
            fn schedule(&self) -> String { String::new() }
            fn event(&self, _host: &str, _msg: &str, _ip: &str) {}
        }
        let cron = Cron::default();
        let env = Recording { cron: &cron, collections: AtomicUsize::default() };
        let reply = cron.view(&env, true).unwrap();
        assert_eq!(reply["hosts"]["hub"]["attempt"], 1);
        assert_eq!(env.collections.load(Ordering::Relaxed), 2);
    }
}
