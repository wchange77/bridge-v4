use super::*;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use http_body_util::BodyExt;
use tokio::time::timeout;

struct Tape {
    hosts: Hosts,
    time: AtomicU64,
    replies: Mutex<Value>,
    calls: Mutex<Vec<Value>>,
    script: Option<PathBuf>,
    sample_gate: Mutex<Option<Arc<std::sync::Barrier>>>,
}

impl Tape {
    fn set_time(&self, t: f64) { self.time.store(t.to_bits(), Ordering::Relaxed); }
}

impl Env for Tape {
    fn hosts(&self) -> Hosts { self.hosts.clone() }
    fn argv(&self, host: &str, tool: &str, args: &[String]) -> Result<Vec<String>, CallErr> {
        assert_eq!(host, "hub1");
        assert_eq!(tool, "kit-pulse");
        assert_eq!(args, &["--interval", "5"]);
        let python = if cfg!(windows) { "python" } else { "python3" };
        Ok(vec![python.into(), "-u".into(), self.script.as_ref().unwrap().display().to_string()])
    }
    fn call(&self, host: &str, tool: &str, args: &[String], timeout: u64) -> Result<Value, CallErr> {
        self.calls.lock().unwrap().push(json!([host, tool, args, timeout]));
        let gate = self.sample_gate.lock().unwrap().take();
        if let Some(gate) = gate { gate.wait(); }
        let replies = self.replies.lock().unwrap();
        match replies.get(host) {
            Some(Value::String(s)) => Err(CallErr::Runtime(s.clone())),
            Some(v) => Ok(v.clone()),
            None => Ok(json!({})),
        }
    }
    fn text(&self, b: &[u8]) -> String { String::from_utf8_lossy(b).into_owned() }
    fn now(&self) -> f64 { f64::from_bits(self.time.load(Ordering::Relaxed)) }
}

fn load() -> Vec<Value> {
    include_str!("../../tests-data/live_cases.jsonl").lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

fn temp(label: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("bridge-live-{label}-{}", crate::sign::hex(&crate::sign::random(8))));
    fs::create_dir_all(p.join("net")).unwrap();
    p
}

