mod clean;
mod plugins;
mod pod;
mod shared;
#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::{extract::Request, response::{IntoResponse, Response}};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{auth::{NodeScope, Who, bearer}, config::truthy, data, plugins::{Req, parse_qs}, py,
    vessel::{VesselCtx, alerts, decisions, intel_bridge}, web::{self, Rendered}};
use super::{Members, registry::{Level, WriteBy, grants, level, list, low, lower, val},
    static_files, store::{Error, Result, invalid}, view::{self, Access, Principal}};

const COOKIE: &str = "bridge_member";
const CLEAN_PUBLIC_KEY: &str = "/api/vessel/clean/public-key";
const PUBLIC: [&str; 3] = ["/app.css", "/icon.svg", "/icon.ico"];
pub(super) const DENIED_DECISION: &str = "只能改自己读写的项目";

#[derive(Clone, Copy)]
enum Route {
    Login, Admin, Health, Busy, Ui, Whoami, Status,
    /// Every authenticated member sees the fleet-wide published device health summary.
    /// Non-owners still have unauthorized project/repository labels redacted.
    /// Device alert cards use their own member-scoped visibility.
    Fleet,
    FleetReport, Alerts, Decisions, Files, WeeklyUpload, Components, Plugins, PluginDispatch, PluginExt,
    Pod, Clean, CleanNode, LinkWhoami, Asset,
}

impl Route {
    fn find(r: &Req) -> Option<Self> {
        let get = matches!(r.method.as_str(), "GET" | "HEAD");
        let post = r.method == "POST";
        let path = &r.path;
        match path.as_str() {
            "/api/login" | "/api/logout" if post => Some(Self::Login),
            "/api/health" if get => Some(Self::Health),
            "/api/busy" if get => Some(Self::Busy),
            "/api/ui" if get => Some(Self::Ui),
            "/api/whoami" if get => Some(Self::Whoami),
            "/api/status" if get => Some(Self::Status),
            "/api/fleet" if get => Some(Self::Fleet),
            "/api/vessel/fleet/report" if post => Some(Self::FleetReport),
            "/api/vessel/alerts" if get => Some(Self::Alerts),
            "/api/vessel/alerts/ack" if post => Some(Self::Alerts),
            "/api/decisions" if get || post => Some(Self::Decisions),
            "/api/vessel/link/whoami" if get => Some(Self::LinkWhoami),
            "/api/vessel/files" if get || matches!(r.method.as_str(), "PUT" | "DELETE") => Some(Self::Files),
            "/api/vessel/weekly/upload" if post => Some(Self::WeeklyUpload),
            "/api/vessel/components" if get || post => Some(Self::Components),
            "/api/vessel/plugins" if get => Some(Self::Plugins),
            "/api/vessel/plugins/submit" if post => Some(Self::Plugins),
            "/api/vessel/pod" if get => Some(Self::Pod),
            "/api/vessel/pod/task" | "/api/vessel/pod/evidence" | "/api/vessel/pod/merge" | "/api/vessel/pod/rebase" if post => Some(Self::Pod),
            "/api/vessel/clean/files" | "/api/vessel/clean/search" | "/api/vessel/clean/copies" | "/api/vessel/clean/space"
            | "/api/vessel/clean/space/summary" | "/api/vessel/clean/dups" | "/api/vessel/clean/dups/pair"
            | "/api/vessel/clean/card" | CLEAN_PUBLIC_KEY if get => Some(Self::Clean),
            "/api/vessel/clean/request" if post => Some(Self::Clean),
            "/api/vessel/clean/grant" if r.method == "DELETE" => Some(Self::Clean),
            "/api/vessel/clean/grant" if get || post => Some(Self::CleanNode),
            "/api/vessel/clean/cards" if get => Some(Self::CleanNode),
            "/api/vessel/clean/index" | "/api/vessel/clean/claim" | "/api/vessel/clean/receipt" | "/api/vessel/clean/revoke" if post => Some(Self::CleanNode),
            p if post && plugins::is_plugin_dispatch_path(p) => Some(Self::PluginDispatch),
            p if post && plugins::is_plugin_action_path(p) => Some(Self::Plugins),
            p if (get || post) && p.starts_with("/api/vessel/ext/") && p.len() > "/api/vessel/ext/".len() => Some(Self::PluginExt),
            p if (get || post) && (p == "/api/members" || p.starts_with("/api/members/")) => Some(Self::Admin),
            p if get && !reserved_asset_path(p) => Some(Self::Asset),
            _ => None,
        }
    }
}

fn reserved_asset_path(path: &str) -> bool {
    let decoded = percent_encoding::percent_decode_str(path).decode_utf8_lossy();
    matches!(decoded.trim_start_matches('/').split('/').next().unwrap_or(""),
        "pair" | "spider.js" | "api" | "v1" | "_kernel" | "_py" | "mcp" |
        "rooms" | "live" | "files" | "nodes" | "cells" | "office" | "seat" | "duty" | "fix" | "spider")
}

fn member_cookie(raw: &str) -> &str {
    raw.split(';').filter_map(|p| p.trim().split_once('='))
        .find_map(|(key, value)| (key == COOKIE).then_some(value)).unwrap_or("")
}

fn cookie(r: &Req) -> &str { member_cookie(r.cookie().unwrap_or("")) }

fn presented(r: &Req) -> Option<(&str, bool)> {
    if r.headers.contains_key("authorization") {
        bearer(&r.headers).filter(|token| token.starts_with("bm_")).map(|token| (token, true))
    } else {
        Some((cookie(r), false))
    }
}

