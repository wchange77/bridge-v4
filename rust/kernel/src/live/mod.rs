//! 实时页、长任务和监控（live.py）。
mod jobs;
mod http;
mod pulse;
mod stream;
mod tasks;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::sync::atomic::AtomicBool;

use serde_json::{Map, Value, json};
use tokio::sync::watch;

use crate::config::{Config, truthy};
use crate::kitcall::{CallErr, Hosts};
use crate::py::{self, Fail, Res, py_str};

const HISTORY: f64 = 600.0;
const EVENTS: usize = 200;

pub(crate) trait Env: Send + Sync {
    fn hosts(&self) -> Hosts;
    fn argv(&self, host: &str, tool: &str, args: &[String]) -> Result<Vec<String>, CallErr>;
    fn call(&self, host: &str, tool: &str, args: &[String], timeout: u64) -> Result<Value, CallErr>;
    fn text(&self, b: &[u8]) -> String;
    fn now(&self) -> f64 { crate::sign::now_f64() }
}

struct AgentKit {
    kernel: std::sync::Weak<crate::Kernel>,
    rt: tokio::runtime::Handle,
}

impl AgentKit {
    fn kernel(&self) -> Result<Arc<crate::Kernel>, CallErr> {
        self.kernel.upgrade().ok_or_else(|| CallErr::Runtime("实时页已停止".into()))
    }
}

impl Env for AgentKit {
    fn hosts(&self) -> Hosts { self.kernel().map_or_else(|_| Hosts::default(), |k| k.remote.kc.hosts()) }
    fn argv(&self, host: &str, tool: &str, args: &[String]) -> Result<Vec<String>, CallErr> {
        self.kernel()?.remote.kc.argv(host, tool, args)
    }
    fn call(&self, host: &str, tool: &str, args: &[String], timeout: u64) -> Result<Value, CallErr> {
        let k = self.kernel()?;
        k.remote.kc.call(host, tool, args, timeout, &|b| k.decode_kit_error(&self.rt, b))
    }
    fn text(&self, b: &[u8]) -> String {
        let kernel = self.kernel.upgrade();
        if let Ok(s) = std::str::from_utf8(b) { return s.to_string(); }
        kernel.map_or_else(|| String::from_utf8_lossy(b).into_owned(), |k| k.decode_kit_error(&self.rt, b))
    }
}

pub(crate) struct Live {
    env: Arc<dyn Env>,
    kit: PathBuf,
    hub: String,
    hub_local: bool,
    interval: f64,
    linger: f64,
    st: Mutex<State>,
    change: watch::Sender<u64>,
    jobs_done: Condvar,
    jobs_audit: Mutex<()>,
    started: AtomicBool,
    tasks: Mutex<tasks::Tasks>,
}

#[derive(Default)]
struct State {
    seq: u64,
    nodes: HashMap<String, Node>,
    hosts: Hosts,
    order: Vec<String>,
    hosts_at: f64,
    events: VecDeque<Value>,
    clients: usize,
    left_at: f64,
    touched: f64,
    jobs: jobs::Jobs,
}

struct Node {
    state: &'static str,
    since: f64,
    error: Option<String>,
    last: Value,
    last_line: f64,
    hist: VecDeque<Value>,
    seq: u64,
    flag_at: HashMap<String, f64>,
    busy: HashMap<String, bool>,
}

impl Node {
    fn new(now: f64) -> Self {
        Self { state: "idle", since: now, error: None, last: Value::Null, last_line: 0.0,
               hist: VecDeque::new(), seq: 0, flag_at: HashMap::new(), busy: HashMap::new() }
    }

    fn view(&self, route: &str, hist: bool) -> Value {
        let mut v = json!({"state": self.state, "since": self.since, "error": self.error, "route": route,
            "last": self.last, "at": time_or_null(self.last_line)});
        if hist { v["hist"] = json!(self.hist); }
        v
    }
}

