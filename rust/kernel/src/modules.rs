//! 阶段 6 后半一个一个搬进来的模块的路由（rust/PHASE6B.md）：清单里标 module = "<名字>"；config 的 kernel_off 写了它就不接，照旧转给原版。
//! 还在原版的那一半经 /_py/* 问原版（pyup.rs），那个模块搬进来以后改成内核自己答。

use axum::body::Body;
use http::Response;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::Kernel;
use crate::cron::CronEnv;
use crate::data::{Errs, get_fail, log_fail};
use crate::digest::{self, DigestEnv};
use crate::kitcall::CallErr;
use crate::llm::{self, Llm, Scrub};
use crate::plugins::Req;
use crate::py::{Fail, Res, py_str};
use crate::records::{self, RecEnv};

/// "类名: 说明" → Fail
pub fn fail_of(e: &str) -> Fail {
    let (k, m) = e.split_once(": ").unwrap_or(("RuntimeError", e));
    if k == "ValueError" { Fail::value(m) } else { Fail::other(k, m) }
}

/// 同步模块的外部调用；只能在后台线程或 block_in_place 里用。
pub(crate) struct ModuleEnv<'a> {
    pub k: &'a Kernel,
    pub rt: tokio::runtime::Handle,
}

impl ModuleEnv<'_> {
    pub(crate) fn filter(&self, req: Value) -> Res<Value> {
        self.rt.block_on(self.k.filter.ask(&req)).map_err(|e| fail_of(&e))
    }

    fn filter_text(&self, req: Value) -> Res<Option<String>> {
        let v = self.filter(req)?;
        if v["none"].as_bool() == Some(true) {
            return Ok(None);
        }
        let text = v["text"].as_str().ok_or_else(|| Fail::other("RuntimeError", "过滤子进程没有回文本"))?;
        Ok(Some(text.to_string()))
    }

    pub(crate) fn llm(&self) -> Llm<'_> {
        Llm { scrub: self, usage: Some(self.k.state.join("llm_usage.jsonl")), env: &|k| std::env::var(k).ok() }
    }
}

impl Scrub for ModuleEnv<'_> {
    fn scrub(&self, text: &str, viewer: Option<&str>) -> Option<String> {
        self.filter_text(json!({"op": "vscrub", "text": text, "viewer": viewer})).unwrap_or_else(|_| Some("■■".into()))
    }
    fn mask(&self, text: &str) -> Option<String> {
        self.filter_text(json!({"op": "mask", "text": text})).unwrap_or_else(|_| Some("■■".into()))
    }
}

impl RecEnv for ModuleEnv<'_> {
    fn git(&self, repo: &Path, args: &[&str]) -> Res<String> {
        let mut cmd = std::process::Command::new("git");
        cmd.arg("--git-dir").arg(repo).args(args);
        let done = crate::proc::run(&mut cmd, 60).map_err(|e| Fail::other("OSError", e))?
            .ok_or_else(|| Fail::other("TimeoutExpired", format!("Command '{cmd:?}' timed out after 60 seconds")))?;
        Ok(String::from_utf8_lossy(&done.out).into_owned())
    }
    fn visible(&self, repo: &str) -> Res<bool> {
        Ok(self.filter(json!({"op": "visible", "repo": repo, "who": null}))?["ok"] == json!(true))
    }
    fn scrub(&self, text: &str) -> Res<Option<String>> {
        self.filter_text(json!({"op": "vscrub", "text": text, "viewer": null}))
    }
    fn llm(&self, user: &Value) -> Result<Value, String> {
        let cfg = llm::conf(self.k.cfg.get("records"), None);
        self.llm().json_call(&cfg, records::SUM_SYSTEM, user, &records::sum_schema(), "record_session", 120.0, "工作记录库", None, None)
            .map(|(v, _)| v)
    }
}

impl DigestEnv for ModuleEnv<'_> {
    fn repos(&self) -> Res<Vec<(String, PathBuf)>> {
        self.k.records.repos(self)
    }

    fn git(&self, path: &Path, args: &[&str]) -> Res<String> {
        RecEnv::git(self, path, args)
    }

    fn review(&self, conf: &Map<String, Value>, user: &Value) -> Result<(Value, Value), String> {
        self.llm().json_call(conf, digest::SYSTEM, user, &digest::schema(), "repo_review", 900.0, "月底消化", None, None)
    }

    fn refresh_records(&self) -> Res<()> {
        if self.k.owns("records") {
            self.k.records.build(self, "月底消化");
        } else {
            self.k.py.call("records/build", &json!({"why": "月底消化"}), 600).map_err(|e| fail_of(&e))?;
        }
        Ok(())
    }
}