fn identity(reg: &super::registry::Registry, r: &Req, d: &Value, s: &Value) -> Option<Principal> {
    let (token, bearer) = presented(r)?;
    let (mid, m) = reg.identify(d, s, token, bearer)?;
    Some(Principal::new(mid, m))
}

fn error(msg: impl Into<String>) -> Value { json!({"ok": false, "error": msg.into()}) }

const REQUEST_BODY_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

async fn read_body(body: &mut Body, r: &Req) -> Result<Value> {
    let n = r.header("content-length").unwrap_or("0").parse::<usize>().map_err(|_| invalid("Content-Length 不是数"))?;
    if n > 2 << 20 { return Err(invalid("请求太大")); }
    if r.header("transfer-encoding").is_some() { return Err(invalid("请求体不是合法的 JSON")); }
    if n == 0 { return Ok(json!({})); }
    let bytes = tokio::time::timeout(
        REQUEST_BODY_READ_TIMEOUT,
        to_bytes(std::mem::replace(body, Body::empty()), n),
    )
    .await
    .map_err(|_| invalid("读取请求体超时"))?
    .ok()
    .filter(|b| b.len() == n)
    .ok_or_else(|| invalid("请求体不是合法的 JSON"))?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| invalid("请求体不是合法的 JSON"))?;
    if !value.is_object() { return Err(invalid("请求体要是 JSON 对象")); }
    Ok(value)
}

impl Members {
    fn cookie_header(&self, token: &str, age: i64) -> String {
        let secure = if self.secure { "; Secure" } else { "" };
        format!("{COOKIE}={token}; Max-Age={age}; Path=/; HttpOnly; SameSite=Lax{secure}")
    }
}

impl Members {
    pub(crate) fn intel_registry(&self) -> Result<Arc<Value>> { self.registry.data() }

    pub(crate) fn intel_write_lock(&self) -> Result<std::fs::File> {
        self.registry.authorized_write(WriteBy::Local)
    }

    pub(crate) fn intel_link_device(&self, headers: &http::HeaderMap, member: &str) -> vessel_intel::Result<String> {
        use vessel_intel::Error;
        let (data, sessions) = self.registry.snapshot().map_err(|_| Error::Unavailable)?;
        self.registry.identify_link(&data, &sessions, bearer(headers).ok_or(Error::Forbidden)?)
            .filter(|(id, _)| *id == member)
            .map(|(_, device)| device.to_owned())
            .ok_or(Error::Forbidden)
    }

    pub(crate) fn run_devices(&self, member: &str) -> vessel_intel::Result<std::collections::BTreeMap<String, String>> {
        let (data, sessions) = self.registry.snapshot().map_err(|_| vessel_intel::Error::Unavailable)?;
        Ok(self.registry.run_devices(&data, &sessions, member))
    }

    pub(crate) fn intel_identity(&self, headers: &http::HeaderMap) -> vessel_intel::Result<vessel_intel::Identity> {
        self.intel_snapshot(headers).map(|(identity, _)| identity)
    }

    pub(crate) fn intel_snapshot(&self, headers: &http::HeaderMap) -> vessel_intel::Result<(vessel_intel::Identity, Arc<Value>)> {
        use vessel_intel::{Error, Identity};
        let (data, sessions) = self.registry.snapshot().map_err(|_| Error::Unavailable)?;
        let identity = if headers.contains_key("authorization") {
            let token = bearer(headers).ok_or(Error::Auth)?;
            match token {
                token if token.starts_with(NodeScope::VesselLink.prefix()) => self.registry.identify_link(&data, &sessions, token)
                    .map(|(member, _)| Identity::Link(member.to_owned())),
                token if token.starts_with("bm_") => self.registry.identify(&data, &sessions, token, true)
                    .map(|(member, _)| Identity::Member(member.to_owned())),
                _ => return Err(Error::Forbidden),
            }
        } else {
            let raw = headers.get("cookie").and_then(|v| v.to_str().ok()).unwrap_or("");
            self.registry.identify(&data, &sessions, member_cookie(raw), false)
                .map(|(member, _)| Identity::Member(member.to_owned()))
        }.ok_or(Error::Auth)?;
        Ok((identity, data))
    }