fn arr(v: &Value) -> &[Value] { v.as_array().map_or(&[], Vec::as_slice) }
fn time_or_null(t: f64) -> Value { json!((t != 0.0).then_some(t)) }
fn strarg(v: Option<&Value>) -> String { v.filter(|x| truthy(Some(x))).map_or(String::new(), py_str) }
fn field(b: &Map<String, Value>, key: &str) -> String { py::strip(&strarg(b.get(key))).to_string() }
fn number(v: &Value) -> f64 { py::num_or0(Some(v)) }
fn round(n: f64, decimals: usize) -> f64 { format!("{n:.decimals$}").parse().unwrap_or(n) }

fn fmt_dur(s: f64) -> String {
    let s = s as i64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) }
    else { format!("{}:{:02}", s.div_euclid(60), s.rem_euclid(60)) }
}

impl Live {
    pub(crate) fn from_kernel(k: &Arc<crate::Kernel>) -> Arc<Self> {
        let kit = &k.remote.kc;
        let (hub, hub_local) = (kit.hub.clone(), kit.hub_local);
        let env = AgentKit { kernel: Arc::downgrade(k), rt: tokio::runtime::Handle::current() };
        Self::new(&k.cfg, k.filter.kit.clone(), hub, hub_local, Arc::new(env))
    }

