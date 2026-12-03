//! AgentDock 第 2 版连接。连接只有一个读取者和一个写入者。
use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Body;
use http::{Request, Response};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::timeout;

use crate::plugins::Req;
use crate::py::{self, Fail, Res, py_str};
use crate::sign;

use super::{Nodes, PROTO, digest, entries, expires, s};

const MAX_MSG: usize = 8 << 20;
const HEARTBEAT: u32 = 30_000;
const HELLO: Duration = Duration::from_secs(15);
const IDLE: Duration = Duration::from_secs(75);
const WRITE: Duration = Duration::from_secs(15);
const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

pub(crate) enum RpcError {
    Closed(&'static str),
    Timeout(String),
    Remote(Value),
}

type Reply = Result<Value, RpcError>;
type Pending = HashMap<String, oneshot::Sender<Reply>>;

struct Frame {
    op: u8,
    data: Vec<u8>,
}

impl Frame {
    fn text(v: Value) -> Self { Self { op: 1, data: v.to_string().into_bytes() } }
    fn close(code: u16) -> Self { Self { op: 8, data: code.to_be_bytes().to_vec() } }
}

pub(super) struct Link {
    tx: mpsc::Sender<Frame>,
    end: watch::Sender<Option<u16>>,
    pending: Mutex<Pending>,
    pub ip: String,
    pub since: i64,
    seen: AtomicI64,
    start: Instant,
    rtt: Mutex<Option<f64>>,
}

impl Link {
    pub fn close(&self, code: u16) {
        self.end.send_if_modified(|at| {
            if at.is_some() { false } else { *at = Some(code); true }
        });
    }
    pub fn closed(&self) -> bool { self.end.borrow().is_some() }
    pub fn seen(&self) -> i64 { self.seen.load(Ordering::Relaxed) }
    pub fn rtt(&self) -> Option<f64> { *self.rtt.lock().unwrap() }

    fn ping(&self) -> Frame {
        Frame { op: 9, data: self.start.elapsed().as_secs_f64().to_be_bytes().to_vec() }
    }

    fn pong(&self, data: &[u8]) {
        if let Ok(bytes) = data.try_into() {
            let dt = self.start.elapsed().as_secs_f64() - f64::from_be_bytes(bytes);
            if (0.0..600.0).contains(&dt) {
                *self.rtt.lock().unwrap() = Some((dt * 10_000.0).round() / 10.0);
            }
        }
    }
}

struct Incoming<R> {
    read: R,
    partial: Vec<u8>,
    fragmented: bool,
}

impl<R: AsyncRead + Unpin> Incoming<R> {
    async fn next(&mut self) -> Result<Frame, u16> {
        loop {
            let mut head = [0; 2];
            self.read.read_exact(&mut head).await.map_err(|_| 1001_u16)?;
            let fin = head[0] & 0x80 != 0;
            let op = head[0] & 0x0f;
            if head[0] & 0x70 != 0 || head[1] & 0x80 == 0 { return Err(1002); }
            let n = match head[1] & 0x7f {
                126 => u64::from(self.read.read_u16().await.map_err(|_| 1001_u16)?),
                127 => self.read.read_u64().await.map_err(|_| 1001_u16)?,
                n => u64::from(n),
            };
            let control = matches!(op, 8..=10);
            if control && (!fin || n > 125 || op == 8 && n == 1) { return Err(1002); }
            if !control && n > (MAX_MSG - self.partial.len()) as u64 { return Err(1009); }
            if !(control || op == 0 && self.fragmented || op == 1 && !self.fragmented) {
                return Err(if op == 2 { 1003 } else { 1002 });
            }
            let mut key = [0; 4];
            self.read.read_exact(&mut key).await.map_err(|_| 1001_u16)?;
            let mut data = vec![0; n as usize];
            self.read.read_exact(&mut data).await.map_err(|_| 1001_u16)?;
            for (i, byte) in data.iter_mut().enumerate() { *byte ^= key[i % 4]; }
            if control { return Ok(Frame { op, data }); }
            self.partial.extend(data);
            self.fragmented = !fin;
            if fin {
                let data = std::mem::take(&mut self.partial);
                if std::str::from_utf8(&data).is_err() { return Err(1007); }
                return Ok(Frame { op: 1, data });
            }
        }
    }
}

async fn send(io: &mut (impl AsyncWrite + Unpin), frame: Frame) -> io::Result<()> {
    timeout(WRITE, async {
        io.write_u8(0x80 | frame.op).await?;
        match frame.data.len() {
            n @ 0..=125 => io.write_u8(n as u8).await?,
            n @ 126..=65535 => { io.write_u8(126).await?; io.write_u16(n as u16).await?; }
            n => { io.write_u8(127).await?; io.write_u64(n as u64).await?; }
        }
        io.write_all(&frame.data).await?;
        io.flush().await
    }).await.map_err(|_| io::Error::from(io::ErrorKind::TimedOut))?
}

fn accept(key: &str) -> String {
    let hash = sign::unhex(&py::sha1_hex(format!("{key}{GUID}").as_bytes())).unwrap();
    crate::kitcall::b64url(&hash).replace('-', "+").replace('_', "/") + "="
}

impl Nodes {
    fn check_link(&self, id: &str, link: &Link) -> Result<(), &'static str> {
        let data = self.file.read();
        let row = &data["nodes"][id];
        if !crate::config::truthy(row.get("enabled")) {
            return Err("节点已撤销");
        }
        let expiry = expires(row);
        if let Some(until) = expiry {
            if (self.now)() >= until {
                self.note_expired(id, &link.ip);
                return Err("这台的有效期到了");
            }
        }
        if !self.guest_expiry_ok(&link.ip, expiry) {
            return Err("访客设备需要 30 天以内的有效期");
        }
        Ok(())
    }