    pub(crate) async fn vessel_request(&self, ip: String, req: Request, ctx: VesselCtx<'_>) -> Response<Body> {
        let (parts, mut body) = req.into_parts();
        let large_reserver = parts
            .extensions
            .get::<vessel_intel::LargeResponseReserver>()
            .cloned();
        let egress_checker = parts
            .extensions
            .get::<vessel_intel::EgressSafetyChecker>()
            .cloned();
        let mut r = Req {
            ip, method: parts.method.to_string(), path: parts.uri.path().to_string(),
            target: parts.uri.to_string(), query: parts.uri.query().unwrap_or("").to_string(),
            headers: parts.headers, members: None,
        };
        let Some(route) = Route::find(&r) else {
            return crate::suite_not_found(&r.method, &r.target, &r.headers, self.gzip_min);
        };
        r.members = Some(Access::default());
        if matches!(route, Route::LinkWhoami) {
            return self.link_whoami(&mut r);
        }
        if matches!(route, Route::CleanNode)
            || r.path == CLEAN_PUBLIC_KEY && bearer(&r.headers).is_some_and(|token| NodeScope::VesselLink.accepts(token))
        {
            return self.clean_node(&mut r, &mut body).await;
        }
        if matches!(route, Route::FleetReport) {
            return self.fleet_report(&mut r, &mut body, ctx.fleet).await;
        }
        if matches!(route, Route::PluginDispatch) && bearer(&r.headers).is_some_and(|t| t.starts_with("bvp_")) {
            return self.plugin_dispatch_token(&mut r, &mut body, ctx.plugins, ctx.intel).await;
        }
        if r.headers.contains_key("authorization") && presented(&r).is_none() {
            return self.member_deny(&mut r, 403, "成员令牌必须使用 bm_ 分域").await;
        }
        let (data, sessions) = match self.registry.snapshot() {
            Ok(s) => s,
            Err(e) => return self.member_deny(&mut r, 503, &format!("成员表读不了，先不放行：{e}")).await,
        };
        let principal = identity(&self.registry, &r, &data, &sessions);
        let who = principal.as_ref().map_or(Who::Public, Principal::who);
        r.members.as_mut().unwrap().member = principal;
        let local = matches!(r.ip.as_str(), "127.0.0.1" | "::1");

        if matches!(route, Route::Login) { return self.member_login(&mut r, &mut body).await; }
        match (&who, route) {
            (Who::Public, Route::Asset) if PUBLIC.contains(&r.path.as_str()) => return static_files::serve(&r, &self.statics).await,
            (Who::Public, Route::Asset) => return static_files::login(&r, &self.statics).await,
            (Who::Public, Route::Health | Route::Busy) if local && !r.headers.contains_key("authorization") => r.members.as_mut().unwrap().ops = true,
            (Who::Public | Who::Node(_), _) => return self.member_deny(&mut r, 401, "需要登录（成员账号）").await,
            (Who::Member, Route::Busy) => return self.member_deny(&mut r, 403, "只有管理员可以查看").await,
            _ => {}
        }

        if let Some(m) = r.members.as_ref().and_then(|a| a.member.as_ref()) {
            if r.method != "POST" && !matches!(route, Route::Asset | Route::Admin) {
                self.registry.audit(&m.id, &r.ip, "view", &r.path, true, 60);
            }
        }
        match route {
            Route::Asset => static_files::serve(&r, &self.statics).await,
            Route::Admin => self.member_admin(&mut r, &mut body, data).await,
            Route::Health => self.send_json(&r, 200, &json!({"ok":true, "version":self.version}), &[]).await,
            Route::Busy => self.send_json(&r, 200, &json!({"ok":true, "busy":[]}), &[]).await,
            Route::Ui | Route::Whoami => self.send_json(&r, 200, &json!({"ok":true}), &[]).await,
            Route::Status => self.member_git_status(&r, who == Who::Owner && parse_qs(&r.query).contains_key("force")).await,
            Route::Fleet => {
                let now = crate::sign::now() as i64;
                match tokio::task::block_in_place(|| ctx.fleet.view_rendered(now)) {
                    Ok((value, rendered)) => self.send_json_cached(&r, 200, &value, Some(&rendered), &[], |_| true).await,
                    Err(_) => self.send_json(&r, 200, &crate::fleet::snapshot(&Value::Null, 0.0, false), &[]).await,
                }
            }
            Route::Alerts => self.fleet_alerts(&mut r, &mut body, ctx.fleet).await,
            Route::Files => self.shared_files(&mut r, body, &data, egress_checker).await,
            Route::WeeklyUpload => {
                self.weekly_upload(&mut r, body, &data, ctx.intel, ctx.privacy, egress_checker)
                    .await
            }
            Route::Components => self.components_api(&mut r, &mut body, ctx.intel).await,
            Route::Plugins => self.plugins_api(&mut r, &mut body, &data, ctx.plugins).await,
            Route::PluginDispatch => self.plugin_dispatch_member(&mut r, &mut body, &data, ctx.plugins, ctx.intel).await,
            Route::PluginExt => self.plugin_ext_proxy(&mut r, body, &data, ctx.plugins).await,
            Route::Pod => {
                match ctx.migration {
                    Some(migration) if matches!(r.method.as_str(), "GET" | "HEAD") => {
                        self.migrated_pod(&mut r, migration, &data).await
                    }
                    _ => self.pod_api(&mut r, &mut body, &data).await,
                }
            }
            Route::Clean => self.clean_api(&mut r, &mut body).await,
            Route::Decisions if r.method == "POST" => {
                self.member_decision(
                    &mut r,
                    &mut body,
                    ctx.privacy,
                    large_reserver,
                    egress_checker,
                )
                .await
            }
            Route::Decisions => {
                let path = self.decisions.clone();
                match tokio::task::spawn_blocking(move || decisions::read(&path)).await {
                    Ok(Ok(mut v)) => {
                        let fallback = vessel_intel::Privacy::new(vec![]);
                        let priv_ref = ctx.privacy.unwrap_or(&fallback);
                        sanitize_decisions_doc(&mut v, priv_ref);
                        self.send_json(&r, 200, &data::decisions_view(v, Value::Null), &[]).await
                    }
                    _ => member_unavailable(&r),
                }
            }
            Route::Login | Route::LinkWhoami | Route::CleanNode | Route::FleetReport => unreachable!(),
        }
    }

    async fn migrated_pod(&self, r: &mut Req, migration: &intel_bridge::Migration, initial: &Value) -> Response<Body> {
        use crate::vessel::pod::{Error as PodError, Pod};
        use vessel_intel::Error as IntelError;

        let id = r.members.as_ref().unwrap().member.as_ref().unwrap().id.clone();
        r.members.as_mut().unwrap().raw = true;
        let Ok(_slot) = self.file_slots.clone().try_acquire_owned() else {
            return self.send_json(r, 429, &error("项目请求过多"), &[]).await;
        };
        let result = tokio::task::block_in_place(|| {
            let pod = Pod { db: &self.decisions, shared_root: &self.shared_root, git_root: &self.git.root };
            let mut value = pod::read_pod(&pod, initial, &id, r).map_err(|err| match err {
                PodError::Denied => IntelError::Forbidden,
                PodError::Invalid => IntelError::Invalid,
                PodError::Missing => IntelError::NotFound,
                _ => IntelError::Unavailable,
            })?;
            migration.augment(initial, &mut value)?;
            Ok::<Value, IntelError>(value)
        });
        match result {
            // Migration redaction and task readiness also depend on other projects and members.
            Ok(value) => self.send_json_cached(r, 200, &value, None, &[],
                |current| std::ptr::eq(initial, current) || initial == current).await,
            Err(err) => err.into_response(),
        }
    }