    fn new(cfg: &Config, kit: PathBuf, hub: String, hub_local: bool, env: Arc<dyn Env>) -> Arc<Self> {
        let config_number = |k, d| cfg.get(k).and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|x| py::py_float_parse(x).ok())))
            .filter(|v| v.is_finite()).unwrap_or(d);
        Arc::new(Self { env, kit, hub, hub_local, interval: config_number("live_interval", 5.0).max(1.0),
            linger: config_number("live_linger", 120.0), st: Mutex::default(), change: watch::channel(0).0,
            jobs_done: Condvar::new(), jobs_audit: Mutex::default(), started: AtomicBool::new(false), tasks: Mutex::default() })
    }

    fn now(&self) -> f64 { self.env.now() }

    fn bump(&self, st: &mut State) -> u64 {
        st.seq += 1;
        self.change.send_replace(st.seq);
        st.seq
    }

    fn load_hosts(&self) {
        let hosts = self.env.hosts();
        let now = self.now();
        let mut st = self.st.lock().unwrap();
        let mut names = hosts.names();
        names.sort_by_key(|h| h != &self.hub);
        for h in &names {
            st.nodes.entry(h.clone()).or_insert_with(|| Node::new(now));
        }
        st.hosts = hosts;
        st.order = names;
        st.hosts_at = now;
    }

    pub(crate) fn hosts(&self) -> Hosts {
        self.st.lock().unwrap().hosts.clone()
    }

    fn hosts_view(&self) -> Value {
        let st = self.st.lock().unwrap();
        let cmds: Map<String, Value> = st.hosts.cmds.iter().map(|(host, cmd)| (host.clone(), json!(cmd))).collect();
        let routes: Map<String, Value> = st.hosts.routes.iter().map(|(host, route)| (host.clone(), json!(route))).collect();
        json!({"cmds": cmds, "order": st.order, "routes": routes})
    }

    pub(crate) fn jobs_cached(&self) -> Value {
        let st = self.st.lock().unwrap();
        json!({"jobs": st.jobs.rows, "jobs_at": st.jobs.at, "jobs_busy": st.jobs.busy})
    }

    fn enabled(st: &State) -> Vec<String> {
        st.order.iter().filter(|h| st.hosts.route(h) != "off").cloned().collect()
    }

    fn wanted(&self, st: &State, now: f64) -> bool {
        self.hub_local || st.clients > 0 || now - st.left_at.max(st.touched) < self.linger
    }

    pub(crate) fn touch(&self) {
        self.st.lock().unwrap().touched = self.now();
    }

    fn note(&self, st: &mut State, host: Option<&str>, level: &str, msg: &str, kind: Option<&str>, by: Option<&str>, job: Option<&Value>) {
        let seq = self.bump(st);
        let mut v = json!({"seq": seq, "ts": self.now(), "host": host, "level": level, "text": msg, "kind": kind, "by": by});
        if let Some(j) = job.filter(|v| truthy(Some(v))) { v["job"] = j.clone(); }
        if st.events.len() == EVENTS { st.events.pop_front(); }
        st.events.push_back(v);
    }

    pub(crate) fn event(&self, host: Option<&str>, level: &str, msg: &str, kind: Option<&str>, by: Option<&str>) {
        self.note(&mut self.st.lock().unwrap(), host, level, msg, kind, by, None);
    }

    pub(crate) fn snapshot(&self) -> Value {
        let st = self.st.lock().unwrap();
        let now = self.now();
        let nodes: Map<String, Value> = st.order.iter().map(|h| (h.clone(), st.nodes[h].view(st.hosts.route(h), true))).collect();
        let evs: Vec<_> = st.events.iter().skip(st.events.len().saturating_sub(100)).collect();
        json!({"ok": true, "now": now, "seq": st.seq, "interval": self.interval, "hub": self.hub, "hub_local": self.hub_local,
           "hosts": st.order, "nodes": nodes, "events": evs, "jobs_seq": st.jobs.seq, "streaming": self.wanted(&st, now),
           "clients": st.clients, "error": st.hosts.error})
    }

    fn delta(&self, since: u64) -> Value {
        let st = self.st.lock().unwrap();
        let now = self.now();
        let nodes: Map<String, Value> = st.order.iter().filter(|h| st.nodes[*h].seq > since)
            .map(|h| (h.clone(), st.nodes[h].view(st.hosts.route(h), false))).collect();
        let evs: Vec<_> = st.events.iter().filter(|e| e["seq"].as_u64().unwrap_or(0) > since).collect();
        json!({"seq": st.seq, "now": now, "jobs_seq": st.jobs.seq, "streaming": self.wanted(&st, now), "nodes": nodes, "events": evs})
    }

    pub(crate) fn get(&self, path: &str, q: &Map<String, Value>) -> Res<Option<Value>> {
        let s = |k| q.get(k).and_then(Value::as_str).unwrap_or("");
        let body = match path {
            "/api/live" => {
                if !q.contains_key("peek") { self.touch(); }
                self.snapshot()
            }
            "/api/live/tasks" => {
                self.st.lock().unwrap().jobs.touched = self.now();
                self.tasks()
            }
            "/api/live/memory" => self.host_views("kit-mem", &["top".into(), "--json".into()], 60, "mem"),
            "/api/live/ondemand" => self.host_views("kit-ondemand", &["status".into(), "--json".into()], 40, "ondemand"),
            "/api/jobs" => {
                self.touch();
                self.jobs_get(q.contains_key("force"))
            }
            "/api/jobs/log" => self.job_log(s("host"), s("id"), s("n"))?,
            "/api/jobs/events" => self.job_history(q.get("since").and_then(Value::as_str))?,
            "/api/jobs/notify" => self.notify_info(),
            _ => return Ok(None),
        };
        Ok(Some(body))
    }

    fn host_views(&self, tool: &str, args: &[String], timeout: u64, key: &str) -> Value {
        let hs = Self::enabled(&self.st.lock().unwrap());
        let now = self.now();
        let rows = self.parallel(&hs, |h| self.env.call(h, tool, args, timeout)
            .unwrap_or_else(|e| json!({"ok": false, "error": e.text()})));
        let mut out = json!({"ok": true, "now": now, "hosts": hs});
        out[key] = json!(rows);
        out
    }

    fn parallel(&self, hs: &[String], f: impl Fn(&str) -> Value + Sync) -> Map<String, Value> {
        std::thread::scope(|s| {
            let children: Vec<_> = hs.iter().map(|h| (h, s.spawn(|| f(h)))).collect();
            children.into_iter().map(|(h, t)| (h.clone(), t.join()
                .unwrap_or_else(|_| json!({"ok": false, "error": "远端工具线程异常"})))).collect()
        })
    }

    fn check_host(&self, host: &str) -> Res<()> {
        if self.st.lock().unwrap().hosts.route(host) == "off" {
            return Err(Fail::value(format!("没有这台机器或它没有接入：{host}")));
        }
        Ok(())
    }
}
