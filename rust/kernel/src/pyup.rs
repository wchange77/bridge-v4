//! 内核往原版要东西（阶段 6 整簇切换，rust/CUTOVER-PLAN.md）：实时页事件、节点 agent、工作记录、项目记忆、
//! 接入中心 / 节点 agent 的卡种——这些模块后半、阶段 7 才搬，切换时主人还是原版。
//!
//! `POST /_py/<op>`，正文 JSON；签两样：来源地址（`X-Bridge-Client`，和转发一样，原版的 parse_request 认它）、
//! 用途（`X-Bridge-Kernel: <时间戳> <签名>`，签 `py|时间戳|路径`；外面经内核转进来的请求带不了这个签名）。
//! 原版回 `{ok: true, v}` 或 `{ok: false, type, error}`；这里回 `Ok(v)` 或 `Err("类名: 说明")`（和别处的「类名: 说明」一样）。
//! 只在后台线程里调（会阻塞）；原版还没起来时等它，最多 60 秒。

use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::sign;

pub struct PyUp {
    addr: Option<SocketAddr>,
    key: Vec<u8>,
    /// 原版起来了（main 里 wait_up 之后置上）
    pub ready: Arc<AtomicBool>,
}

impl PyUp {
    pub fn new(addr: Option<SocketAddr>, key: Vec<u8>) -> PyUp {
        PyUp { addr, key, ready: Arc::new(AtomicBool::new(false)) }
    }

    fn wait_ready(&self) -> bool {
        let until = Instant::now() + Duration::from_secs(60);
        while !self.ready.load(Ordering::Acquire) {
            if Instant::now() > until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        true
    }

    /// 调原版的 /_py/<op>；timeout 是秒（读回应的上限）
    pub fn call(&self, op: &str, body: &Value, timeout: u64) -> Result<Value, String> {
        let addr = self.addr.ok_or("OSError: 原版回退未启用")?;
        if !self.wait_ready() {
            return Err("OSError: 原版 60 秒内没起来".into());
        }
        let path = format!("/_py/{op}");
        let data = body.to_string();
        let ts = sign::now().to_string();
        let client = sign::hex_hmac(&self.key, &["127.0.0.1", &ts, "POST", &path]);
        let purpose = sign::hex_hmac(&self.key, &["py", &ts, &path]);
        let head = format!(
            "POST {path} HTTP/1.0\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nX-Bridge: 1\r\nX-Bridge-Client: 127.0.0.1 {ts} {client}\r\nX-Bridge-Kernel: {ts} {purpose}\r\n\r\n",
            data.len()
        );
        let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(10)).map_err(|e| format!("OSError: 连不上原版：{e}"))?;
        let _ = s.set_read_timeout(Some(Duration::from_secs(timeout.max(1))));
        let _ = s.set_write_timeout(Some(Duration::from_secs(30)));
        s.write_all(head.as_bytes()).and_then(|_| s.write_all(data.as_bytes())).map_err(|e| format!("OSError: 写不进原版：{e}"))?;
        let mut raw = Vec::new();
        s.read_to_end(&mut raw).map_err(|e| format!("OSError: 原版没回完：{e}"))?;
        let at = raw.windows(4).position(|w| w == b"\r\n\r\n").ok_or_else(|| "OSError: 原版回的不是 HTTP".to_string())?;
        let status = std::str::from_utf8(&raw[..at]).ok().and_then(|h| h.split(' ').nth(1)).and_then(|c| c.parse::<u16>().ok()).unwrap_or(0);
        let v: Value = serde_json::from_slice(&raw[at + 4..]).map_err(|_| format!("ValueError: 原版的 /_py/{op} 回的不是 JSON（{status}）"))?;
        if v.get("ok") == Some(&json!(true)) {
            return Ok(v.get("v").cloned().unwrap_or(Value::Null));
        }
        let kind = v.get("type").and_then(Value::as_str).unwrap_or("RuntimeError");
        let msg = v.get("error").and_then(Value::as_str).unwrap_or("原版没说为什么");
        Err(format!("{kind}: {msg}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// 假原版：核对两个签名，回 v = 收到的正文
    fn fake(key: Vec<u8>) -> SocketAddr {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        std::thread::spawn(move || {
            for c in l.incoming() {
                let mut c = c.unwrap();
                let mut buf = vec![0u8; 65536];
                let mut got = Vec::new();
                loop {
                    let n = c.read(&mut buf).unwrap();
                    got.extend_from_slice(&buf[..n]);
                    if let Some(at) = got.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&got[..at]).to_string();
                        let len: usize = head.lines().find_map(|l| l.strip_prefix("Content-Length: ")).unwrap().parse().unwrap();
                        if got.len() >= at + 4 + len {
                            let path = head.split(' ').nth(1).unwrap().to_string();
                            let hv = |k: &str| head.lines().find_map(|l| l.strip_prefix(&format!("{k}: "))).unwrap().to_string();
                            let kern = hv("X-Bridge-Kernel");
                            let (ts, sig) = kern.split_once(' ').unwrap();
                            let ok = sig == sign::hex_hmac(&key, &["py", ts, &path]);
                            let cl = hv("X-Bridge-Client");
                            let p: Vec<&str> = cl.split(' ').collect();
                            let ok2 = p[2] == sign::hex_hmac(&key, &[p[0], p[1], "POST", &path]);
                            let body: Value = serde_json::from_slice(&got[at + 4..at + 4 + len]).unwrap();
                            let out = if ok && ok2 && path != "/_py/bad" { json!({"ok": true, "v": body}) } else { json!({"ok": false, "type": "ValueError", "error": "签名不对"}) };
                            let text = out.to_string();
                            let _ = c.write_all(format!("HTTP/1.0 200 OK\r\nContent-Type: application/json\r\n\r\n{text}").as_bytes());
                            break;
                        }
                    }
                }
            }
        });
        addr
    }

    #[test]
    fn signs_both_and_unwraps() {
        let key = sign::random(32);
        let up = PyUp::new(Some(fake(key.clone())), key);
        up.ready.store(true, Ordering::Release);
        assert_eq!(up.call("echo", &json!({"a": "中"}), 5).unwrap(), json!({"a": "中"}));
        assert_eq!(up.call("bad", &json!({}), 5).unwrap_err(), "ValueError: 签名不对");
    }

    #[test]
    fn wrong_key_is_refused() {
        let up = PyUp::new(Some(fake(sign::random(32))), sign::random(32));
        up.ready.store(true, Ordering::Release);
        assert!(up.call("echo", &json!({}), 5).unwrap_err().starts_with("ValueError"));
    }
}