impl CronEnv for ModuleEnv<'_> {
    fn hosts(&self) -> Vec<String> {
        let kc = &self.k.remote.kc;
        let hosts = kc.hosts();
        let mut names = hosts.names();
        names.retain(|h| hosts.route(h) != "off");
        names.sort_by_key(|h| h != &kc.hub);
        names
    }

    fn call(&self, host: &str, args: &[&str]) -> Result<Value, CallErr> {
        let args: Vec<String> = args.iter().map(|s| (*s).into()).collect();
        self.k.remote.kc.call(host, "kit-cron", &args, 120, &|b| self.k.decode_kit_error(&self.rt, b))
    }

    fn schedule(&self) -> String {
        std::fs::read_to_string(self.k.filter.kit.join("ops/schedule.md")).unwrap_or_default()
    }

    fn event(&self, host: &str, msg: &str, ip: &str) {
        if self.k.live_event(host, "info", msg, "job", ip).is_err() {
            eprintln!("bridge：定时任务已重跑，实时页没收到事件");
        }
    }
}

pub(crate) fn qs1(r: &Req) -> Map<String, Value> {
    // urllib.parse.parse_qs 只以 & 分隔；现有查询解析器额外兼容分号。
    crate::plugins::parse_qs(&r.query.replace(';', "%3B"))
        .into_iter().filter_map(|(k, v)| v.into_iter().next().map(|s| (k, Value::String(s)))).collect()
}

impl Kernel {
    pub fn owns(&self, module: &str) -> bool {
        self.owned.iter().any(|m| m == module)
    }

    async fn module_reply(&self, r: &Req, res: Res<Value>, how: Errs) -> Response<Body> {
        let (code, v) = match res {
            Ok(v) => (200, v),
            Err(f) => {
                log_fail(&r.method, &r.path, &f);
                get_fail(&f, how)
            }
        };
        self.send_json(r, code, &v, &[]).await
    }

    /// 月底消化的 view（digest.py 还在原版时经 /_py/digest/view 问）
    fn digest_view(&self) -> Res<Value> {
        if self.owns("digest") {
            Ok(self.digest.view(crate::sign::now_f64()))
        } else {
            self.py.call("digest/view", &json!({}), 60).map_err(|e| fail_of(&e))
        }
    }

    pub fn start_modules(self: &Arc<Self>) {
        let rt = tokio::runtime::Handle::current();
        if self.onboard.is_some() {
            let recovered = self.plugin_enabled("nodes") && tokio::task::block_in_place(|| self.recover_devices(&rt));
            if !recovered {
                let k = self.clone();
                let rt = rt.clone();
                tokio::spawn(async move {
                    let suite = k.registry.suite("nodes").unwrap();
                    loop {
                        let generation = k.suites.wait_enabled(suite).await;
                        let (device, rt) = (k.clone(), rt.clone());
                        if k.suites.run_job(suite, generation, "device-recover", move || device.recover_devices(&rt)).await == Some(true) { break; }
                        tokio::time::sleep(Duration::from_secs(5)).await;
                    }
                });
            }
        }
        if self.owns("records") && self.records.on {
            let (owner, k, rt) = (self.clone(), self.clone(), rt.clone());
            tokio::spawn(async move {
                let suite = owner.registry.suite("records").unwrap();
                owner.suites.repeat(suite, "records-loop", Duration::ZERO, Duration::from_secs(600), move || {
                    if k.records.due() {
                        k.records.build(&ModuleEnv { k: &k, rt: rt.clone() }, "定时");
                    }
                }).await;
            });
        }
        if self.owns("digest") && self.digest.on {
            let (owner, k) = (self.clone(), self.clone());
            tokio::spawn(async move {
                let suite = owner.registry.suite("digest").unwrap();
                let every = Duration::from_secs(1800);
                owner.suites.repeat(suite, "digest-loop", every, every, move || {
                    if k.digest.auto_due(crate::sign::now_f64()) {
                        let _ = k.digest.run(&ModuleEnv { k: &k, rt: rt.clone() }, "到期前自动");
                    }
                }).await;
            });
        }
    }

    fn recover_devices(self: &Arc<Self>, rt: &tokio::runtime::Handle) -> bool {
        if let Some(onboard) = self.onboarding(rt.clone())
            && let Err(e) = onboard.recover() {
            eprintln!("接入中心恢复：{}", e.text());
            return false;
        }
        true
    }