    async fn fleet_report(&self, r: &mut Req, body: &mut Body, fleet: &alerts::Fleet) -> Response<Body> {
        let Some(token) = bearer(&r.headers).filter(|t| NodeScope::VesselLink.accepts(t)).map(str::to_owned) else {
            return self.member_deny(r, 403, "设备上报需要有效的 bvl_ 令牌").await;
        };
        if r.header("x-bridge") != Some("1") {
            return self.member_deny(r, 403, "缺少 X-Bridge 请求头").await;
        }
        match self.registry.snapshot() {
            Ok((data, sessions)) if self.registry.identify_link(&data, &sessions, &token).is_some() => {}
            Ok(_) => return self.member_deny(r, 403, "设备上报需要有效的 bvl_ 令牌").await,
            Err(_) => return member_unavailable(r),
        }
        if r.header("content-length").and_then(|s| s.parse::<usize>().ok()).is_some_and(|n| n > alerts::REPORT_LIMIT) {
            return member_read_error(r, 413, "设备报告太大");
        }
        let value = match read_body(body, r).await {
            Ok(v) => v,
            Err(e) => return self.member_error(r, e).await,
        };
        let result = tokio::task::block_in_place(|| {
            let (_guard, member, device) = self.registry.authorized_link(&token).map_err(|err| match err {
                Error::AuthenticationChanged => vessel_intel::Error::Forbidden,
                _ => vessel_intel::Error::Unavailable,
            })?;
            let data = self.registry.data().map_err(|_| vessel_intel::Error::Unavailable)?;
            let labels = intel_bridge::other_project_labels(&data, None);
            fleet.report(&member, &device, value, &labels, crate::sign::now() as i64)
        });
        r.members.as_mut().unwrap().raw = true;
        match result {
            Ok(value) => self.send_json(r, 200, &value, &[]).await,
            Err(err) => err.into_response(),
        }
    }

    async fn fleet_alerts(&self, r: &mut Req, body: &mut Body, fleet: &alerts::Fleet) -> Response<Body> {
        let member = r.members.as_ref().unwrap().member.as_ref().unwrap();
        let (id, owner) = (member.id.clone(), member.owner);
        r.members.as_mut().unwrap().raw = true;
        if r.method != "POST" {
            return match tokio::task::block_in_place(|| fleet.cards(&id, owner, crate::sign::now() as i64)) {
                Ok(value) => self.send_json(r, 200, &value, &[]).await,
                Err(err) => err.into_response(),
            };
        }
        if r.header("x-bridge") != Some("1") { return self.member_deny(r, 403, "缺少 X-Bridge 请求头").await; }
        let ack = match read_body(body, r).await {
            Ok(v) => v,
            Err(e) => return self.member_error(r, e).await,
        };
        let result = self.member_write(r, &id, || {
            let data = self.registry.data().map_err(|_| vessel_intel::Error::Unavailable)?;
            let owner = data["members"][&id]["role"] == "owner";
            fleet.ack(&id, owner, ack["id"].as_str().ok_or(vessel_intel::Error::Invalid)?, crate::sign::now() as i64)
        });
        match result {
            Ok(Ok(value)) => self.send_plain_json(r, 200, &value, &[]).await,
            Ok(Err(err)) => err.into_response(),
            Err(err) => self.member_error(r, err).await,
        }
    }

    fn link_whoami(&self, r: &mut Req) -> Response<Body> {
        let Some(token) = bearer(&r.headers) else {
            return member_read_error(r, 401, "需要舰桥连接令牌");
        };
        let scope = NodeScope::VesselLink;
        if !token.starts_with(scope.prefix()) {
            return member_read_error(r, 403, "舰桥连接令牌必须使用 bvl_ 分域");
        }
        let (data, sessions) = match self.registry.snapshot() {
            Ok(s) => s,
            Err(_) => return member_unavailable(r),
        };
        let Some((member, device)) = self.registry.identify_link(&data, &sessions, token) else {
            return member_read_error(r, 401, "舰桥连接令牌无效或已过期");
        };
        let obj = json!({"ok":true, "who":Who::Node(scope).name(), "member":member, "device":device});
        web::json(&r.method, &r.target, &r.headers, 200, &Rendered::new(obj.to_string(), String::new()), &[], usize::MAX)
    }

    async fn member_deny(&self, r: &mut Req, code: u16, msg: &str) -> Response<Body> {
        let entry = r.members.as_mut().unwrap();
        let id = entry.member.as_ref().map_or("?", |m| m.id.as_str());
        self.registry.audit(id, &r.ip, "deny", &format!("{} {}", r.method, r.path), false, 10);
        entry.raw = true;
        if r.method == "HEAD" { return web::text("HEAD", &r.target, code, ""); }
        if r.method == "GET" && !r.path.starts_with("/api/") { return web::text("GET", &r.target, code, msg); }
        let mut v = error(msg);
        if code == 401 { v["login"] = json!(true); }
        self.send_json(r, code, &v, &[]).await
    }

