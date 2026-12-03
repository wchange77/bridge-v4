//! 实时页的对外路由和 Python 薄壳经签名调用的方法。
use std::io::Write;
use std::sync::Arc;

use axum::body::Body;
use http::Response;
use serde_json::{Map, Value, json};

use crate::Kernel;
use crate::data::{Errs, get_fail, log_fail};
use crate::kitcall::CallErr;
use crate::modules::{fail_of, qs1};
use crate::plugins::Req;
use crate::py::{self, Fail, Res};

use super::Live;

impl Live {
    pub(crate) async fn route_get(self: &Arc<Self>, k: &Arc<Kernel>, r: Req) -> Response<Body> {
        if r.path == "/api/live/stream" {
            if r.method == "HEAD" {
                return super::stream::response(Body::empty());
            }
            return self.stream_for(k.clone(), r);
        }
        let res = tokio::task::block_in_place(|| self.get(&r.path, &qs1(&r)));
        let (code, v) = match res {
            Ok(Some(v)) => (200, v),
            Ok(None) => (404, json!({"ok": false, "error": "没有这个接口"})),
            Err(f) => {
                log_fail(&r.method, &r.path, &f);
                get_fail(&f, Errs::Arg)
            }
        };
        k.send_json(&r, code, &v, &[]).await
    }

    /// 入口先验了 X-Bridge、正文和登录。看不见的仓名、目录或命令在审计前拒绝。
    pub(crate) async fn route_post(self: &Arc<Self>, k: &Kernel, r: Req, b: Map<String, Value>) -> Response<Body> {
        if !k.gate.listed(&r.ip) && !k.cfg.truthy("jobs_allow_login") {
            return k.send_json(&r, 403, &json!({"ok": false, "error": "启动/停止长任务只能在四台机器上操作（config 的 jobs_allow_login 可以放开给口令登录的设备）"}), &[]).await;
        }
        if !matches!(r.ip.as_str(), "127.0.0.1" | "::1") && !k.gate.auth.valid(r.cookie()) {
            return k.send_json(&r, 403, &json!({"ok": false, "error": "此操作需在舰桥主机本机执行或用口令登录"}), &[]).await;
        }
        let Ok(who) = k.visibility_subject(&r).await else {
            return crate::proxy::text(503, "输出过滤没就绪");
        };
        let visible = |raw: String| {
            let who = &who;
            async move {
                let v = k.filter.ask(&json!({"op": "vscrub", "text": raw, "viewer": who})).await?;
                Ok::<bool, String>(if v["none"] == true { who.as_deref() == Some("ops") } else { v["text"].as_str() == Some(&raw) })
            }
        };
        let Ok(allowed) = visible(py::py_json(&json!(b))).await else {
            return crate::proxy::text(503, "输出过滤没就绪");
        };
        let mut target_allowed = allowed;
        if allowed && matches!(r.path.as_str(), "/api/jobs/stop" | "/api/jobs/rerun") {
            match tokio::task::block_in_place(|| self.job_target(&b)) {
                Ok(Some(job)) => match visible(py::py_json(&job)).await {
                    Ok(v) => target_allowed = v,
                    Err(_) => return crate::proxy::text(503, "输出过滤没就绪"),
                },
                Ok(None) => target_allowed = false,
                Err(f) => return k.post_reply(&r, Err(f)).await,
            }
        }
        if !target_allowed {
            return k.send_json(&r, 200, &json!({"ok": false, "error": "没有这个仓库或无权访问"}), &[]).await;
        }
        k.post_reply(&r, self.audited_post(k, &r.path, &b, &r.ip, Some("ops")).await).await
    }

    async fn audited_post(self: &Arc<Self>, k: &Kernel, route: &str, b: &Map<String, Value>, ip: &str, actor: Option<&str>) -> Res<Value> {
        let line = py::py_json(&json!({"t": crate::sign::now() as i64, "ip": ip, "who": actor, "path": route, "body": b}));
        let scrubbed = k.filter.ask(&json!({"op": "scrub", "text": line})).await.map_err(|e| fail_of(&e))?;
        let line = scrubbed["text"].as_str().ok_or_else(|| Fail::other("RuntimeError", "输出过滤没就绪"))?;
        let path = k.state.join("jobs_audit.jsonl");
        let audit = || -> std::io::Result<()> {
            let _guard = self.jobs_audit.lock().unwrap();
            std::fs::create_dir_all(&k.state)?;
            std::fs::OpenOptions::new().create(true).append(true).open(&path)?.write_all(format!("{line}\n").as_bytes())
        };
        tokio::task::block_in_place(|| {
            audit().map_err(|e| Fail::other("OSError", py::os_fail(&e, &path).text()))?;
            self.post(route, b, ip)
        })
    }
}

impl Kernel {
    pub(crate) fn live_event(&self, host: &str, level: &str, msg: &str, kind: &str, ip: &str) -> Result<(), String> {
        if let Some(page) = self.live.get() {
            page.event(Some(host), level, msg, Some(kind), (!ip.is_empty()).then_some(ip));
            Ok(())
        } else {
            self.py.call("live/event", &json!({"host": host, "level": level, "msg": msg, "kind": kind, "ip": ip}), 30).map(|_| ())
        }
    }

    pub(crate) async fn live_shell(&self, op: &str, call: &Value) -> Res<Value> {
        let page = self.live.get().unwrap();
        let s = |key| call[key].as_str().unwrap_or("");
        let b = |key| crate::config::truthy(call.get(key));
        match op {
            "live.event" => {
                page.event(call["host"].as_str(), s("level"), s("msg"), call["kind"].as_str(), call["by"].as_str());
                Ok(Value::Null)
            }
            "live.hosts" => {
                if b("refresh") {
                    tokio::task::block_in_place(|| {
                        self.remote.kc.invalidate_hosts();
                        page.load_hosts();
                    });
                }
                Ok(page.hosts_view())
            }
            "live.jobs_cached" => Ok(page.jobs_cached()),
            "live.jobs_refresh" => {
                page.refresh_bg(false);
                Ok(Value::Null)
            }
            "live.jobs_get" => Ok(tokio::task::block_in_place(|| page.jobs_get(b("force")))),
            "live.job_start" => {
                if !self.cfg.truthy("onboard_enabled") || s("ip") != "舰桥接入中心" {
                    return Err(Fail::value("只有接入中心能走此入口"));
                }
                let body = py::as_dict(&call["body"], "get")?;
                page.audited_post(self, "/api/jobs", body, "舰桥接入中心", Some("舰桥接入中心")).await
            }
            "live.argv" | "live.call" => {
                let tool = s("tool");
                if tool != "kit" && !(tool.starts_with("kit-") && tool.bytes().all(|c| c.is_ascii_lowercase() || c == b'-')) {
                    return Err(Fail::value("没有这个 agent-kit 工具"));
                }
                let args: Vec<_> = super::arr(&call["args"]).iter().map(py::py_str).collect();
                let k = &self.remote.kc;
                let rt = tokio::runtime::Handle::current();
                tokio::task::block_in_place(|| {
                    if op == "live.argv" {
                        k.argv(s("host"), tool, &args).map(|v| json!(v))
                    } else {
                        let timeout = call["seconds"].as_u64().unwrap_or(40).clamp(1, 2400);
                        k.call(s("host"), tool, &args, timeout, &|raw| self.decode_kit_error(&rt, raw))
                    }.map_err(|e| match e {
                        CallErr::Value(s) => Fail::value(s),
                        CallErr::Runtime(s) => Fail::other("RuntimeError", s),
                    })
                })
            }
            _ => Err(Fail::value("没有这个内核方法")),
        }
    }
}
