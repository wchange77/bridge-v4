use std::collections::{HashMap, VecDeque};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::{Instant, MissedTickBehavior};

use super::{HISTORY, Live, Node, arr, fmt_dur, number, round};
use crate::config::truthy;
use crate::py::{self, py_str};

pub(crate) struct Runner {
    stop: watch::Sender<bool>,
    manager: Option<JoinHandle<()>>,
}

impl Runner {
    pub(crate) async fn stop(mut self) {
        self.stop.send_replace(true);
        if let Some(task) = self.manager.take() { let _ = task.await; }
    }
}

impl Drop for Runner {
    fn drop(&mut self) { self.stop.send_replace(true); }
}

type Pump = (watch::Sender<bool>, JoinHandle<()>);
const MAX_LINE: u64 = 1 << 20;

async fn wait_deadline(at: Option<Instant>) {
    if let Some(at) = at { tokio::time::sleep_until(at).await; }
    else { std::future::pending::<()>().await; }
}

impl Live {
    /// 启动时读机器表，退出时关掉并收回自己的 kit-pulse 子进程。
    pub(crate) async fn start(self: &Arc<Self>) -> Option<Runner> {
        if self.started.swap(true, Ordering::AcqRel) { return None; }
        let live = self.clone();
        if tokio::task::spawn_blocking(move || live.load_hosts()).await.is_err() {
            self.started.store(false, Ordering::Release);
            return None;
        }
        let (stop, rx) = watch::channel(false);
        let live = self.clone();
        let manager = tokio::spawn(async move {
            struct Reset<'a>(&'a AtomicBool);
            impl Drop for Reset<'_> {
                fn drop(&mut self) { self.0.store(false, Ordering::Release); }
            }
            let _started = Reset(&live.started);
            live.clone().manage(rx).await;
        });
        Some(Runner { stop, manager: Some(manager) })
    }

    pub(crate) async fn watch_suite(self: Arc<Self>, k: Arc<crate::Kernel>, mut running: Option<(u64, Runner)>, mut shutdown: watch::Receiver<bool>) {
        let suite = k.registry.suite("live").unwrap();
        loop {
            let (generation, runner) = match running.take() {
                Some((generation, runner)) => (generation, Some(runner)),
                None => {
                    let generation = tokio::select! {
                        biased;
                        _ = shutdown.wait_for(|closed| *closed) => break,
                        current = k.suites.wait_enabled(suite) => current,
                    };
                    let runner = self.start().await;
                    if runner.is_none() { eprintln!("实时页采样管理器没起来"); }
                    (generation, runner)
                }
            };
            let closing = tokio::select! {
                biased;
                _ = shutdown.wait_for(|closed| *closed) => true,
                _ = k.suites.wait_disabled(suite, generation) => false,
            };
            if let Some(runner) = runner { runner.stop().await; }
            if closing { break; }
        }
    }

    async fn manage(self: Arc<Self>, mut stop: watch::Receiver<bool>) {
        let mut pumps: HashMap<String, Pump> = HashMap::new();
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        while !*stop.borrow() {
            tokio::select! {
                _ = stop.changed() => break,
                _ = tick.tick() => {}
            }
            if self.now() - self.st.lock().unwrap().hosts_at > 300.0 {
                let live = self.clone();
                if tokio::task::spawn_blocking(move || live.load_hosts()).await.is_err() {
                    self.event(None, "info", "实时页后台出错：机器表刷新异常", None, None);
                    continue;
                }
            }
            let (enabled, refresh) = {
                let st = self.st.lock().unwrap();
                let now = self.now();
                let want = self.wanted(&st, now);
                let enabled = if want { Live::enabled(&st) } else { vec![] };
                let refresh = (want || now - st.jobs.touched < 150.0) && !st.jobs.busy
                    && now - st.jobs.at > if st.clients > 0 { 20.0 } else { 60.0 };
                (enabled, refresh)
            };
            pumps.retain(|_, (_, task)| !task.is_finished());
            for (h, (signal, _)) in &pumps {
                if !enabled.contains(h) { signal.send_replace(true); }
            }
            for host in enabled {
                pumps.entry(host.clone()).or_insert_with(|| {
                    let live = self.clone();
                    let (signal, rx) = watch::channel(false);
                    (signal, tokio::spawn(async move { live.pump(&host, rx).await }))
                });
            }
            if refresh { self.refresh_bg(false); }
        }
        for (signal, _) in pumps.values() { signal.send_replace(true); }
        for (_, (_, task)) in pumps { let _ = task.await; }
    }

    async fn pump(self: &Arc<Self>, host: &str, mut stop: watch::Receiver<bool>) {
        let mut backoff = 2;
        let stale = Duration::try_from_secs_f64((3.0 * self.interval).max(self.interval + 20.0)).ok();
        while !*stop.borrow() {
            self.set_state(host, "connecting", None);
            let env = self.env.clone();
            let target = host.to_string();
            let args = vec!["--interval".into(), py::py_general(self.interval)];
            let argv = tokio::task::spawn_blocking(move || env.argv(&target, "kit-pulse", &args));
            let reason = tokio::select! {
                _ = stop.changed() => break,
                result = argv => match result {
                    Ok(Ok(argv)) if !argv.is_empty() => self.read_pulse(host, &argv, &mut stop, &mut backoff, stale).await,
                    Ok(Err(e)) => Some(e.text()),
                    _ => Some("kit-pulse 没有启动命令".into()),
                }
            };
            if *stop.borrow() { break; }
            if let Some(why) = reason {
                self.down(host, &why);
            }
            tokio::select! {
                _ = stop.changed() => break,
                _ = tokio::time::sleep(Duration::from_secs(backoff)) => {}
            }
            backoff = (2 * backoff).min(60);
        }
        self.set_state(host, "idle", None);
    }

    pub(super) async fn read_pulse(&self, host: &str, argv: &[String], stop: &mut watch::Receiver<bool>, backoff: &mut u64,
        stale: Option<Duration>) -> Option<String> {
        let mut p = match Command::new(&argv[0]).args(&argv[1..]).stdin(Stdio::null())
            .stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true).spawn() {
            Ok(p) => p,
            Err(e) => return Some(e.to_string()),
        };
        let stderr = p.stderr.take().unwrap();
        let env = self.env.clone();
        let mut err = tokio::spawn(async move {
            let mut r = BufReader::new(stderr);
            let mut raw = vec![];
            let mut lines = VecDeque::new();
            while (&mut r).take(MAX_LINE).read_until(b'\n', &mut raw).await.unwrap_or(0) > 0 {
                if raw.len() as u64 == MAX_LINE && !raw.ends_with(b"\n") { break; }
                let env = env.clone();
                let buf = std::mem::take(&mut raw);
                let s = tokio::task::spawn_blocking(move || env.text(&buf)).await.unwrap_or_default();
                let s = py::strip(&s);
                if !s.is_empty() && !s.starts_with("Warning: Permanently added") && !s.starts_with("**") {
                    let tail: String = s.chars().skip(s.chars().count().saturating_sub(300)).collect();
                    if lines.len() == 6 { lines.pop_front(); }
                    lines.push_back(tail);
                }
            }
            lines.pop_back()
        });
        let mut r = BufReader::new(p.stdout.take().unwrap());
        let mut raw = vec![];
        let deadline = |last: Instant| stale.and_then(|d| last.checked_add(d));
        let mut last = Instant::now();
        let mut reason = loop {
            tokio::select! {
                _ = stop.changed() => {
                    let _ = p.start_kill();
                    break None;
                }
                _ = wait_deadline(deadline(last)) => {
                    let _ = p.start_kill();
                    break Some(format!("超过 {} 秒没有新数据", last.elapsed().as_secs()));
                }
                read = async { (&mut r).take(MAX_LINE).read_until(b'\n', &mut raw).await } => {
                    if read.unwrap_or(0) == 0 { break None; }
                    if raw.len() as u64 == MAX_LINE && !raw.ends_with(b"\n") {
                        break Some("采样输出单行超过上限".into());
                    }
                    if let Ok(row) = serde_json::from_slice::<Value>(&raw) && row.get("ts").is_some() {
                        self.sample(host, row);
                        *backoff = 2;
                        last = Instant::now();
                    }
                    raw.clear();
                }
            }
        };
        let status = if *stop.borrow() || reason.is_some() {
            let _ = p.start_kill();
            p.wait().await
        } else {
            tokio::select! {
                status = p.wait() => status,
                _ = stop.changed() => { let _ = p.start_kill(); p.wait().await },
                _ = wait_deadline(deadline(last)) => {
                    reason = Some(format!("超过 {} 秒没有新数据", last.elapsed().as_secs()));
                    let _ = p.start_kill();
                    p.wait().await
                }
            }
        };
        let code = status.ok().and_then(|s| crate::platform::exit_code(&s));
        let err_line = match tokio::time::timeout(Duration::from_secs(1), &mut err).await {
            Ok(result) => result.ok().flatten(),
            Err(_) => { err.abort(); None },
        };
        if *stop.borrow() { None }
        else { reason.or(err_line).or_else(|| Some(format!("连接结束（退出码 {}）", code.map_or_else(|| "None".into(), |n| n.to_string())))) }
    }

    pub(super) fn set_state(&self, host: &str, state: &'static str, error: Option<String>) {
        let mut st = self.st.lock().unwrap();
        let Some(n) = st.nodes.get_mut(host) else { return };
        if state == "connecting" && n.state == "offline" { return; }
        if n.state != state { n.since = self.now(); }
        if (n.state, &n.error) != (state, &error) {
            n.state = state;
            n.error = error;
            let seq = self.bump(&mut st);
            st.nodes.get_mut(host).unwrap().seq = seq;
        }
    }

    pub(super) fn down(&self, host: &str, reason: &str) {
        let mut st = self.st.lock().unwrap();
        let Some(n) = st.nodes.get_mut(host) else { return };
        let was = n.state;
        if was != "offline" { n.since = self.now(); }
        n.state = "offline";
        n.error = Some(reason.into());
        let seq = self.bump(&mut st);
        st.nodes.get_mut(host).unwrap().seq = seq;
        if was != "offline" {
            let action = if was == "online" { "掉线" } else { "连不上" };
            self.note(&mut st, Some(host), "crit", &format!("{host} {action}：{reason}"), None, None, None);
        }
    }

    pub(super) fn sample(&self, host: &str, row: Value) {
        let now = self.now();
        let g = arr(&row["gpus"]);
        let gm: Vec<_> = g.iter().map(|x| (!x["mem_used"].is_null() && truthy(x.get("mem_total")))
            .then(|| round(100.0 * number(&x["mem_used"]) / number(&x["mem_total"]), 1))).collect();
        let c = json!({"ts": row["ts"], "cpu": row["cpu_pct"], "mem": row["mem_pct"], "rx": row["net_rx"], "tx": row["net_tx"],
            "dr": row["disk_read"], "dw": row["disk_write"], "g": g.iter().map(|x| &x["util"]).collect::<Vec<_>>(), "gm": gm});
        let mut st = self.st.lock().unwrap();
        let Some(n) = st.nodes.get_mut(host) else { return };
        let (was, since) = (n.state, n.since);
        n.last = row.clone();
        n.last_line = now;
        let size = (HISTORY / self.interval) as usize + 2;
        if n.hist.len() == size { n.hist.pop_front(); }
        n.hist.push_back(c.clone());
        if was != "online" {
            n.state = "online";
            n.error = None;
            n.since = now;
        }
        let alerts = watch_sample(n, host, &row, &c, now);
        let seq = self.bump(&mut st);
        st.nodes.get_mut(host).unwrap().seq = seq;
        if was == "offline" {
            self.note(&mut st, Some(host), "ok", &format!("{host} 恢复在线（断了 {}）", fmt_dur(now - since)), None, None, None);
        }
        for (level, msg) in alerts { self.note(&mut st, Some(host), level, &msg, None, None, None); }
    }
}