    async fn member_error(&self, r: &mut Req, err: Error) -> Response<Body> {
        r.members.as_mut().unwrap().raw = true;
        match err {
            Error::Unavailable(e) => self.member_deny(r, 503, &format!("成员表读不了，先不放行：{e}")).await,
            Error::TooMany => self.send_json(r, 429, &error(err.to_string()), &[]).await,
            Error::Invalid(e) => self.send_json(r, 400, &error(e), &[]).await,
            Error::AuthenticationChanged => self.member_deny(r, 401, &err.to_string()).await,
            Error::OwnerRequired => self.member_deny(r, 403, &err.to_string()).await,
        }
    }

    async fn member_login(&self, r: &mut Req, body: &mut Body) -> Response<Body> {
        if r.header("x-bridge") != Some("1") { return self.member_deny(r, 403, "缺少 X-Bridge 请求头").await; }
        r.members.as_mut().unwrap().raw = true;
        let reg = self.registry.clone();
        let ip = r.ip.clone();
        let (result, age) = if r.path == "/api/logout" {
            let tok = cookie(r).to_owned();
            let done = tokio::task::spawn_blocking(move || reg.logout(&tok, &ip).map(|_| Some(String::new()))).await;
            (done, 0)
        } else {
            let value = match read_body(body, r).await { Ok(v) => v, Err(e) => return self.member_error(r, e).await };
            let (id, pw) = (val(&value["member"]), val(&value["password"]));
            if id.is_empty() || pw.is_empty() { return self.send_json(r, 400, &error("要填账号和密码"), &[]).await; }
            let Ok(slot) = self.auth_work.clone().acquire_owned().await else {
                return self.member_deny(r, 503, "登录服务未就绪").await;
            };
            let age = reg.session_secs;
            let done = tokio::task::spawn_blocking(move || {
                let _slot = slot;
                reg.login(&id, &pw, &ip)
            }).await;
            (done, age)
        };
        match result {
            Ok(Ok(Some(tok))) => {
                let cookie_val = self.cookie_header(&tok, age);
                let mut resp = self
                    .send_plain_json(r, 200, &json!({"ok": true}), &[("set-cookie", cookie_val.clone())])
                    .await;
                resp.extensions_mut()
                    .insert(crate::vessel::egress_guard::AllowedSetCookie(cookie_val));
                resp
            }
            Ok(Ok(None)) => self.send_json(r, 401, &error("账号或密码不对"), &[]).await,
            Ok(Err(e)) => self.member_error(r, e).await,
            Err(_) => self.member_deny(r, 503, "登录服务未就绪").await,
        }
    }

    async fn member_admin(&self, r: &mut Req, body: &mut Body, data: Arc<Value>) -> Response<Body> {
        r.members.as_mut().unwrap().raw = true;
        let actor = r.members.as_ref().unwrap().member.as_ref().unwrap();
        if matches!(r.method.as_str(), "GET" | "HEAD") {
            if r.path == "/api/members/me" { return self.send_json(r, 200, &actor.me(&data), &[]).await; }
            if !actor.owner { return self.member_deny(r, 403, "成员页只有管理员能看").await; }
            return match r.path.as_str() {
                "/api/members" => match self.registry.view() {
                    Ok(mut v) => {
                        let Some(mut names) = self.member_universe(&data) else {
                            return self.member_deny(r, 503, "项目权限读不了，先不放行").await;
                        };
                        for p in list(&v["projects"]) {
                            names.remove(&lower(&p["name"]));
                            names.remove(&lower(&p["repo"]));
                        }
                        v["ok"] = json!(true);
                        v["known"] = json!(names);
                        self.send_json(r, 200, &v, &[]).await
                    }
                    Err(e) => self.member_error(r, e).await,
                },
                "/api/members/audit" => {
                    let q = parse_qs(&r.query);
                    let query = |k: &str| q.get(k).and_then(|v| v.first()).map_or("", String::as_str);
                    let n = query("n").parse::<i64>().unwrap_or(200).clamp(1, 1000) as usize;
                    self.send_json(r, 200, &json!({"ok": true, "rows": self.registry.audit_tail(n, query("member"))}), &[]).await
                }
                _ => self.send_json(r, 404, &error("没有这个接口"), &[]).await,
            };
        }
        if r.method != "POST" { return self.member_deny(r, 405, "不支持").await; }
        if r.header("x-bridge") != Some("1") { return self.member_deny(r, 403, "缺少 X-Bridge 请求头").await; }
        let value = match read_body(body, r).await { Ok(v) => v, Err(e) => return self.member_error(r, e).await };
        let id = actor.id.clone();
        let path = r.path.clone();
        let by = val(&value["member"]);
        let reg = self.registry.clone();
        let password = path == "/api/members/password";
        let target = if by.is_empty() && password { id.clone() } else { low(&by) };
        if password && !actor.owner && target != id { return self.member_deny(r, 403, "只能改自己的密码").await; }
        if !password && !actor.owner { return self.member_deny(r, 403, "只有管理员能管成员").await; }
        let Some((token, bearer)) = presented(r) else {
            return self.member_error(r, Error::AuthenticationChanged).await;
        };
        let token = token.to_owned();
        let Ok(slot) = self.auth_work.clone().acquire_owned().await else {
            return self.member_deny(r, 503, "成员服务未就绪").await;
        };
        let result = tokio::task::spawn_blocking(move || -> Result<Option<(Value, Option<String>)>> {
            let _slot = slot;
            let writer = WriteBy::Member { id: &id, token: &token, bearer, owner_required: !password || target != id };
            let v = |k: &str| val(&value[k]);
            if password {
                reg.set_password(&target, &v("new"), writer, (target == id).then(|| v("old")).as_deref())?;
                return Ok(Some((json!({"ok": true}), None)));
            }
            let mut out = json!({"ok": true});
            match path.as_str() {
                "/api/members/add" => {
                    let role = v("role");
                    reg.add_member(&v("id"), &v("name"), if role.is_empty() { "member" } else { &role }, &v("password"), writer)?;
                }
                "/api/members/status" => {
                    let on = truthy(value.get("active"));
                    if !on && target == id { return Err(invalid("不能停用自己")); }
                    reg.set_active(&target, on, writer)?;
                }
                "/api/members/grant" => reg.grant(&target, &v("project"), &v("level"), writer)?,
                "/api/members/project" => reg.register(&v("name"), &v("repo"), writer, truthy(value.get("remove")))?,
                "/api/members/token" => {
                    let (tid, token) = reg.new_token(&target, &v("label"), writer)?;
                    return Ok(Some((
                        json!({"ok": true, "id": tid, "token": token}),
                        Some(token),
                    )));
                }
                "/api/members/link-token" => {
                    let (tid, token) = reg.new_link_token(&target, &v("device"), writer)?;
                    return Ok(Some((
                        json!({"ok": true, "id": tid, "token": token}),
                        Some(token),
                    )));
                }
                "/api/members/token/revoke" => reg.revoke_token(&v("id"), writer)?,
                "/api/members/key" => out["id"] = json!(reg.add_key(&target, &v("key"), writer, &v("project"))?),
                "/api/members/key/remove" => reg.remove_key(&target, &v("id"), writer)?,
                _ => return Ok(None),
            }
            // All member write routes return ONLY minimal mutation fields (never merging `reg.view()`)
            // so an unrelated poisoned member record can never cause a committed write to return 503.
            Ok(Some((out, None)))
        }).await;
        match result {
            Ok(Ok(Some((v, minted)))) => {
                let mut resp = self.send_plain_json(r, 200, &v, &[]).await;
                if let Some(tok) = minted {
                    resp.extensions_mut()
                        .insert(crate::vessel::egress_guard::MintedMemberToken(tok));
                }
                resp
            }
            Ok(Ok(None)) => self.send_json(r, 404, &error("没有这个接口"), &[]).await,
            Ok(Err(e)) => self.member_error(r, e).await,
            Err(_) => self.member_deny(r, 503, "成员服务未就绪").await,
        }
    }