fn make(prime: bool, p: &Path, sample: &Value, script: Option<PathBuf>) -> (Arc<Live>, Arc<Tape>) {
    fs::write(p.join("net/settings.json"), r#"{"job_stuck_min":1}"#).unwrap();
    fs::write(p.join("net/notify.json"), r#"{"url":"https://example.invalid///","topic":"fake","tailscale_url":"http://node.invalid/"}"#).unwrap();
    let cmds: Vec<_> = arr(&sample["hosts"]).iter().map(|h| (py_str(h), "kit-env".into())).collect();
    let routes = cmds.iter().map(|(h, _)| (h.clone(), sample["routes"][h].as_str().unwrap().into())).collect();
    let tape = Arc::new(Tape { hosts: Hosts { cmds, routes, error: None }, time: AtomicU64::default(),
        replies: Mutex::default(), calls: Mutex::default(), script, sample_gate: Mutex::default() });
    tape.set_time(number(&sample["t0"]));
    let cfg = Config { raw: Map::new(), app: p.to_path_buf() };
    let live = Live::new(&cfg, p.to_path_buf(), "hub1".into(), sample["name"] == "ops", tape.clone());
    if prime { live.load_hosts(); }
    (live, tape)
}

#[test]
fn same_as_python() {
    for c in load().into_iter().filter(|c| c["name"] == "pulse" || c["name"] == "jobs") {
        let name = c["name"].as_str().unwrap();
        let home = temp(name);
        let (live, tape) = make(true, &home, &c, None);
        assert_eq!(live.hosts_view()["routes"], c["routes"], "Python 薄壳按字典读取路由");
        let mut now = number(&c["t0"]);
        for (i, step) in arr(&c["result"]).iter().enumerate() {
            let v = &step["input"];
            now += number(&v["wait"]);
            tape.set_time(now);
            if let Some(reply) = v.get("replies") { *tape.replies.lock().unwrap() = reply.clone(); }
            let mut refresh = false;
            let since = v["since"].as_u64().unwrap_or(0);
            let result = match v["do"].as_str().unwrap() {
                "get" => {
                    let q = crate::plugins::parse_qs(v["q"].as_str().unwrap()).into_iter()
                        .filter_map(|(k, vals)| vals.into_iter().next().map(|v| (k, json!(v)))).collect();
                    match live.get(v["path"].as_str().unwrap(), &q) {
                        Ok(Some(r)) => json!([200, r]),
                        Ok(None) => json!([404, {"ok": false, "error": "没有这个接口"}]),
                        Err(e) => json!([200, {"ok": false, "error": e.text()}]),
                    }
                }
                "post" => match live.post_action(v["path"].as_str().unwrap(), v["body"].as_object().unwrap(), c["ip"].as_str().unwrap()) {
                    Ok((r, follow)) => { refresh = follow; r }
                    Err(e) => json!({"error": e.text()}),
                },
                "sample" => {
                    for _ in 0..v["repeat"].as_u64().unwrap_or(1) { live.sample("hub1", v["row"].clone()); }
                    live.delta(since)
                }
                "state" => {
                    let state = match v["state"].as_str() { Some("connecting") => "connecting", _ => "idle" };
                    live.set_state("hub1", state, None);
                    live.delta(since)
                }
                "down" => {
                    live.down("hub1", v["why"].as_str().unwrap());
                    live.delta(since)
                }
                "event_batch" => {
                    for j in 0..v["total"].as_u64().unwrap() {
                        live.event(Some("hub1"), "info", &format!("事件{j}"), (j % 2 == 1).then_some("job"), c["ip"].as_str());
                    }
                    live.delta(since)
                }
                op => panic!("未知步骤 {op}"),
            };
            if result != step["result"] {
                let show = v.get("path").and_then(Value::as_str).unwrap_or("");
                first_diff(&result, &step["result"], &format!("{name} step {i} {show}"));
            }
            let mut calls = tape.calls.lock().unwrap();
            calls.sort_by_key(py::py_json);
            assert_eq!(json!(*calls), step["calls"], "{name} step {i} 调用");
            calls.clear();
            assert_eq!(json!(refresh), step["refresh"], "{name} step {i} 后台刷新");
        }
        fs::remove_dir_all(home).unwrap();
    }
}

fn first_diff(got: &Value, want: &Value, path: &str) {
    if got == want { return; }
    match (got, want) {
        (Value::Object(a), Value::Object(b)) if a.len() == b.len() => {
            for (k, v) in b {
                let at = format!("{path}/{k}");
                first_diff(a.get(k).unwrap_or_else(|| panic!("{at} 缺键")), v, &at);
            }
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
            for (i, (v, w)) in a.iter().zip(b).enumerate() { first_diff(v, w, &format!("{path}/{i}")); }
        }
        _ => assert_eq!(got, want, "{path}"),
    }
}

#[test]
fn ops_same_as_python() {
    let c = load().into_iter().find(|c| c["name"] == "ops").unwrap();
    let home = temp("ops");
    let (live, tape) = make(true, &home, &c, None);
    let proc = home.join("proc");
    let log = home.join("log");
    fs::write(&log, c["result"]["log"].as_str().unwrap()).unwrap();
    for (name, body) in c["result"]["files"].as_object().unwrap() {
        let p = proc.join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body.as_str().unwrap()).unwrap();
    }
    fs::create_dir_all(proc.join("11/fd")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(log, proc.join("11/fd/1")).unwrap();
    for (i, offset) in [0.0, 5.0, 66.0].into_iter().enumerate() {
        tape.set_time(number(&c["t0"]) + offset);
        if i == 1 { fs::write(proc.join("12/io"), "rchar: 3\nwchar: 70\n").unwrap(); }
        let mut expected = c["result"]["steps"][i].clone();
        // 非 Unix 上没有 /proc 的时钟基准，仍校验响应并确认不误报进程。
        if cfg!(windows) {
            assert_eq!(crate::platform::clk_tck(),None);
            expected["tasks"] = json!([]);
        }
        assert_eq!(live.tasks_at(&proc), expected, "ops step {i}");
    }
    fs::remove_dir_all(home).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn response_stream_same_as_python() {
    let c = load().into_iter().find(|c| c["name"] == "stream").unwrap();
    let home = temp("sse");
    let (live, tape) = make(true, &home, &c, None);
    let server_live = live.clone();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = axum::Router::new().route("/api/live/stream", axum::routing::get(move || {
        let l = server_live.clone();
        async move { l.stream(|mut v| async move { v["测试过滤"] = json!(true); Some(py::py_json(&v)) }, std::future::pending()) }
    }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap(); });
    let peer = tokio::net::TcpStream::connect(address).await.unwrap();
    let (mut http, conn) = hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(peer)).await.unwrap();
    let conn = tokio::spawn(conn);
    let req = ::http::Request::builder().uri("/api/live/stream").header("host", "localhost").body(BodyForTest::default()).unwrap();
    let response = http.send_request(req).await.unwrap();
    assert_eq!(response.status(), 200);
    for row in arr(&c["result"]["headers"]) {
        assert_eq!(response.headers()[row[0].as_str().unwrap()], row[1].as_str().unwrap());
    }
    let mut body = response.into_body();
    let mut buf = String::new();
    let mut delivered = tokio::time::Instant::now();
    for (i, frame) in arr(&c["result"]["frames"]).iter().enumerate() {
        while !buf.contains("\n\n") {
            let bytes = timeout(Duration::from_secs(17), body.frame()).await.unwrap().unwrap().unwrap().into_data().unwrap();
            buf.push_str(std::str::from_utf8(&bytes).unwrap());
        }
        let end = buf.find("\n\n").unwrap() + 2;
        let got: String = buf.drain(..end).collect();
        assert_eq!(got, frame.as_str().unwrap(), "SSE 帧 {i}");
        let min_ms = [0, 1900, 14900][i];
        assert!(delivered.elapsed() >= Duration::from_millis(min_ms), "SSE 帧 {i} 发得太早");
        delivered = tokio::time::Instant::now();
        if i == 0 {
            live.event(Some("hub1"), "info", "模拟更新", None, None);
            tape.set_time(number(&c["t0"]) + 2.0);
        }
    }
    assert_eq!(live.snapshot()["clients"], 1);
    drop(body);
    drop(http);
    conn.abort();
    timeout(Duration::from_secs(1), async {
        while live.snapshot()["clients"] != 0 { tokio::time::sleep(Duration::from_millis(10)).await; }
    }).await.expect("断线后连接数应立刻归零");
    server.abort();
    fs::remove_dir_all(home).unwrap();
}

type BodyForTest = http_body_util::Empty<bytes::Bytes>;

#[tokio::test]
async fn stream_drops_snapshot_when_filter_fails() {
    let c = load().into_iter().find(|c| c["name"] == "stream").unwrap();
    let home = temp("filter");
    let (live, _) = make(true, &home, &c, None);
    let mut body = live.stream(|_| async { None }, std::future::pending()).into_body();
    assert!(timeout(Duration::from_secs(1), body.frame()).await.unwrap().is_none());
    drop(body);
    assert_eq!(live.snapshot()["clients"], 0);

    struct Cancel(Option<tokio::sync::oneshot::Sender<()>>);
    let (started, entered) = tokio::sync::oneshot::channel();
    let (cancelled, ended) = tokio::sync::oneshot::channel();
    let mut signals = Some((started, Cancel(Some(cancelled))));
    impl Drop for Cancel {
        fn drop(&mut self) { self.0.take().unwrap().send(()).ok(); }
    }
    let body = live.stream(move |_| {
        let (start, cancel) = signals.take().unwrap();
        async move {
            let _cancel = cancel;
            start.send(()).ok();
            std::future::pending::<Option<String>>().await
        }
    }, std::future::pending()).into_body();
    timeout(Duration::from_secs(1), entered).await.unwrap().unwrap();
    drop(body);
    timeout(Duration::from_secs(1), ended).await.unwrap().unwrap();
    fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn job_change_during_refresh_is_sampled_again() {
    let p = temp("refresh");
    let spec = json!({"t0": 1700000400.25, "name": "refresh", "hosts": ["hub1"], "routes": {"hub1": "local"}});
    let (live, tape) = make(true, &p, &spec, None);
    let gate = Arc::new(std::sync::Barrier::new(2));
    *tape.sample_gate.lock().unwrap() = Some(gate.clone());
    live.refresh_bg(false);
    timeout(Duration::from_secs(2), async {
        while tape.calls.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }).await.unwrap();
    live.refresh_bg(true);
    live.refresh_bg(true);
    gate.wait();
    timeout(Duration::from_secs(2), async {
        while live.st.lock().unwrap().jobs.busy {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }).await.unwrap();
    assert_eq!(tape.calls.lock().unwrap().len(), 2);
    fs::remove_dir_all(p).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pump_reconnects_and_reaps_child() {
    let p = temp("pump");
    let script = p.join("kit-pulse.py");
    fs::write(&script, r#"import os, pathlib, sys, time
p = pathlib.Path(__file__).with_name("started")
first = not p.exists()
p.write_text(str(os.getpid()))
print("bad-json")
print('{"ts": 1700000400, "gpus": []}')
if first:
    print("** warning", file=sys.stderr)
    print("模拟掉线", file=sys.stderr)
else:
    os.close(1)
    time.sleep(60)
"#).unwrap();
    let spec = json!({"t0": 1700000400.25, "name": "pump", "hosts": ["hub1"], "routes": {"hub1": "local"}});
    let (live, _) = make(false, &p, &spec, Some(script));
    live.touch();
    let before = tokio::time::Instant::now();
    let mgr = live.start().await.unwrap();
    assert!(live.start().await.is_none());
    timeout(Duration::from_secs(6), async {
        loop {
            let snap = live.snapshot();
            if snap["nodes"]["hub1"]["state"] == "online" && arr(&snap["events"]).iter().any(|e| e["level"] == "ok") {
                assert!(arr(&snap["events"]).iter().any(|e| e["text"] == "hub1 掉线：模拟掉线"));
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }).await.expect("断线后应重连并读出样本");
    assert!(before.elapsed() >= Duration::from_secs(2), "首次重连应退避两秒");
    let pid: i32 = fs::read_to_string(p.join("started")).unwrap().parse().unwrap();
    timeout(Duration::from_secs(2), mgr.stop()).await.expect("退出时应收回子进程");
    assert_eq!(live.snapshot()["nodes"]["hub1"]["state"], "idle");
    #[cfg(unix)]
    assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    #[cfg(windows)]
    {
        use windows_sys::Win32::{Foundation::{CloseHandle, STILL_ACTIVE}, System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, GetExitCodeProcess}};
        // SAFETY: pid 来自本次模拟采集子进程，成功打开的查询句柄只关闭一次。
        unsafe {
            let child = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION,0,pid as u32);
            if !child.is_null() {
                let mut code = 0;
                let ok = GetExitCodeProcess(child,&mut code);
                CloseHandle(child);
                assert_ne!(ok,0);
                assert_ne!(code, STILL_ACTIVE as u32);
            }
        }
    }
    fs::remove_dir_all(p).unwrap();
}

#[tokio::test]
async fn silent_pulse_has_a_deadline_before_its_first_sample() {
    let p = temp("silent");
    let spec = json!({"t0": 1700000400.25, "name": "pulse", "hosts": ["hub1"], "routes": {"hub1": "local"}});
    let (live, _) = make(true, &p, &spec, None);
    let (_keep, mut stop) = watch::channel(false);
    #[cfg(unix)]
    let args = vec!["/bin/sleep".into(), "5".into()];
    #[cfg(windows)]
    let args = vec!["python".into(), "-c".into(), "import time; time.sleep(5)".into()];
    let mut backoff = 2;
    let result = timeout(Duration::from_secs(1),
        live.read_pulse("hub1", &args, &mut stop, &mut backoff, Some(Duration::from_millis(40)))).await;
    fs::remove_dir_all(p).unwrap();
    assert!(result.expect("采样首帧有等候上限").unwrap().contains("没有新数据"));
}

#[test]
fn malformed_job_row_does_not_hide_other_completions() {
    let p = temp("job-events");
    let spec = json!({"t0": 1700000400.25, "name": "pulse", "hosts": ["hub1"], "routes": {"hub1": "local"}});
    let (live, _) = make(true, &p, &spec, None);
    let mut state = live.st.lock().unwrap();
    live.job_events(&mut state, "hub1", &[json!({"id": "fixture", "state": "running"})]);
    let finished = [json!({}), json!({"id": "fixture", "state": "finished", "runtime": 5})];
    live.job_events(&mut state, "hub1", &finished);
    live.job_events(&mut state, "hub1", &finished);
    assert_eq!(state.events.len(), 1);
    assert_eq!(state.events[0]["job"]["id"], "fixture");
    fs::remove_dir_all(p).unwrap();
}