    /// server.py 的薄壳经签名入口调用仍在原版用到的几个方法。
    pub async fn kernel_modules(self: &Arc<Self>, req: axum::extract::Request) -> Response<Body> {
        let body = axum::body::to_bytes(req.into_body(), 2 << 20).await
            .ok().and_then(|raw| serde_json::from_slice::<Value>(&raw).ok()).unwrap_or_default();
        let out = match body["op"].as_str() {
            Some("cards.check_choice") => self.check_card_choice(
                body["kind"].as_str().unwrap_or(""), body["choice"].as_str().unwrap_or(""),
            ).map(|()| Value::Null),
            Some("records.build") if self.owns("records") => tokio::task::block_in_place(|| {
                let env = ModuleEnv { k: self, rt: tokio::runtime::Handle::current() };
                Ok(json!(self.records.build(&env, &py_str(&body["why"]))))
            }),
            Some("records.search") if self.owns("records") => {
                let src: Option<Vec<String>> = body["src"].as_array().map(|a| a.iter().map(py_str).collect());
                self.records.search(body["q"].as_str().unwrap_or(""), &body["k"], src.as_deref()).map(|hits| json!(hits))
            }
            Some("digest.view") if self.owns("digest") => Ok(self.digest.view(crate::sign::now_f64())),
            Some("digest.summary") if self.owns("digest") => Ok(self.digest.summary()),
            Some("ask.running") if self.owns("ask") => Ok(json!(self.ask.running())),
            Some("live.job_start") if self.onboard.is_some() => Err(Fail::value("由内核接入中心启动长任务")),
            Some(op) if op.starts_with("live.") && self.live.get().is_some() => self.live_shell(op, &body).await,
            Some(op) if op.starts_with("nodes.") && self.nodes.is_some() => self.nodes_shell(op, &body).await,
            Some(op) if op.starts_with("onboard.") && self.onboard.is_some() => tokio::task::block_in_place(|| {
                let o = self.onboarding(tokio::runtime::Handle::current()).unwrap();
                match op {
                    "onboard.busy" => o.busy(),
                    "onboard.decide" => o.decide(&body["card"], body["choice"].as_str().unwrap_or(""),
                        body["ip"].as_str().unwrap_or("")).map(|()| Value::Null),
                    _ => Err(Fail::value("没有这个内核方法")),
                }
            }),
            Some(op @ ("memory.context" | "memory.write")) if self.owns("memory") => tokio::task::block_in_place(|| {
                let rt = tokio::runtime::Handle::current();
                let decode = |b: &[u8]| self.decode_kit_error(&rt, b);
                let arg = |key| body.get(key).filter(|x| crate::config::truthy(Some(x))).map_or(String::new(), py_str);
                if op == "memory.context" {
                    self.remote.memory_context(body.get("project"), &arg("goal"), &decode)
                } else {
                    self.remote.memory_write(body.get("project"), &arg("caller"), &arg("text"), &decode).map(|()| Value::Null)
                }
            }),
            _ => Err(Fail::value("没有这个内核方法")),
        };
        let reply = match out {
            Ok(v) => json!({"ok": true, "v": v}),
            Err(f) => {
                let n = f.named();
                let (k, m) = n.split_once(": ").unwrap_or(("RuntimeError", n.as_str()));
                json!({"ok": false, "type": k, "error": m})
            }
        };
        Response::builder().status(200).header("content-type", "application/json; charset=utf-8").body(Body::from(reply.to_string())).unwrap()
    }

    pub async fn module_get(self: &Arc<Self>, handler: &str, r: Req) -> Response<Body> {
        match handler {
            "live" => self.live.get().unwrap().route_get(self, r).await,
            "nodes" => {
                let view = tokio::task::block_in_place(|| self.nodes_view());
                self.send_json(&r, 200, &view, &[]).await
            }
            "onboard" => {
                let res = tokio::task::block_in_place(|| self.onboarding(tokio::runtime::Handle::current()).unwrap().view());
                self.module_reply(&r, res, Errs::None).await
            }
            "busy" | "wins" => {
                let res = tokio::task::block_in_place(|| {
                    if handler == "busy" { self.busy_view() } else { self.wins_view() }
                });
                self.module_reply(&r, res, Errs::None).await
            }
            "usage" => {   // server.py：dict(USAGE.view(), digest=DIGEST.view())
                let res = tokio::task::block_in_place(|| -> Res<Value> {
                    let mut v = self.usage.view()?;
                    v["digest"] = self.digest_view()?;
                    Ok(v)
                });
                self.module_reply(&r, res, Errs::None).await
            }
            "records" => self.module_reply(&r, self.records.handle_get(&r.path, &qs1(&r)), Errs::Arg).await,
            "digest" => self.module_reply(&r, self.digest_view(), Errs::None).await,
            "cron" => {
                let force = qs1(&r).contains_key("force");
                if !force && let Some((value, expired)) = self.cron.recent(crate::sign::now_f64()) {
                    if expired {
                        self.refresh_read("cron", |k, rt| {
                            let env = ModuleEnv { k: &k, rt };
                            k.cron.refresh(&env);
                        });
                    }
                    return self.module_reply(&r, Ok(value), Errs::None).await;
                }
                let res = tokio::task::block_in_place(|| {
                    let env = ModuleEnv { k: self, rt: tokio::runtime::Handle::current() };
                    self.cron.view(&env, force)
                });
                self.module_reply(&r, res, Errs::None).await
            }
            _ => crate::proxy::text(500, "内核里没有这个处理"),
        }
    }