fn fmt_rate(mut n: f64) -> String {
    for unit in ["B", "KB", "MB", "GB"] {
        if n < 1024.0 || unit == "GB" {
            return if unit == "B" { format!("{n:.0} B/s") } else { format!("{n:.1} {unit}/s") };
        }
        n /= 1024.0;
    }
    unreachable!()
}

fn network(c: &Value) -> f64 { number(&c["rx"]) + number(&c["tx"]) }

fn cooled(n: &mut Node, key: &str, now: f64, secs: f64) -> bool {
    if now - n.flag_at.get(key).copied().unwrap_or(0.0) <= secs { return false; }
    n.flag_at.insert(key.into(), now);
    true
}

fn watch_sample(n: &mut Node, host: &str, row: &Value, c: &Value, now: f64) -> Vec<(&'static str, String)> {
    let mut out = vec![];
    let net = network(c);
    if n.hist.len() >= 7 && net >= 50.0 * 1048576.0 {
        let mut prev: Vec<_> = n.hist.iter().rev().skip(1).take(24).map(network).collect();
        prev.sort_by(f64::total_cmp);
        let m = (prev[prev.len() / 2] + prev[(prev.len() - 1) / 2]) / 2.0;
        if net >= 6.0 * m.max(1048576.0) && cooled(n, "spike", now, 300.0) {
            out.push(("warn", format!("{host} 流量激增：↓ {} ↑ {}", fmt_rate(number(&c["rx"])), fmt_rate(number(&c["tx"])))));
        }
    }
    for gpu in arr(&row["gpus"]) {
        let u = &gpu["util"];
        if u.is_null() { continue; }
        let i = py_str(&gpu["index"]);
        let busy = n.busy.get(&i).copied();
        let event_key = format!("busyev{i}");
        if number(u) >= 50.0 && busy != Some(true) {
            if busy == Some(false) && cooled(n, &event_key, now, 120.0) {
                out.push(("info", format!("{host} GPU{i} 开始忙（{}%）", py_str(u))));
            }
            n.busy.insert(i.clone(), true);
        } else if number(u) < 10.0 && busy != Some(false) {
            if busy == Some(true) && cooled(n, &event_key, now, 120.0) {
                out.push(("info", format!("{host} GPU{i} 空闲了")));
            }
            n.busy.insert(i.clone(), false);
        }
        let t = number(&gpu["temp"]);
        if t >= 85.0 && cooled(n, &format!("hot{i}"), now, 600.0) {
            out.push((if t >= 90.0 { "crit" } else { "warn" }, format!("{host} GPU{i} 温度 {}°C", py_str(&gpu["temp"]))));
        }
    }
    let mem = number(&row["mem_pct"]);
    if mem >= 95.0 && cooled(n, "mem", now, 600.0) { out.push(("warn", format!("{host} 内存 {mem:.0}%"))); }
    out
}