    pub(super) fn upgrade(
        self: &Arc<Self>, req: &Req, mut http: Request<Body>,
    ) -> Response<Body> {
        let token = crate::auth::bearer(&req.headers).filter(|token| crate::auth::NodeScope::Nodes.accepts(token));
        let db = self.file.read();
        let hash = token.map(digest).unwrap_or_default();
        let Some((nid, node)) = entries(&db).find(|(_, n)| !hash.is_empty() &&
            n["token_sha256"].as_str().is_some_and(|v| sign::same(v, &hash))) else {
            return super::response_problem(401, "设备令牌不对");
        };
        if !crate::config::truthy(node.get("enabled")) { return super::response_problem(403, "这个节点被停用了"); }
        let expiry = expires(node);
        if expiry.is_some_and(|t| (self.now)() >= t) {
            self.note_expired(nid, &req.ip);
            return super::response_problem(403, "这台的有效期到了：在舰桥「节点」页续期");
        }
        if !self.guest_expiry_ok(&req.ip, expiry) {
            let (what, message) = if expiry.is_none() {
                ("guest-forever-denied", "访客地址来的设备要有到期时间：在舰桥「节点」页给它设一个")
            } else {
                ("guest-duration-denied", "访客地址来的设备最多还有 30 天：在舰桥「节点」页调整有效期")
            };
            self.audit(&req.ip, what, json!({"node": nid}));
            return super::response_problem(403, message);
        }
        let key = req.header("sec-websocket-key").unwrap_or("");
        let connection = req.header("connection").unwrap_or("");
        if !req.header("upgrade").is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
            || !connection.split(',').any(|v| v.trim().eq_ignore_ascii_case("upgrade"))
            || req.header("sec-websocket-version") != Some("13")
            || key.len() != 24 || !key.ends_with("==") || !key[..22].bytes().all(|b| b.is_ascii_alphanumeric() || b"+/".contains(&b)) {
            return super::response_problem(426, "这里只收 WebSocket 升级");
        }
        if req.header("origin").is_some_and(|v| !v.is_empty()) {
            return super::response_problem(403, "不收浏览器来的连接");
        }
        let upgrade = hyper::upgrade::on(&mut http);
        let (n, id, ip, device) = (self.clone(), nid.clone(), req.ip.clone(), node["device_id"].clone());
        tokio::spawn(async move {
            if let Ok(Ok(io)) = timeout(HELLO, upgrade).await {
                n.connected(TokioIo::new(io), id, ip, hash, device).await;
            }
        });
        Response::builder().status(101).header("upgrade", "websocket").header("connection", "Upgrade")
            .header("sec-websocket-accept", accept(key)).header("cache-control", "no-cache").body(Body::empty()).unwrap()
    }

