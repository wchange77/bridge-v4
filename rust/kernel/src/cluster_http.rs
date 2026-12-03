
use axum::body::Body;
use http::Response;
use serde_json::{Map, Value, json};
use std::sync::Arc;

use crate::Kernel;
use crate::cluster::Cluster;
use crate::data::{log_fail, post_fail};
use crate::plugins::Req;
use crate::py::{self, Fail, Res, py_str};

impl Kernel {
    fn cl(&self) -> Arc<Cluster> {
        self.cluster.get().cloned().expect("审批卡没搭起来却接了它的路由")
    }

    /// 在后台线程里跑这一簇的同步代码
    async fn blocking<T: Send + 'static>(&self, f: impl FnOnce(Arc<Cluster>) -> T + Send + 'static) -> T {
        let c = self.cl();
        tokio::task::spawn_blocking(move || f(c)).await.expect("审批卡的线程崩了")
    }


    fn audit_line(&self, file: &str, line: &str) {
        let _ = std::fs::create_dir_all(&self.state);
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(self.state.join(file)) {
            let _ = writeln!(f, "{line}");
        }
    }

    pub(crate) async fn post_reply(&self, r: &Req, res: Res<Value>) -> Response<Body> {
        match res {
            Ok(v) => self.send_json(r, 200, &v, &[]).await,
            Err(f) => {
                log_fail(&r.method, &r.path, &f);
                let (code, v) = post_fail(&f);
                self.send_json(r, code, &v, &[]).await
            }
        }
    }

    /// 这一簇的读接口
    pub async fn cluster_get(&self, handler: &str, r: Req) -> Response<Body> {
        match handler {
            "cards" => { let v = self.blocking(|c| c.cards.view()).await; self.send_json(&r, 200, &v, &[]).await }
            _ => crate::proxy::text(500, "内核里没有这个处理"),
        }
    }

    /// 这一簇的写接口（post_body 已经查过 X-Bridge、大小、JSON 对象；who = four / phone 的门和审计也做了）
    pub async fn cluster_post(&self, handler: &str, r: Req, body: Map<String, Value>) -> Response<Body> {
        let ip = r.ip.clone();
        match handler {
            "cards_ask" | "cards_ask_close" => {
                let close = handler == "cards_ask_close";
                let res = self.blocking(move |c| {
                    let chk = |t: &str| c.ask_check(t);
                    if close { c.cards.ask_close(&body, &ip, Some(&chk)) } else { c.cards.ask(&body, &ip, Some(&chk)) }
                }).await;
                self.post_reply(&r, res).await
            }
            "cards_decide" => { let res = self.blocking(move |c| c.cards.decide(&body, &ip)).await; self.post_reply(&r, res).await }
            "cards_many" | "cards_rec" => {   // 批量处理 / 全部按推荐：只收四台（手机不行）、逐张记审计
                let rec = handler == "cards_rec";
                if !self.gate.listed(&r.ip) {
                    let e = if rec { "全部按推荐只能在四台机器上做" } else { "批量处理审批卡只能在四台机器上做" };
                    return self.send_json(&r, 403, &json!({"ok": false, "error": e}), &[]).await;
                }
                let choice = body.get("choice").cloned().unwrap_or(Value::Null);
                let res = self.blocking(move |c| if rec { c.cards.decide_rec(&body, &ip) } else { c.cards.decide_many(&body, &ip) }).await;
                if let Ok(v) = &res {
                    let t = crate::sign::now() as i64;
                    for x in v["done"].as_array().cloned().unwrap_or_default() {
                        let b = if rec { let mut m = x.as_object().cloned().unwrap_or_default(); m.insert("rec".into(), json!(true)); Value::Object(m) } else { json!({"id": x, "choice": choice}) };
                        self.audit_line("cards_audit.jsonl", &py::py_json(&json!({"t": t, "ip": r.ip, "path": r.path, "body": b})));
                    }
                }
                self.post_reply(&r, res).await
            }
            "work_post" => {   // 开工 / 收工：只收四台机器自己的登记
                if !self.gate.listed(&r.ip) {
                    return self.send_json(&r, 403, &json!({"ok": false, "error": "开工 / 收工只收四台机器自己的登记"}), &[]).await;
                }
                let who = crate::data::Who { gate: &self.gate, data: &self.data };
                let res = self.data.work_post(&body, &r.ip, &who);
                self.post_reply(&r, res).await
            }
            _ => crate::proxy::text(500, "内核里没有这个处理"),
        }
    }

    /// POST /_kernel/cluster {op, …}：原版的薄壳来问（签名已经核过）。回 {ok: true, v} 或 {ok: false, type, error}
    pub async fn kernel_cluster(&self, req: axum::extract::Request) -> Response<Body> {
        use http_body_util::BodyExt;
        let raw = req.into_body().collect().await.map(|b| b.to_bytes()).unwrap_or_default();
        let b: Value = serde_json::from_slice(&raw).unwrap_or_default();
        let op = b["op"].as_str().unwrap_or("").to_string();
        let out = self.blocking(move |c| shell_op(&c, &op, &b)).await;
        let v = match out {
            Ok(v) => json!({"ok": true, "v": v}),
            Err(f) => {
                let n = f.named();
                let (k, m) = n.split_once(": ").unwrap_or(("RuntimeError", n.as_str()));
                json!({"ok": false, "type": k, "error": m})
            }
        };
        Response::builder().status(200).header("content-type", "application/json; charset=utf-8").body(Body::from(v.to_string())).unwrap()
    }
}

fn shell_op(c: &Arc<Cluster>, op: &str, b: &Value) -> Res<Value> {
    let s = |k: &str| b.get(k).map(py_str).unwrap_or_default();
    match op {
        "cards.view" => Ok(c.cards.view()),
        "cards.all" => Ok(c.cards.all()),
        "cards.open" => {
            let extra = b["extra"].as_object().cloned().unwrap_or_default();
            let card = c.cards.open(&s("kind"), &s("ref"), &s("title"), &s("reason"), b["options"].as_array().cloned().unwrap_or_default(), &s("source"), &s("link"), extra);
            Ok(card.to_json())
        }
        "cards.close" => {
            let ch = b.get("choice").filter(|v| !v.is_null()).map(py_str);
            c.cards.close(&s("kind"), &s("ref"), &s("by"), &s("note"), ch.as_deref());
            Ok(Value::Null)
        }
        "cards.annotate" => c.cards.annotate(&s("id"), b["fields"].as_object().cloned().unwrap_or_default()).map(|x| json!(x)),
        "cards.notify" => Ok(json!(c.notify(&s("title"), &s("msg")))),
        "cards.register" => {   // 原版那边登记的卡种：on / rec / say / group / batch
            let batch: Vec<String> = b["batch"].as_array().map(|a| a.iter().map(py_str).collect()).unwrap_or_default();
            c.py_kind(&s("kind"), &s("what"), &batch);
            Ok(Value::Null)
        }
        _ => Err(Fail::value(format!("内核没有薄壳要的 {op}"))),
    }
}