    async fn member_decision(
        &self,
        r: &mut Req,
        body: &mut Body,
        privacy: Option<&vessel_intel::Privacy>,
        large_reserver: Option<vessel_intel::LargeResponseReserver>,
        egress_checker: Option<vessel_intel::EgressSafetyChecker>,
    ) -> Response<Body> {
        if r.header("x-bridge") != Some("1") { return self.member_deny(r, 403, "缺少 X-Bridge 请求头").await; }
        let b = match read_body(body, r).await { Ok(v) => v, Err(e) => return self.member_error(r, e).await };
        let items = match data::decision_items(b.as_object().unwrap()) {
            Ok(items) => items,
            Err(e) => { let (code, v) = data::post_fail(&e); return self.send_plain_json(r, code, &v, &[]).await; }
        };
        // Pre-write privacy check on all submitted decision fields: reject credentials/private
        // labels with HTTP 400 BEFORE touching disk so no poisoned entry ever lands on disk!
        let fallback_privacy = vessel_intel::Privacy::new(vec![]);
        let priv_ref = privacy.unwrap_or(&fallback_privacy);
        if !decision_items_privacy_ok(items, priv_ref) {
            return self
                .send_plain_json(r, 400, &error("内容含受保护信息或凭据，拒绝保存"), &[])
                .await;
        }
        let member = r.members.as_ref().unwrap().member.as_ref().unwrap().id.clone();
        let Some((token, bearer)) = presented(r) else {
            return self.member_error(r, Error::AuthenticationChanged).await;
        };
        const LARGE_DECISION_RESPONSE_THRESHOLD: usize = 64 * 1024;
        let writer = WriteBy::Member { id: &member, token, bearer, owner_required: false };
        let mut hold: Option<vessel_intel::LargeResponseHold> = None;
        let mut attempts = 0usize;
        let mut final_resp: Option<Response<Body>>;
        let decided = loop {
            final_resp = None;
            let held_limit = if large_reserver.is_none() {
                usize::MAX
            } else {
                hold.as_ref().map_or(0, |h| h.reserved_bytes)
            };
            let task_hold = hold.clone();
            let decision = tokio::task::block_in_place(|| -> Result<_> {
                let _keep_hold = task_hold;
                let _guard = self.registry.authorized_write(writer)?;
                let d = self.registry.data()?;
                let is_owner = d["members"][&member]["role"] == "owner";
                let (projects, allow) = if !is_owner {
                    let projects: view::Names =
                        grants(&d, &member).unwrap_or_default().into_keys().collect();
                    let allow = view::text_names(&d, &projects);
                    (projects, allow)
                } else {
                    (view::Names::new(), view::Names::new())
                };
                Ok(decisions::update(&self.decisions, |doc| {
                    if !can_decide(&d, &member, items, &doc["projects"]) {
                        return Err(py::Fail::other("MemberDenied", DENIED_DECISION));
                    }
                    data::apply_decisions(doc, items, &member)?;
                    let mut preview = doc.clone();
                    sanitize_decisions_doc(&mut preview, priv_ref);
                    let raw_view = data::decisions_view(preview, Value::Null);
                    let final_view = if !is_owner {
                        let names = view::universe(&d, doc);
                        let deny: view::Names = names.difference(&allow).cloned().collect();
                        let rx = self
                            .matcher
                            .get(&names)
                            .map_err(|_| py::Fail::other("VesselDb", "权限匹配器不可用"))?;
                        let visible = view::decisions_member_view(&raw_view, &projects);
                        view::redact(visible, rx.as_deref(), &deny)
                    } else {
                        raw_view
                    };
                    let rendered_text = py::py_json(&final_view);
                    let rendered_len = rendered_text.len();
                    if rendered_len >= LARGE_DECISION_RESPONSE_THRESHOLD
                        && held_limit < rendered_len
                    {
                        return Err(py::Fail::other("NeedLargeQuota", rendered_len.to_string()));
                    }
                    let tag = crate::sign::hex(&Sha256::digest(rendered_text.as_bytes())[..10]);
                    let rendered = Rendered::new(rendered_text, format!("W/\"{tag}\""));
                    let planned_resp = web::json(
                        &r.method,
                        &r.target,
                        &r.headers,
                        200,
                        &rendered,
                        &[],
                        usize::MAX,
                    );
                    let egress_ok = egress_checker.as_ref().map_or_else(
                        || {
                            planned_resp
                                .headers()
                                .values()
                                .all(|v| !vessel_intel::contains_static_outbound_secret(v.as_bytes()))
                                && !vessel_intel::contains_static_outbound_secret(
                                    rendered.body.as_ref(),
                                )
                        },
                        |checker| checker.is_safe(planned_resp.headers(), rendered.body.as_ref()),
                    );
                    if !egress_ok {
                        return Err(py::Fail::other(
                            "EgressRejected",
                            "内容含受保护信息或凭据，拒绝保存",
                        ));
                    }
                    final_resp = Some(planned_resp);
                    Ok(())
                }))
            });
            match decision {
                Ok(Err(py::Fail::Other(k, needed_str))) if k == "NeedLargeQuota" => {
                    drop(hold.take());
                    attempts += 1;
                    let Ok(needed) = needed_str.parse::<usize>() else {
                        return crate::vessel::egress_guard::scan_limit_exceeded_response();
                    };
                    if attempts > 4 {
                        return crate::vessel::egress_guard::scan_limit_exceeded_response();
                    }
                    let Some(ref reserver) = large_reserver else {
                        return crate::vessel::egress_guard::scan_limit_exceeded_response();
                    };
                    match reserver.reserve(needed).await {
                        Ok(next_hold) => {
                            hold = Some(next_hold);
                            continue;
                        }
                        Err(response) => return response,
                    }
                }
                Ok(res) => break res,
                Err(e) => return self.member_error(r, e).await,
            }
        };
        match decided {
            Ok(_) => {
                let Some(mut resp) = final_resp else {
                    return member_unavailable(r);
                };
                let known: BTreeSet<_> = items.iter().map(|it| lower(&it["name"])).collect();
                self.registry.audit(&member, &r.ip, "post", &format!("{} · {}", r.path, known.into_iter().collect::<Vec<_>>().join(", ")), true, 0);
                if let Some(hold) = hold {
                    resp.extensions_mut().insert(hold);
                }
                resp
            }
            Err(py::Fail::Other(k, _)) if k == "EgressRejected" => {
                self.send_plain_json(r, 400, &error("内容含受保护信息或凭据，拒绝保存"), &[])
                    .await
            }
            Err(py::Fail::Other(k, _)) if k == "MemberDenied" => self.member_deny(r, 403, DENIED_DECISION).await,
            Err(py::Fail::Other(k, _)) if k == "VesselDb" => member_unavailable(r),
            Err(f) => {
                let (code, v) = crate::data::post_fail(&f);
                self.send_plain_json(r, code, &v, &[]).await
            }
        }
    }

