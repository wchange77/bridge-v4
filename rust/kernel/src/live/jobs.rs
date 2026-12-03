use std::collections::HashMap;
use std::sync::Arc;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use fancy_regex::Regex;
use serde_json::{Map, Value, json};

use super::{Live, State, arr, field, fmt_dur, number, round, strarg, time_or_null};
use crate::config::truthy;
use crate::kitcall::CallErr;
use crate::py::{self, Fail, Res, py_str};

static JOB_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{8}-\d{6}-[0-9a-f]{3}$").unwrap());
static GPU: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d+(,\d+)*$").unwrap());
static REPO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,99}$").unwrap());

#[derive(Clone)]
struct Previous {
    state: Value,
    pct: Value,
}

#[derive(Default)]
pub(super) struct Jobs {
    pub rows: Option<Map<String, Value>>,
    pub at: f64,
    took: Option<f64>,
    pub seq: u64,
    pub busy: bool,
    again: bool,
    started: f64,
    pub touched: f64,
    prev: HashMap<String, (HashMap<String, Previous>, f64)>,
}

fn arg_list(a: &[&str]) -> Vec<String> { a.iter().map(|s| (*s).into()).collect() }

fn end(state: &str) -> Option<(&'static str, &'static str)> {
    match state {
        "finished" => Some(("ok", "完成")),
        "stopped" => Some(("warn", "已停止")),
        "failed" => Some(("crit", "失败")),
        _ => None,
    }
}

fn quick_end(state: &Value) -> String {
    match state.as_str() {
        Some("failed") => "失败".into(),
        Some("finished") => "结束".into(),
        Some("stopped") => "停了".into(),
        _ => py_str(state),
    }
}

fn tail(s: &str, n: usize) -> String {
    s.chars().skip(s.chars().count().saturating_sub(n)).collect()
}

impl Live {
    pub(crate) fn refresh_bg(self: &Arc<Self>, after_action: bool) {
        let mut st = self.st.lock().unwrap();
        if st.jobs.busy {
            st.jobs.again |= after_action;
            return;
        }
        st.jobs.busy = true;
        drop(st);
        let live = self.clone();
        tokio::task::spawn_blocking(move || live.refresh_started());
    }