    async fn connected(
        &self, io: impl AsyncRead + AsyncWrite + Unpin, id: String, ip: String, hash: String, device: Value,
    ) {
        let (read, mut write) = tokio::io::split(io);
        let mut input = Incoming { read, partial: Vec::new(), fragmented: false };
        let first = timeout(HELLO, async {
            loop {
                let frame = input.next().await?;
                match frame.op {
                    1 => return serde_json::from_slice::<Value>(&frame.data).map_err(|_| 1001_u16),
                    8 => return Err(1000),
                    9 => send(&mut write, Frame { op: 10, data: frame.data }).await.map_err(|_| 1001_u16)?,
                    _ => {}
                }
            }
        }).await;
        let first = match first {
            Ok(Ok(v)) => v,
            other => {
                let code = if let Ok(Err(c)) = other { c } else { 1001 };
                let _ = send(&mut write, Frame::close(code)).await;
                return;
            }
        };
        let hello = &first["hello"];
        if first["type"] != "node.hello" || first["protocol_version"] != PROTO || !hello.is_object() ||
            hello["protocol_version"] != PROTO || hello["device_id"] != device {
            self.audit(&ip, "hello-denied", json!({"node": id}));
            let _ = send(&mut write, Frame::close(1008)).await;
            return;
        }
        let (tx, rx) = mpsc::channel(16);
        let (end, end_at) = watch::channel(None);
        let now = sign::now() as i64;
        let link = Arc::new(Link { tx, end, pending: Mutex::default(), ip, since: now, seen: AtomicI64::new(now),
            start: Instant::now(), rtt: Mutex::default() });
        let registered = tokio::task::block_in_place(|| self.register(&id, &hash, hello, &link));
        let Ok(name) = registered else {
            let _ = send(&mut write, Frame::close(1008)).await;
            return;
        };
        let rtt = self.cfg.truthy("node_rtt");
        let startup = async {
            send(&mut write, Frame::text(json!({"type": "node.ready", "protocol_version": PROTO,
                "heartbeat_ms": HEARTBEAT, "public_url": s(&self.cfg.get("public_url").cloned().unwrap_or_default()).trim_end_matches('/')
            }))).await?;
            if rtt { send(&mut write, link.ping()).await?; }
            Ok::<(), io::Error>(())
        }.await;
        if startup.is_ok() && !link.closed() {
            let ntools = hello["tools"].as_array().map_or(0, Vec::len);
            tokio::task::block_in_place(|| self.emit(&format!("节点 {name} 连上了（{}，AgentDock {}，{ntools} 个工具）", link.ip, py_str(&hello["version"]))));
            let output = write_connection(self, &id, &link, &mut write, rx, end_at);
            tokio::pin!(output);
            tokio::select! {
                code = self.read_connection(&id, &link, &mut input, rtt) => {
                    link.close(code);
                    let _ = timeout(Duration::from_secs(2), &mut output).await;
                }
                _ = &mut output => {}
            }
        }
        link.close(1001);
        link.pending.lock().unwrap().clear();
        tokio::task::block_in_place(|| {
            if self.unregister(&id, &link) { self.emit(&format!("节点 {name} 断开了")); }
        });
    }