    fn member_universe(&self, d: &Value) -> Option<view::Names> {
        let decisions = tokio::task::block_in_place(|| decisions::read(&self.decisions)).ok()?;
        Some(view::universe(d, &decisions))
    }

    pub(crate) async fn send_json(&self, r: &Req, code: u16, obj: &Value, extra: &[(&str, String)]) -> Response<Body> {
        self.send_json_cached(r, code, obj, None, extra, |_| true).await
    }

    /// Sends a fixed-size plaintext JSON receipt (`gzip_min = usize::MAX`) so committed member
    /// write receipts (`POST /api/members/*`, `/api/login`, `/api/logout`, `/api/fleet/alerts`,
    /// weekly/shared file uploads, etc.) always take the inline small-response egress scan path
    /// without waiting for global large/gzip scan slots.
    pub(super) async fn send_plain_json(&self, r: &Req, code: u16, obj: &Value, extra: &[(&str, String)]) -> Response<Body> {
        self.send_json_cached_with_gzip(r, code, obj, None, extra, usize::MAX, |_| true)
            .await
    }

    async fn send_json_cached(&self, r: &Req, code: u16, obj: &Value, pre_rendered: Option<&Rendered>,
        extra: &[(&str, String)], read_permissions_unchanged: impl FnOnce(&Value) -> bool) -> Response<Body> {
        // Only GET/HEAD read responses opt into gzip; all mutating write receipts (POST/PUT/PATCH/DELETE)
        // stay uncompressed so committed writes take the inline small-response egress scan path.
        let gzip_min = if matches!(r.method.as_str(), "GET" | "HEAD") {
            self.gzip_min
        } else {
            usize::MAX
        };
        self.send_json_cached_with_gzip(r, code, obj, pre_rendered, extra, gzip_min, read_permissions_unchanged)
            .await
    }

