//! 套件开关（计划 4.3）：页面上 10 个开关，存在 state/plugins.json（{"suites": {名字: 开没开}}）。
//! 没有这个文件时：state 是空的（全新安装）只开「基础」；已经在用的（state 里有东西）全部打开——线上切换那天什么都不少。
//! 判过一次就写下来，以后不再按 state 猜。第一个套件（基础）不能关。

use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::watch;

pub struct Suites {
    path: PathBuf,
    order: Vec<String>,
    state: watch::Sender<State>,
    writable: bool,
    writing: Mutex<()>,
}

struct State {
    on: Map<String, Value>,
    // watch 可以合并通知。关过一次的实时连接和定时任务必须用新的代次重来。
    closed: HashMap<String, u64>,
}

impl Suites {
    pub fn load(state: &Path, order: Vec<String>) -> Suites {
        let path = state.join("plugins.json");
        let (saved, missing) = match std::fs::read_to_string(&path) {
            Ok(raw) => {
                let saved = serde_json::from_str::<Value>(&raw).ok()
                    .and_then(|v| v.get("suites").and_then(Value::as_object).cloned())
                    .filter(|m| m.values().all(Value::is_boolean));
                (saved, false)
            }
            Err(e) => (None, e.kind() == ErrorKind::NotFound && !path.is_symlink()),
        };
        let writable = missing || saved.is_some();
        if !writable { eprintln!("舰桥：{} 读不了或格式错误，暂只开基础套件", path.display()); }
        let on = saved.unwrap_or_else(|| {
            let upgrade = missing && std::fs::read_dir(state).is_ok_and(|mut d| d.next().is_some());
            order.iter().enumerate().map(|(i, s)| (s.clone(), json!(i == 0 || upgrade))).collect()
        });
        let suites = Suites { path, order, state: watch::Sender::new(State { on, closed: HashMap::new() }), writable, writing: Mutex::new(()) };
        if missing { let _ = suites.save(&suites.state.borrow().on); }
        suites
    }

    fn save(&self, m: &Map<String, Value>) -> std::io::Result<()> {
        if let Some(d) = self.path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, crate::plugins::py_json(&json!({"suites": m})))?;
        std::fs::rename(tmp, &self.path)
    }

    pub fn order(&self) -> &[String] {
        &self.order
    }

    fn enabled_in(&self, on: &Map<String, Value>, suite: &str) -> bool {
        suite == self.order[0] || on.get(suite).and_then(Value::as_bool).unwrap_or(true)
    }

    /// 文件里没写的套件（以后新加的）当开着：功能不会自己消失。
    pub fn enabled(&self, suite: &str) -> bool {
        self.enabled_in(&self.state.borrow().on, suite)
    }

    /// 持状态锁期间核验套件开启并执行同步准入（与 set() 的 send_modify 互斥，堵住关停与抢单/起线程之间的竞态窗口）
    pub fn with_enabled<T>(&self, suite: &str, f: impl FnOnce() -> T) -> Option<T> {
        let state = self.state.borrow();
        if !self.enabled_in(&state.on, suite) {
            return None;
        }
        Some(f())
    }

    fn generation_in(&self, state: &State, suite: &str) -> Option<u64> {
        self.enabled_in(&state.on, suite).then(|| state.closed.get(suite).copied().unwrap_or(0))
    }

    pub fn generation(&self, suite: &str) -> Option<u64> {
        self.generation_in(&self.state.borrow(), suite)
    }

    pub async fn wait_enabled(&self, suite: &str) -> u64 {
        let mut rx = self.state.subscribe();
        let state = rx.wait_for(|s| self.enabled_in(&s.on, suite)).await.unwrap();
        self.generation_in(&state, suite).unwrap()
    }

    pub async fn wait_disabled(&self, suite: &str, generation: u64) {
        let _ = self.state.subscribe().wait_for(|s| self.generation_in(s, suite) != Some(generation)).await;
    }

    pub async fn sleep_enabled(&self, suite: &str, generation: u64, delay: Duration) -> bool {
        tokio::select! {
            biased;
            _ = self.wait_disabled(suite, generation) => false,
            _ = tokio::time::sleep(delay) => self.generation(suite) == Some(generation),
        }
    }

    pub async fn repeat(&self, suite: &str, name: &str, first: Duration, every: Duration, job: impl Fn() + Clone + Send + 'static) {
        loop {
            let generation = self.wait_enabled(suite).await;
            let mut delay = first;
            while self.sleep_enabled(suite, generation, delay).await {
                let _ = self.run_job(suite, generation, name, job.clone()).await;
                delay = every;
            }
        }
    }

    /// 已接下的同步任务按原流程结束。关闭和作业准入以同一个状态为准。
    pub async fn run_job<T: Send + 'static>(&self, suite: &str, generation: u64, name: &str,
        job: impl FnOnce() -> T + Send + 'static) -> Option<T> {
        let finished = {
            let state = self.state.borrow();
            if self.generation_in(&state, suite) != Some(generation) { return None; }
            let (done, finished) = tokio::sync::oneshot::channel();
            if let Err(e) = std::thread::Builder::new().name(name.into()).spawn(move || {
                let _ = done.send(job());
            }) {
                eprintln!("{name}：{e}");
                return None;
            }
            finished
        };
        finished.await.ok()
    }

    pub fn set(&self, suite: &str, on: bool) -> Result<(), String> {
        if !self.order.iter().any(|s| s == suite) {
            return Err(format!("没有「{suite}」这个套件"));
        }
        if suite == self.order[0] && !on {
            return Err(format!("「{suite}」不能关"));
        }
        if !self.writable {
            return Err(format!("{} 读不了或格式错误，修好并重启后再改", self.path.display()));
        }
        let _writing = self.writing.lock().unwrap();
        let mut values = self.state.borrow().on.clone();
        let closed = !on && self.enabled_in(&values, suite);
        values.insert(suite.to_string(), json!(on));
        self.save(&values).map_err(|e| format!("写不进 {}：{e}", self.path.display()))?;
        self.state.send_modify(|s| {
            s.on = values;
            if closed { *s.closed.entry(suite.to_string()).or_default() += 1; }
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn background_job_reports_completion_result() {
        let path = std::env::temp_dir().join(format!("bridge-suites-{}", crate::sign::hex(&crate::sign::random(8))));
        let suites = Suites::load(&path, vec!["基础".into()]);
        let generation = suites.wait_enabled("基础").await;
        assert_eq!(suites.run_job("基础", generation, "test-result", || false).await, Some(false));
        assert_eq!(suites.run_job::<()>("基础", generation, "test-panic", || panic!("fixture")).await, None);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn reopening_invalidates_a_listener_that_missed_the_close() {
        let path = std::env::temp_dir().join(format!("bridge-suites-{}", crate::sign::hex(&crate::sign::random(8))));
        let suites = Suites::load(&path, vec!["基础".into(), "机器".into()]);
        suites.set("机器", true).unwrap();
        let generation = suites.generation("机器").unwrap();
        suites.set("机器", false).unwrap();
        suites.set("机器", true).unwrap();
        std::fs::remove_file(path.join("plugins.json")).unwrap();
        std::fs::remove_dir(path).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        rt.block_on(async {
            tokio::time::timeout(Duration::ZERO, suites.wait_disabled("机器", generation)).await.unwrap();
            assert!(suites.sleep_enabled("机器", suites.wait_enabled("机器").await, Duration::ZERO).await);
            assert_eq!(suites.run_job("机器", generation, "test-old-generation", || true).await, None);
        });
    }
}