    fn refresh_started(&self) {
        struct Done<'a>(Option<&'a Live>);
        impl Drop for Done<'_> {
            fn drop(&mut self) {
                if let Some(live) = self.0 {
                    live.st.lock().unwrap().jobs.busy = false;
                    live.jobs_done.notify_all();
                }
            }
        }
        let mut done = Done(Some(self));
        while self.refresh_once() {}
        done.0 = None;
    }

    fn refresh_once(&self) -> bool {
        let t0 = self.now();
        let (hosts, old) = {
            let st = self.st.lock().unwrap();
            (Self::enabled(&st), st.jobs.rows.clone().unwrap_or_default())
        };
        let rows = self.parallel(&hosts, |h| {
            let result = self.env.call(h, "kit-jobs", &[], 30)
                .map_err(|e| e.text()).and_then(|v| match v {
                    Value::Object(mut m) => {
                        m.insert("ok".into(), json!(true));
                        m.insert("error".into(), Value::Null);
                        Ok(Value::Object(m))
                    }
                    _ => Err(format!("'{}' object has no attribute 'update'", py::py_type(&v))),
                });
            result.unwrap_or_else(|e| {
                let mut m = old.get(h).and_then(Value::as_object).cloned().unwrap_or_default();
                let stale = truthy(m.get("collected_at"));
                m.insert("ok".into(), json!(false));
                m.insert("error".into(), json!(e));
                m.insert("stale".into(), json!(stale));
                Value::Object(m)
            })
        });
        let mut st = self.st.lock().unwrap();
        for (h, d) in &rows {
            if truthy(d.get("ok")) { self.job_events(&mut st, h, arr(&d["jobs"])); }
        }
        st.jobs.rows = Some(rows);
        st.jobs.at = self.now();
        st.jobs.took = Some(round(self.now() - t0, 2));
        st.jobs.started = t0;
        st.jobs.seq = self.bump(&mut st);
        let again = std::mem::take(&mut st.jobs.again);
        st.jobs.busy = again;
        if !again {
            self.jobs_done.notify_all();
        }
        again
    }

    pub(crate) fn jobs_get(&self, force: bool) -> Value {
        let need = self.now() - if force { 0.0 } else { 20.0 };
        let deadline = Instant::now() + Duration::from_secs(90);
        let mut st = self.st.lock().unwrap();
        while Instant::now() < deadline && (st.jobs.rows.is_none() || st.jobs.started < need) {
            if st.jobs.busy {
                st = self.jobs_done.wait_timeout(st, deadline.saturating_duration_since(Instant::now())).unwrap().0;
                continue;
            }
            st.jobs.busy = true;
            drop(st);
            let t = self.now();
            self.refresh_started();
            st = self.st.lock().unwrap();
            if st.jobs.started < t { break; }
        }
        let routes: Map<String, Value> = st.hosts.routes.iter().map(|(h, r)| (h.clone(), json!(r))).collect();
        let empty = Map::new();
        json!({"ok": true, "at": st.jobs.at, "took": st.jobs.took, "hosts": st.jobs.rows.as_ref().unwrap_or(&empty),
             "order": st.order, "routes": routes, "seq": st.jobs.seq})
    }

    pub(super) fn job_events(&self, st: &mut State, host: &str, jobs: &[Value]) {
        let previous = st.jobs.prev.get(host).cloned();
        let mut cur = HashMap::new();
        for j in jobs {
            let Some(id) = j.get("id").map(py_str) else { continue };
            let Some(state) = j.get("state") else { continue };
            let p = &j["progress"]["pct"];
            cur.insert(id.clone(), Previous { state: state.clone(), pct: p.clone() });
            let Some((prev, at)) = &previous else { continue };
            let name = j.get("name").filter(|v| truthy(Some(v))).map_or_else(|| id.clone(), py_str);
            let old = prev.get(&id);
            let word = state.as_str().unwrap_or("");
            let detail = json!({"id": j["id"], "name": name, "state": state, "code": j["code"], "runtime": j["runtime"],
                "last": tail(&strarg(j.get("last")), 200)});
            let mut emit = |level, msg: String| self.note(st, Some(host), level, &msg, Some("job"), None, Some(&detail));
            let title = format!("{host} 长任务「{name}」");
            if old.is_none() && word == "queued" {
                emit("info", format!("{title}排队，第 {} 位（{}）", py_str(&j["position"]), strarg(j.get("waiting"))));
            } else if word == "running" && old.is_none_or(|p| p.state == json!("queued")) {
                let waited = if old.is_some() && truthy(j.get("started")) && truthy(j.get("submitted")) {
                    format!("（排队了 {}）", fmt_dur(number(&j["started"]) - number(&j["submitted"])))
                } else { String::new() };
                let gpu = if truthy(j.get("gpu")) { format!("，GPU {}", py_str(&j["gpu"])) } else { String::new() };
                emit("info", format!("{title}开始{waited}{gpu}"));
            } else if let Some((level, word_zh)) = end(word) {
                if old.map_or(number(&j["ended"]) > at - 120.0, |p| matches!(p.state.as_str(), Some("queued" | "running"))) {
                    let code = if word == "failed" && !j["code"].is_null() { format!("（退出码 {}）", py_str(&j["code"])) } else { String::new() };
                    emit(level, format!("{title}{word_zh}{code}，用时 {}", fmt_dur(number(&j["runtime"]))));
                }
            } else if word == "cancelled" && old.is_some_and(|p| p.state == json!("queued")) {
                emit("warn", format!("{title}排队时取消了"));
            } else if let Some(old) = old.filter(|p| !p.pct.is_null()) && word == "running" && !p.is_null() {
                for mark in [25, 50, 75] {
                    if number(&old.pct) < mark as f64 && mark as f64 <= number(p) {
                        let eta = &j["progress"]["eta"];
                        let eta = if truthy(Some(eta)) { format!("，预计还要 {}", fmt_dur(number(eta))) } else { String::new() };
                        emit("info", format!("{title}进度 {mark}%{eta}"));
                    }
                }
            }
        }
        st.jobs.prev.insert(host.into(), (cur, self.now()));
    }

    fn seen(&self, host: &str, job: &Value) {
        if !truthy(job.get("id")) || !truthy(job.get("state")) { return; }
        if let Some((prev, _)) = self.st.lock().unwrap().jobs.prev.get_mut(host) {
            prev.insert(py_str(&job["id"]), Previous { state: job["state"].clone(), pct: job["progress"]["pct"].clone() });
        }
    }

    pub(super) fn job_history(&self, since: Option<&str>) -> Res<Value> {
        let mut st = self.st.lock().unwrap();
        st.jobs.touched = self.now();
        let since = since.map(|s| {
            if s.is_empty() || !s.chars().all(|c| c.is_numeric()) { return Err(Fail::value("since 要是数字")); }
            match py::py_int(&json!(s)) {
                Ok(n) => Ok(n.max(0) as u64),
                Err(_) if s.bytes().all(|b| b.is_ascii_digit()) => Ok(u64::MAX),
                Err(e) => Err(e),
            }
        }).transpose()?;
        let events: Vec<&Value> = st.events.iter().filter(|e| e["kind"] == json!("job") &&
            since.is_some_and(|s| e["seq"].as_u64().unwrap_or(0) > s)).collect();
        Ok(json!({"ok": true, "seq": st.seq, "events": events, "jobs_at": time_or_null(st.jobs.at)}))
    }

    pub(super) fn notify_info(&self) -> Value {
        let Some(cfg) = py::load_json(&self.kit.join("net/notify.json")) else {
            return json!({"ok": false, "error": "agent-kit 里还没有 net/notify.json（手机通知还没配置）"});
        };
        let raw_url = strarg(cfg.get("url"));
        let url = raw_url.trim_end_matches('/');
        let topic = strarg(cfg.get("topic"));
        let ts = strarg(cfg.get("tailscale_url"));
        let ts = ts.trim_end_matches('/');
        let ok = !url.is_empty() && !topic.is_empty();
        json!({"ok": ok, "url": url, "topic": topic, "subscribe": ok.then(|| format!("{url}/{topic}")),
            "tailscale": (!ts.is_empty() && !topic.is_empty()).then(|| format!("{ts}/{topic}"))})
    }

    fn invoke(&self, host: &str, tool: &str, args: &[String], secs: u64, prefix: &str) -> Res<Value> {
        self.env.call(host, tool, args, secs).map_err(|e| match e {
            CallErr::Value(s) => Fail::value(s),
            CallErr::Runtime(s) => Fail::value(format!("{prefix}{s}")),
        })
    }

    fn id_ok(id: &str) -> Res<()> {
        if JOB_ID.is_match(id).unwrap_or(false) { Ok(()) } else { Err(Fail::value("任务 id 不对")) }
    }

    pub(super) fn job_target(&self, b: &Map<String, Value>) -> Res<Option<Value>> {
        let host = field(b, "host");
        let id = field(b, "id");
        self.check_host(&host)?;
        Self::id_ok(&id)?;
        let recent = self.invoke(&host, "kit-jobs", &[], 30, "")?;
        if let Some(job) = arr(&recent["jobs"]).iter().find(|j| j["id"] == id) {
            return Ok(Some(job.clone()));
        }
        let all = self.invoke(&host, "kit-job", &arg_list(&["list", "--all", "--json"]), 30, "")?;
        Ok(arr(&all["jobs"]).iter().find(|j| j["id"] == id).cloned())
    }

    pub(super) fn job_log(&self, host: &str, id: &str, n: &str) -> Res<Value> {
        self.check_host(host)?;
        Self::id_ok(id)?;
        let n = if n.is_empty() { 200 } else { py::py_int(&json!(n)).map_err(|_| Fail::value("n 要是行数"))?.clamp(1, 2000) };
        let r = self.invoke(host, "kit-job", &arg_list(&["log", id, "-n", &n.to_string(), "--json"]), 30, "")?;
        let lines = r.get("lines").filter(|v| truthy(Some(v))).cloned().unwrap_or(json!([]));
        Ok(json!({"ok": true, "host": host, "id": id, "state": r["state"], "lines": lines}))
    }

    pub(crate) fn post(self: &Arc<Self>, path: &str, b: &Map<String, Value>, ip: &str) -> Res<Value> {
        let (r, refresh) = self.post_action(path, b, ip)?;
        if refresh { self.refresh_bg(true); }
        Ok(r)
    }

    pub(super) fn post_action(&self, path: &str, b: &Map<String, Value>, ip: &str) -> Res<(Value, bool)> {
        let host = field(b, "host");
        if !matches!(path, "/api/jobs" | "/api/jobs/stop" | "/api/jobs/submit" | "/api/jobs/rerun" | "/api/jobs/prepare" | "/api/jobs/memstop") {
            return Err(Fail::value("没有这个接口"));
        }
        self.check_host(&host)?;
        let res = match path {
            "/api/jobs" => self.start_job(&host, b, ip),
            "/api/jobs/submit" => self.submit_job(&host, b, ip),
            "/api/jobs/rerun" => self.rerun_job(&host, &field(b, "id"), ip),
            "/api/jobs/stop" => self.stop_job(&host, &field(b, "id"), ip),
            "/api/jobs/prepare" => return self.prepare_job(&host, &field(b, "repo"), ip).map(|r| (r, false)),
            _ => return self.mem_stop(&host, b, ip).map(|r| (r, false)),
        };
        res.map(|r| (r, true))
    }

    fn start_job(&self, host: &str, b: &Map<String, Value>, ip: &str) -> Res<Value> {
        let [cmd, name, cwd] = ["cmd", "name", "cwd"].map(|k| field(b, k));
        let gpu = b.get("gpu").filter(|v| !v.is_null()).map_or_else(String::new, py_str);
        let gpu = py::strip(&gpu);
        if cmd.is_empty() { return Err(Fail::value("要填命令")); }
        if lengths(&[(&cmd, 4000), (&cwd, 500), (&name, 80)]) { return Err(Fail::value("命令、目录或名称太长")); }
        if multilines(&[&cmd, &cwd, &name]) { return Err(Fail::value("命令、目录、名称都只能是一行")); }
        if !gpu.is_empty() && !GPU.is_match(gpu).unwrap_or(false) { return Err(Fail::value("GPU 要写成 0 或 0,1 这样的编号")); }
        let mut args = arg_list(&["run", "--json", "--shell", "--cwd", if cwd.is_empty() { "~" } else { &cwd }]);
        push_arg(&mut args, "--name", &name);
        push_arg(&mut args, "--gpu", gpu);
        args.extend(["--".into(), cmd]);
        let job = self.invoke(host, "kit-job", &args, 60, "没启动起来：")?;
        require_id(&job, "没启动起来")?;
        let ok = job["state"] == "running";
        let mut msg = format!("{ip} 在 {host} 启动长任务「{}」", py_str(&job["name"]));
        if !ok { msg.push_str(&format!("，但马上就{}了", quick_end(&job["state"]))); }
        Ok(self.launched(host, ip, if ok { "info" } else { "crit" }, &msg, job))
    }

    fn submit_job(&self, host: &str, b: &Map<String, Value>, ip: &str) -> Res<Value> {
        let [cmd, cwd, name, env, sync_in, sync_out] = ["cmd", "cwd", "name", "env", "sync_in", "sync_out"].map(|k| field(b, k));
        if cmd.is_empty() { return Err(Fail::value("要填命令")); }
        if cwd.is_empty() { return Err(Fail::value("要填工作目录")); }
        if lengths(&[(&cmd, 4000), (&cwd, 500), (&name, 80), (&env, 500), (&sync_in, 500), (&sync_out, 500)]) {
            return Err(Fail::value("命令、目录、名称、环境或同步路径太长"));
        }
        if multilines(&[&cmd, &cwd, &name, &env, &sync_in, &sync_out]) { return Err(Fail::value("每一项都只能是一行")); }
        let default = json!(1);
        let n = b.get("gpus").unwrap_or(&default);
        let g = if n.is_i64() || n.is_u64() || n.is_string() { py::py_int(n).ok() } else { None };
        let g = g.filter(|x| (0..=8).contains(x) && py::strip(&py_str(n)).chars().all(|ch| ch.is_numeric()))
            .ok_or_else(|| Fail::value("GPU 数要是 0–8 的整数"))?;
        let hosts = self.hosts();
        for (v, label) in [(&sync_in, "输入数据"), (&sync_out, "结果回传")] {
            if !v.is_empty() && !v.split_once(':').is_some_and(|(h, p)| hosts.has(h) && !py::strip(p).is_empty()) {
                return Err(Fail::value(format!("{label}要写成 机器:路径，机器是 {} 之一", hosts.names().join("、"))));
            }
        }
        let mut args = arg_list(&["submit", "--json", "--shell", "--cwd", &cwd, "--gpus", &g.to_string()]);
        for (k, v) in [("--name", &name), ("--env", &env), ("--sync-in", &sync_in), ("--sync-out", &sync_out)] {
            push_arg(&mut args, k, v);
        }
        args.extend(["--".into(), cmd]);
        let j = self.invoke(host, "kit-job", &args, 90, "没提交上：")?;
        require_id(&j, "没提交上")?;
        let title = format!("{ip} 在 {host} 提交长任务「{}」", j.get("name").filter(|v| truthy(Some(v))).map_or(name, py_str));
        let (level, msg) = match j["state"].as_str() {
            Some("queued") => ("info", format!("{title}，排队第 {} 位（{}）", py_str(&j["position"]), strarg(j.get("waiting")))),
            Some("running") => {
                let gpu = if truthy(j.get("gpu")) { format!("（GPU {}）", py_str(&j["gpu"])) } else { String::new() };
                ("info", format!("{title}，已开始{gpu}"))
            }
            _ => ("crit", format!("{title}，但马上就{}了", quick_end(&j["state"]))),
        };
        Ok(self.launched(host, ip, level, &msg, j))
    }

    fn rerun_job(&self, host: &str, id: &str, ip: &str) -> Res<Value> {
        Self::id_ok(id)?;
        let j = self.invoke(host, "kit-job", &arg_list(&["rerun", id, "--json"]), 90, "没重跑起来：")?;
        require_id(&j, "没重跑起来")?;
        let (level, how) = match j["state"].as_str() {
            Some("queued") => ("info", format!("排队第 {} 位", py_str(&j["position"]))),
            Some("running") => ("info", "已开始".into()),
            _ => ("crit", "但马上就结束了".into()),
        };
        let msg = format!("{ip} 在 {host} 重跑长任务「{}」，{how}", py_str(&j["name"]));
        Ok(self.launched(host, ip, level, &msg, j))
    }

    fn launched(&self, host: &str, ip: &str, level: &str, msg: &str, j: Value) -> Value {
        self.event(Some(host), level, msg, Some("job"), Some(ip));
        self.seen(host, &j);
        json!({"ok": true, "host": host, "job": j})
    }

    fn stop_job(&self, host: &str, id: &str, ip: &str) -> Res<Value> {
        Self::id_ok(id)?;
        let r = self.invoke(host, "kit-job", &arg_list(&["stop", id, "--json"]), 60, "没停下来：")?;
        let msg = if r["state"] == "cancelled" {
            self.seen(host, &json!({"id": id, "state": "cancelled"}));
            format!("{ip} 取消了 {host} 上排队中的长任务 {id}")
        } else { format!("{ip} 停止了 {host} 上的长任务 {id}") };
        self.event(Some(host), "warn", &msg, Some("job"), Some(ip));
        Ok(json!({"ok": true, "host": host, "result": r}))
    }

    fn prepare_job(&self, host: &str, repo: &str, ip: &str) -> Res<Value> {
        if repo.contains("..") || !REPO.is_match(repo).unwrap_or(false) {
            return Err(Fail::value("仓库名只能有字母、数字、点、下划线、连字符"));
        }
        let r = self.invoke(host, "kit-job", &arg_list(&["workdir", repo, "--json"]), 900, "没准备好工作目录：")?;
        if r["action"] == "cloned" {
            self.event(Some(host), "info", &format!("{ip} 把正本 {repo} 克隆到了 {host}:{}", py_str(&r["path"])), Some("job"), Some(ip));
        }
        Ok(json!({"ok": true, "host": host, "workdir": r}))
    }

    fn mem_stop(&self, host: &str, b: &Map<String, Value>, ip: &str) -> Res<Value> {
        let pid = b.get("pid").filter(|v| (v.is_i64() || v.is_u64() || v.is_boolean()) && number(v) > 0.0);
        let started = b.get("start").filter(|v| (v.is_number() || v.is_boolean()) && number(v) >= 0.0);
        let (Some(pid), Some(started)) = (pid, started) else { return Err(Fail::value("pid、start 要是数字")); };
        let pid = py_str(pid);
        let mut args = arg_list(&["stop", &pid, "--start", &py::py_int(started)?.to_string()]);
        if truthy(b.get("force")) { args.push("--force".into()); }
        args.push("--json".into());
        let r = self.invoke(host, "kit-mem", &args, 60, "没结束：")?;
        if ["ok", "gone", "name"].iter().all(|k| truthy(r.get(*k))) {
            let force = if truthy(r.get("forced")) { "，强制" } else { "" };
            self.event(Some(host), "warn", &format!("{ip} 结束了 {host} 上的 {}（进程 {pid}{force}）", py_str(&r["name"])), Some("mem"), Some(ip));
        }
        Ok(r)
    }
}

fn require_id(job: &Value, err: &str) -> Res<()> {
    if truthy(job.get("id")) { Ok(()) } else { Err(Fail::value(format!("{err}：kit-job 没有返回任务 id"))) }
}
fn lengths(fields: &[(&str, usize)]) -> bool { fields.iter().any(|(s, n)| s.chars().count() > *n) }
fn multilines(fields: &[&str]) -> bool { fields.iter().any(|s| s.contains(['\r', '\n', '\0'])) }
fn push_arg(args: &mut Vec<String>, flag: &str, val: &str) {
    if !val.is_empty() { args.extend([flag.into(), val.into()]); }
}