    async fn send_json_cached_with_gzip(&self, r: &Req, code: u16, obj: &Value, pre_rendered: Option<&Rendered>,
        extra: &[(&str, String)], gzip_min: usize, read_permissions_unchanged: impl FnOnce(&Value) -> bool) -> Response<Body> {
        let access = r.members.as_ref().unwrap();
        let (projects, allow, deny, rx) = match access.member.as_ref().filter(|m| !m.owner && !access.raw) {
            Some(m) => {
                let Ok(d) = self.registry.data() else { return member_unavailable(r); };
                let Some(names) = self.member_universe(&d) else { return member_unavailable(r); };
                let projects: view::Names = grants(&d, &m.id).unwrap_or_default().into_keys().collect();
                let allow = view::text_names(&d, &projects);
                let deny: view::Names = names.difference(&allow).cloned().collect();
                let Ok(rx) = self.matcher.get(&names) else { return member_unavailable(r); };
                (projects, allow, deny, rx)
            }
            None => Default::default(),
        };
        let reuse = pre_rendered.filter(|_| {
            access.raw
                || (obj.is_object()
                    && !matches!(r.path.as_str(), "/api/ui" | "/api/whoami")
                    && access.member.as_ref().is_some_and(|m| {
                        m.owner || (r.path == "/api/fleet" && obj["ok"] != false && deny.is_empty())
                    }))
        });
        let response = if let Some(rendered) = reuse {
            web::json(&r.method, &r.target, &r.headers, code, rendered, extra, gzip_min)
        } else {
            let visible = view::project_view(r, obj, &projects, &allow, rx.as_deref());
            let text = py::py_json(&view::redact(visible, rx.as_deref(), &deny));
            let tag = crate::sign::hex(&Sha256::digest(text.as_bytes())[..10]);
            web::json(&r.method, &r.target, &r.headers, code, &Rendered::new(text, format!("W/\"{tag}\"")), extra, gzip_min)
        };
        if code == 200 && matches!(r.method.as_str(), "GET" | "HEAD") && let Some(previous) = access.member.as_ref() {
            let Ok((data, sessions)) = self.registry.snapshot() else { return member_unavailable(r); };
            let Some(current) = identity(&self.registry, r, &data, &sessions).filter(|m| {
                m.id == previous.id && m.public["role"] == previous.public["role"]
            }) else { return member_read_error(r, 401, "成员登录已经失效，请重新登录"); };
            if !read_permissions_unchanged(&data) {
                return member_read_error(r, 403, "项目权限已变化，请重新加载");
            }
            if !current.owner {
                let current_projects: view::Names = grants(&data, &current.id).unwrap_or_default().into_keys().collect();
                let changed = if r.path == "/api/members/me" {
                    current.me(&data)["projects"] != obj["projects"]
                } else {
                    !access.raw && (current_projects != projects || view::text_names(&data, &current_projects) != allow)
                };
                if changed { return member_read_error(r, 403, "项目权限已变化，请重新加载"); }
            }
        }
        response
    }

    async fn member_git_status(&self, r: &Req, force: bool) -> Response<Body> {
        let git = self.git.clone();
        let data = self.registry.data();
        let version = self.version.clone();
        let got = tokio::task::spawn_blocking(move || {
            data.map(|d| git.status(&d, &version, force))
        }).await;
        match got {
            Ok(Ok(v)) => self.send_json(r, 200, &v, &[]).await,
            _ => member_unavailable(r),
        }
    }
}

fn member_unavailable(r: &Req) -> Response<Body> {
    member_read_error(r, 503, "成员或项目权限读不了，先不放行")
}

fn member_read_error(r: &Req, code: u16, message: &str) -> Response<Body> {
    let mut v = error(message);
    if code == 401 { v["login"] = json!(true); }
    let body = Rendered::new(py::py_json(&v), String::new());
    web::json(&r.method, &r.target, &r.headers, code, &body, &[], usize::MAX)
}

fn can_decide(d: &Value, id: &str, items: &[Value], previous: &Value) -> bool {
    items.iter().all(|it| {
        if !it.is_object() { return false; }
        let (name, key) = (lower(&it["name"]), val(&it["key"]));
        let allow = matches!(level(d, id, &name), Some(Level::Owner | Level::Merge));
        if name.is_empty() || key.chars().count() > 300 || !allow { return false; }
        let right_key = key == format!("name:{name}");
        let old = lower(&previous[&key]["name"]);
        right_key && (old.is_empty() || old == name)
    })
}

fn json_value_privacy_ok(val: &Value, privacy: &vessel_intel::Privacy) -> bool {
    match val {
        Value::String(s) => s.is_empty() || privacy.check(s, &[]).is_ok(),
        Value::Array(arr) => arr.iter().all(|v| json_value_privacy_ok(v, privacy)),
        Value::Object(map) => map.iter().all(|(k, v)| {
            (k.is_empty() || privacy.check(k, &[]).is_ok()) && json_value_privacy_ok(v, privacy)
        }),
        _ => true,
    }
}

fn decision_items_privacy_ok(items: &[Value], privacy: &vessel_intel::Privacy) -> bool {
    items
        .iter()
        .all(|it| it.is_object() && json_value_privacy_ok(it, privacy))
}

fn sanitize_json_value_recursive(val: &mut Value, privacy: &vessel_intel::Privacy) {
    match val {
        Value::String(s) => {
            if !s.is_empty() && privacy.check(s, &[]).is_err() {
                *s = "[已脱敏]".to_owned();
            }
        }
        Value::Array(arr) => {
            for item in arr.iter_mut() {
                sanitize_json_value_recursive(item, privacy);
            }
        }
        Value::Object(map) => {
            map.retain(|k, _| k.is_empty() || privacy.check(k, &[]).is_ok());
            for v in map.values_mut() {
                sanitize_json_value_recursive(v, privacy);
            }
        }
        _ => {}
    }
}

fn sanitize_decisions_doc(doc: &mut Value, privacy: &vessel_intel::Privacy) {
    sanitize_json_value_recursive(doc, privacy);
}