    fn register(&self, id: &str, hash: &str, hello: &Value, link: &Arc<Link>) -> Res<String> {
        let summary = hello_summary(hello);
        let tools: Vec<_> = super::ACP_TOOLS.iter()
            .filter(|name| hello["tools"].as_array().is_some_and(|tools| tools.iter().any(|t| t["name"] == **name)))
            .map(|name| json!({"name": name})).collect();
        let mut mem = self.memory.lock().unwrap();
        let (_, name) = self.file.update_checked(|d| {
            let row = d.get_mut("nodes").and_then(|rows| rows.get_mut(id))
                .filter(|row| row.is_object()).ok_or_else(|| Fail::value("节点已撤销"))?;
            let expiry = expires(row);
            if !row["token_sha256"].as_str().is_some_and(|v| sign::same(v, hash)) ||
                !crate::config::truthy(row.get("enabled")) || expiry.is_some_and(|t| (self.now)() >= t) ||
                !self.guest_expiry_ok(&link.ip, expiry) {
                return Err(Fail::value("节点已撤销"));
            }
            row["last_seen"] = json!(link.since);
            row["last_ip"] = json!(py::cut(&link.ip, 64));
            row["hello"] = summary;
            Ok(py_str(&row["name"]))
        })?;
        if let Some(old) = mem.conns.insert(id.to_string(), link.clone()) { old.close(1000); }
        mem.hellos.insert(id.to_string(), json!({"os": hello["os"].as_str().map(|s| py::cut(s, 20)), "tools": tools}));
        Ok(name)
    }

    fn unregister(&self, id: &str, link: &Arc<Link>) -> bool {
        let mut mem = self.memory.lock().unwrap();
        if !mem.conns.get(id).is_some_and(|c| Arc::ptr_eq(c, link)) { return false; }
        mem.conns.remove(id);
        if let Err(e) = self.file.update_checked(|d| {
            if let Some(r) = d.get_mut("nodes").and_then(|rows| rows.get_mut(id)).filter(|r| r.is_object()) {
                r["last_seen"] = json!(link.seen());
            }
            Ok(())
        }) { eprintln!("记录节点断开：{}", e.text()); }
        true
    }

