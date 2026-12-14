//! The remaining core endpoints. Pairing codes are single-use and live only in memory.
use std::collections::HashMap;
use std::sync::Mutex;

use axum::body::Body;
use http::Response;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;

use crate::{Kernel, gate::{Auth, DAYS}, kitcall::b64url, plugins::{Req, parse_qs}, py, sign, web};

const TTL: u64 = 300;

#[derive(Default)]
pub(crate) struct PairCodes(Mutex<HashMap<String, f64>>);

impl PairCodes {
    fn issue(&self, now: f64) -> String {
        let mut entries = self.0.lock().unwrap();
        entries.retain(|_, exp| *exp >= now);
        let key = b64url(&sign::random(18));
        entries.insert(key.clone(), now + TTL as f64);
        key
    }

    fn take(&self, key: &str, now: f64) -> bool {
        self.0.lock().unwrap().remove(key).is_some_and(|exp| exp >= now)
    }
}

impl Kernel {
    pub(crate) fn hub_addresses(&self) -> Vec<Value> {
        let mut urls = Vec::new();
        if let Some(url) = self.cfg.str("public_url").filter(|u| !u.is_empty()) {
            urls.push(json!({"label": "公开地址", "url": url.trim_end_matches('/')}));
        }
        let hub = self.cfg.hub();
        let name = hub.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or(&self.gate.machine);
        let port = self.cfg.get("port").and_then(Value::as_u64).unwrap_or(8765);
        if let Some(host) = self.data.kit_hosts().into_iter().find(|h| h["name"] == name) {
            for (key, label) in [("ip", "局域网"), ("ts", "Tailscale")] {
                if let Some(addr) = host[key].as_str().filter(|s| !s.is_empty()) {
                    urls.push(json!({"label": label, "url": format!("http://{addr}:{port}")}));
                }
            }
        }
        urls
    }

    pub(crate) async fn pair_new(&self, r: &Req) -> Response<Body> {
        if !self.gate.auth.on() {
            return self.send_json(r, 400, &json!({"ok": false, "error": "这台舰桥没有设口令（tools/set_password.py）：手机登录要先有口令"}), &[]).await;
        }
        let key = self.pair_codes.issue(sign::now_f64());
        let mut urls = self.hub_addresses();
        for entry in &mut urls {
            let url = entry["url"].as_str().unwrap_or("");
            entry["url"] = json!(format!("{url}/pair?t={key}"));
        }
        let result = json!({"ok": true, "expires": TTL, "urls": urls, "phone_decide": self.cfg.truthy("cards_allow_login")});
        self.send_json(r, 200, &result, &[]).await
    }

    pub(crate) async fn pair_login(&self, r: &Req) -> Response<Body> {
        let q = parse_qs(&r.query);
        let token = q.get("t").and_then(|v| v.first()).map_or("", String::as_str);
        if !self.gate.auth.on() || !self.pair_codes.take(token, sign::now_f64()) {
            return web::text("GET", &r.target, 403, "这个二维码过期了或已经用过：在电脑上的舰桥重新点「手机扫码登录」。");
        }
        let row = py::py_json(&json!({"t": sign::now(), "ip": r.ip, "ua": py::cut(r.header("user-agent").unwrap_or(""), 160)})) + "\n";
        let audit = async {
            tokio::fs::create_dir_all(&self.state).await?;
            let mut f = tokio::fs::OpenOptions::new().create(true).append(true)
                .open(self.state.join("pair_audit.jsonl")).await?;
            f.write_all(row.as_bytes()).await
        };
        if audit.await.is_err() {
            return web::text("GET", &r.target, 500, "扫码登录记录写不了，请联系管理员。");
        }
        let message = format!("{} 扫码登录了舰桥（30 天）", r.ip);
        if tokio::task::block_in_place(|| self.live_event(&self.gate.machine, "info", &message, "auth", &r.ip)).is_err() {
            return web::text("GET", &r.target, 503, "实时事件记录未就绪，请重新扫码。");
        }
        Response::builder().status(302).header("location", "/")
            .header("set-cookie", Auth::cookie(&self.gate.auth.issue(), DAYS * 86400))
            .header("content-length", "0").header("cache-control", "no-cache").body(Body::empty()).unwrap()
    }

    pub(crate) async fn visibility_salt(&self, r: &Req) -> Response<Body> {
        if !self.gate.listed(&r.ip) {
            return self.send_json(r, 403, &json!({"ok": false, "error": "只给四台机器"}), &[]).await;
        }
        let salt = self.filter.ask(&json!({"op": "salt"})).await;
        match salt {
            Ok(salt) => {
                let text = salt["salt"].as_str().unwrap_or("");
                self.send_json(r, 200, &json!({"ok": !text.is_empty(), "salt": text}), &[]).await
            }
            Err(_) => self.send_json(r, 503, &json!({"ok": false, "error": "可见性名单未就绪"}), &[]).await,
        }
    }

    pub(crate) async fn shutdown_api(&self, r: &Req) -> Response<Body> {
        // 本机浏览器里任一网页 `<img src=http://127.0.0.1:端口/api/shutdown>` 也是回环来源：浏览器发起的跨站请求一律不认。
        // curl、自检、更新脚本不带 Sec-Fetch-Site / Origin，照旧可用；地址栏手敲是 Sec-Fetch-Site: none，也照旧可用。
        // shortcut: 仅拦现代浏览器跨站以保持 GET 兼容 plugin.toml/selftest/外部脚本（单用户四机无 Safari 15）；改 POST + X-Bridge 已由机主 2A 定于 0.4.1 单独切换。
        let cross_site = r.header("origin").is_some()
            || r.header("sec-fetch-site").is_some_and(|site| !matches!(site, "same-origin" | "none"));
        let local = matches!(r.ip.as_str(), "127.0.0.1" | "::1") && !cross_site;
        let reply = self.send_json(r, if local { 200 } else { 403 }, &json!({"ok": local}), &[]).await;
        if local && r.method == "GET" && reply.status() == 200 {
            self.shutdown.send_replace(true);
        }
        reply
    }
}

#[test]
fn pairing_uses_code_once_and_expires() {
    let pair = PairCodes::default();
    let key = pair.issue(100.0);
    assert!(pair.take(&key, 400.0));
    assert!(!pair.take(&key, 401.0));
    let key = pair.issue(500.0);
    assert!(!pair.take(&key, 800.1));
    assert!(!pair.take(&key, 600.0));
}