    pub async fn module_post(self: &Arc<Self>, handler: &str, r: Req, body: Map<String, Value>) -> Response<Body> {
        if handler == "live" {
            return self.live.get().unwrap().route_post(self, r, body).await;
        }
        if handler == "nodes" {
            let res = tokio::task::block_in_place(|| self.nodes.as_ref().unwrap().post(&r.path, &Value::Object(body), &r.ip));
            return self.post_reply(&r, res).await;
        }
        if handler == "onboard" {
            let res = tokio::task::block_in_place(|| self.onboarding(tokio::runtime::Handle::current()).unwrap().post(&r.path, &Value::Object(body), &r.ip));
            return self.post_reply(&r, res).await;
        }
        if handler == "memory_post" {
            return self.data_post(handler, r, body).await;
        }
        if handler == "memory_add" {
            let rt = tokio::runtime::Handle::current();
            let decode = |b: &[u8]| self.decode_kit_error(&rt, b);
            let res = tokio::task::block_in_place(|| self.remote.memory_add(&body, &r.ip, &decode));
            return self.post_reply(&r, res).await;
        }
        if handler == "ask" {
            let Ok(who) = self.visibility_subject(&r).await else { return crate::proxy::text(503, "输出过滤没就绪"); };
            let res = tokio::task::block_in_place(|| {
                let env = ModuleEnv { k: self, rt: tokio::runtime::Handle::current() };
                self.ask.handle(&env, &body, &r.ip, who.as_deref())
            });
            return self.post_reply(&r, res).await;
        }
        if handler == "cron_rerun" {
            let res = tokio::task::block_in_place(|| {
                let env = ModuleEnv { k: self, rt: tokio::runtime::Handle::current() };
                self.cron.rerun(&env, &body, &r.ip)
            });
            return self.post_reply(&r, res).await;
        }
        if handler == "digest_run" {
            let res = tokio::task::block_in_place(|| {
                let env = ModuleEnv { k: self, rt: tokio::runtime::Handle::current() };
                self.digest.request(&env, &body)
            }).and_then(|reply| match reply {
                Some(v) => Ok(v),
                None => self.start_digest(),
            });
            return self.post_reply(&r, res).await;
        }
        if handler != "records_build" {
            return crate::proxy::text(500, "内核里没有这个处理");
        }
        if !self.records.begin() {
            return self.send_json(&r, 200, &json!({"ok": true, "started": false, "note": "正在建"}), &[]).await;
        }
        let k = self.clone();
        let rt = tokio::runtime::Handle::current();
        let res = std::thread::Builder::new().name("records-build".into()).spawn(move || {
            let env = ModuleEnv { k: &k, rt };
            k.records.build_started(&env, "手动");
        }).map(|_| json!({"ok": true, "started": true})).map_err(|e| {
            self.records.release();
            Fail::other("RuntimeError", e.to_string())
        });
        self.module_reply(&r, res, Errs::None).await
    }

    fn start_digest(self: &Arc<Self>) -> Res<Value> {
        if !self.digest.begin() {
            return Ok(json!({"ok": true, "started": false, "note": "在跑"}));
        }
        let k = self.clone();
        let rt = tokio::runtime::Handle::current();
        std::thread::Builder::new().name("digest-run".into()).spawn(move || {
            let env = ModuleEnv { k: &k, rt };
            if let Err(f) = k.digest.run_started(&env, "手动") {
                eprintln!("bridge：月底消化出错：{}", f.named());
            }
        }).map_err(|e| {
            self.digest.release();
            Fail::other("RuntimeError", e.to_string())
        })?;
        Ok(json!({"ok": true, "started": true}))
    }
}