    async fn read_connection(&self, id: &str, link: &Link, input: &mut Incoming<impl AsyncRead + Unpin>, rtt: bool) -> u16 {
        loop {
            let frame = match timeout(IDLE, input.next()).await {
                Ok(Ok(f)) => f, Ok(Err(c)) => return c, Err(_) => return 1001,
            };
            if tokio::task::block_in_place(|| self.check_link(id, link)).is_err() {
                return 1008;
            }
            let send = |f| link.tx.try_send(f).is_ok();
            match frame.op {
                8 => return 1000,
                9 => { if !send(Frame { op: 10, data: frame.data }) { return 1001; } }
                10 => { if rtt { link.pong(&frame.data); } }
                _ => {
                    let Ok(msg) = serde_json::from_slice::<Value>(&frame.data) else { return 1001; };
                    match msg["type"].as_str() {
                        Some("node.heartbeat") => {
                            link.seen.store(sign::now() as i64, Ordering::Relaxed);
                            if rtt && !send(link.ping()) { return 1001; }
                        }
                        Some("tool.result" | "tool.error") => {
                            let rid = s(&msg["request_id"]);
                            if let Some(slot) = link.pending.lock().unwrap().remove(&rid) {
                                link.seen.store(sign::now() as i64, Ordering::Relaxed);
                                let reply = if msg["type"] == "tool.result" { Ok(msg["result"].clone()) }
                                    else { Err(RpcError::Remote(msg["error"].clone())) };
                                let _ = slot.send(reply);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    pub(crate) async fn invoke(&self, nid: &str, op: &str, args: &Value, seconds: u64) -> Reply {
        let link = self.memory.lock().unwrap().conns.get(nid).filter(|c| !c.closed()).cloned()
            .ok_or(RpcError::Closed("节点不在线"))?;
        if let Err(e) = tokio::task::block_in_place(|| self.check_link(nid, &link)) {
            link.close(1008);
            return Err(RpcError::Closed(e));
        }
        let id = format!("req_{}", sign::hex(&sign::random(12)));
        let (w, r) = oneshot::channel();
        {
            let mut pending = link.pending.lock().unwrap();
            if pending.len() >= 64 { return Err(RpcError::Closed("这台的并发调用已满")); }
            pending.insert(id.clone(), w);
        }
        let mut guard = RequestSlot { link: &link, id: &id, sent: false };
        let result = timeout(Duration::from_secs(seconds), async {
            link.tx.send(Frame::text(json!({"type": "tool.invoke", "request_id": id, "operation": op, "arguments": args})))
                .await.map_err(|_| RpcError::Closed("节点连接断了"))?;
            guard.sent = true;
            r.await.map_err(|_| RpcError::Closed("节点连接断了"))?
        }).await;
        if let Ok(r) = result {
            guard.sent = false;
            r
        } else {
            Err(RpcError::Timeout(format!("节点 {seconds} 秒没回")))
        }
    }
}

struct RequestSlot<'a> {
    link: &'a Link,
    id: &'a str,
    sent: bool,
}

impl Drop for RequestSlot<'_> {
    fn drop(&mut self) {
        self.link.pending.lock().unwrap().remove(self.id);
        if self.sent { let _ = self.link.tx.try_send(Frame::text(json!({"type": "tool.cancel", "request_id": self.id}))); }
    }
}

async fn write_connection(nodes: &Nodes, id: &str, link: &Link, io: &mut (impl AsyncWrite + Unpin),
    mut rx: mpsc::Receiver<Frame>, mut end: watch::Receiver<Option<u16>>) {
    loop {
        let frame = tokio::select! {
            biased;
            Ok(code) = end.wait_for(Option::is_some) => Frame::close(code.unwrap()),
            Some(frame) = rx.recv() => frame,
            else => return,
        };
        if frame.op == 8 {
            let _ = send(io, frame).await;
            return;
        }
        if tokio::task::block_in_place(|| nodes.check_link(id, link)).is_err() {
            link.close(1008);
            continue;
        }
        let sent = tokio::select! {
            biased;
            _ = end.wait_for(Option::is_some) => return,
            sent = send(io, frame) => sent,
        };
        if sent.is_err() { return; }
    }
}

fn hello_summary(h: &Value) -> Value {
    let field = |k: &str, n| py::cut(&s(&h[k]), n);
    let mut tools: Vec<String> = h["tools"].as_array().into_iter().flatten().filter(|v| v.is_object())
        .map(|tool| py::cut(&py_str(&tool["name"]), 120)).collect();
    tools.sort();
    tools.truncate(500);
    let capabilities: Vec<_> = h["bridge_capabilities"].as_array().into_iter().flatten().take(20).map(|c| py::cut(&py_str(c), 60)).collect();
    json!({"version": field("version", 40), "os": field("os", 20), "arch": field("arch", 20), "tools": tools,
        "bridge_capabilities": capabilities, "tool_contract_hash": field("tool_contract_hash", 80)})
}

#[test]
fn websocket_accept_is_rfc_example() {
    assert_eq!(accept("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn node_deadline_is_checked_before_queued_work_is_sent() {
    let (nodes, tmp) = super::tests::setup(serde_json::Map::new());
    nodes.file.update(|data| {
        data["nodes"]["fixture"] = json!({"enabled": true, "expires_at": (nodes.now)() - 1.0});
        Ok(())
    }).unwrap();
    let (tx, rx) = mpsc::channel(1);
    let (end, end_at) = watch::channel(None);
    let link = Link { tx, end, pending: Mutex::default(), ip: "127.0.0.1".into(), since: 0,
        seen: AtomicI64::new(0), start: Instant::now(), rtt: Mutex::default() };
    assert!(link.tx.try_send(Frame::text(json!({"type": "tool.invoke", "request_id": "fixture"}))).is_ok());
    let (mut io, mut peer) = tokio::io::duplex(256);
    let (status, op) = tokio::join!(timeout(Duration::from_secs(1),
        write_connection(&nodes, "fixture", &link, &mut io, rx, end_at)), peer.read_u8());
    std::fs::remove_dir_all(tmp).unwrap();
    assert_eq!(op.unwrap(), 0x88, "过期的连接只能收到关闭帧");
    status.unwrap();
}
