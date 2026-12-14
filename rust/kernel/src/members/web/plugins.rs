use std::collections::BTreeSet;
use std::sync::Arc;

use axum::response::IntoResponse;
use http::{HeaderValue, Method};
use serde::Deserialize;
use vessel_intel::{App as IntelApp, Error as IntelError, parse_component_id};

use crate::members::registry::{Level, active, grants, level, project_key, repo_of};
use crate::vessel::intel_bridge::other_project_labels;
use crate::vessel::plugins::{
    self, Capability, PluginError, PluginManager, PluginStatus, SubmitDraft,
};

use super::{
    Body, Members, Req, Response, Value, bearer, error, json, member_read_error, parse_qs, read_body,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ComponentToggle {
    id: String,
    enabled: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApproveBody {
    sha256: String,
    #[serde(default = "default_true")]
    start_now: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DispatchBody {
    project: String,
    goal: String,
    #[serde(default)]
    to_member: Option<String>,
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    command: Option<Vec<String>>,
    #[serde(default)]
    request_id: Option<String>,
}

fn no_store_nosniff(mut resp: Response<Body>) -> Response<Body> {
    let headers = resp.headers_mut();
    headers.insert("cache-control", HeaderValue::from_static("no-store"));
    headers.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    resp
}

pub(super) fn split_plugin_action(path: &str) -> Option<(&str, &str)> {
    let rest = path.strip_prefix("/api/vessel/plugins/")?;
    let (id, action) = rest.split_once('/')?;
    if id.is_empty() || action.contains('/') {
        return None;
    }
    Some((id, action))
}

pub(super) fn is_plugin_action_path(path: &str) -> bool {
    matches!(
        split_plugin_action(path),
        Some((_, "approve" | "reject" | "start" | "stop" | "revoke"))
    )
}

pub(super) fn is_plugin_dispatch_path(path: &str) -> bool {
    matches!(split_plugin_action(path), Some((_, "dispatch")))
}

fn split_ext_path(path: &str) -> Option<(&str, &str)> {
    let rest = path.strip_prefix("/api/vessel/ext/")?;
    if rest.is_empty() {
        return None;
    }
    match rest.split_once('/') {
        Some((id, tail)) if !id.is_empty() => Some((id, tail)),
        None => Some((rest, "")),
        _ => None,
    }
}

fn has_write_level(data: &Value, member: &str, project: &str) -> bool {
    matches!(
        level(data, member, project),
        Some(Level::Handback | Level::Merge | Level::Owner)
    )
}

impl Members {
    async fn plugin_err(&self, r: &mut Req, err: PluginError) -> Response<Body> {
        r.members.as_mut().unwrap().raw = true;
        let (code, body) = plugins::error_json(&err);
        no_store_nosniff(self.send_json(r, code, &body, &[]).await)
    }

    pub(super) async fn components_api(
        &self,
        r: &mut Req,
        body: &mut Body,
        intel: Option<&IntelApp>,
    ) -> Response<Body> {
        r.members.as_mut().unwrap().raw = true;
        let resp = self.components_api_inner(r, body, intel).await;
        no_store_nosniff(resp)
    }

    async fn components_api_inner(
        &self,
        r: &mut Req,
        body: &mut Body,
        intel: Option<&IntelApp>,
    ) -> Response<Body> {
        let Some(intel) = intel else {
            return self.send_json(r, 503, &error("智力中枢未就绪"), &[]).await;
        };
        let actor = r.members.as_ref().unwrap().member.as_ref().unwrap();
        let (actor_id, is_owner) = (actor.id.clone(), actor.owner);

        if matches!(r.method.as_str(), "GET" | "HEAD") {
            let result = tokio::task::block_in_place(|| intel.list_components());
            return match result {
                Ok(components) => self
                    .send_json(
                        r,
                        200,
                        &json!({"ok": true, "can_manage": is_owner, "components": components}),
                        &[],
                    )
                    .await,
                Err(err) => no_store_nosniff(err.into_response()),
            };
        }

        if r.header("x-bridge") != Some("1") {
            return self.member_deny(r, 403, "缺少 X-Bridge 请求头").await;
        }
        if !is_owner {
            return self.member_deny(r, 403, "只有管理员可以开关舰艇组件").await;
        }
        let raw = match read_body(body, r).await {
            Ok(v) => v,
            Err(e) => return self.member_error(r, e).await,
        };
        let toggle: ComponentToggle = match serde_json::from_value(raw) {
            Ok(v) => v,
            Err(_) => return self.send_json(r, 400, &error("参数须为 {id, enabled}"), &[]).await,
        };
        let Some(comp_id) = parse_component_id(&toggle.id) else {
            return self.send_json(r, 400, &error("未知的舰艇组件 ID"), &[]).await;
        };
        let updated = self.member_write_owner(r, &actor_id, || {
            intel.set_component_enabled(comp_id, toggle.enabled, &actor_id)
        });
        match updated {
            Ok(Ok(components)) => {
                self.registry.audit(
                    &actor_id,
                    &r.ip,
                    "component",
                    &format!("{}={}", comp_id.as_str(), toggle.enabled),
                    true,
                    0,
                );
                self.send_json(
                    r,
                    200,
                    &json!({"ok": true, "can_manage": true, "components": components}),
                    &[],
                )
                .await
            }
            Ok(Err(IntelError::Conflict)) => {
                self.send_json(r, 409, &error("该组件已在配置中硬关闭，启动后不可开启"), &[])
                    .await
            }
            Ok(Err(err)) => no_store_nosniff(err.into_response()),
            Err(err) => self.member_error(r, err).await,
        }
    }

    pub(super) async fn plugins_api(
        &self,
        r: &mut Req,
        body: &mut Body,
        data: &Value,
        manager: Option<&Arc<PluginManager>>,
    ) -> Response<Body> {
        r.members.as_mut().unwrap().raw = true;
        let resp = self.plugins_api_inner(r, body, data, manager).await;
        no_store_nosniff(resp)
    }

    async fn plugins_api_inner(
        &self,
        r: &mut Req,
        body: &mut Body,
        data: &Value,
        manager: Option<&Arc<PluginManager>>,
    ) -> Response<Body> {
        let Some(manager) = manager else {
            return self.send_json(r, 503, &error("插件管理器未就绪"), &[]).await;
        };
        let actor = r.members.as_ref().unwrap().member.as_ref().unwrap();
        let (actor_id, is_owner) = (actor.id.clone(), actor.owner);

        if matches!(r.method.as_str(), "GET" | "HEAD") && r.path == "/api/vessel/plugins" {
            let allowed: Option<BTreeSet<String>> = if is_owner {
                None
            } else {
                Some(grants(data, &actor_id).unwrap_or_default().into_keys().collect())
            };
            let result = tokio::task::block_in_place(|| {
                let list = manager.list(&actor_id, is_owner, allowed.as_ref())?;
                let dispatches = manager.list_dispatches(is_owner, allowed.as_ref(), data)?;
                Ok::<_, PluginError>((list, dispatches))
            });
            return match result {
                Ok((list, dispatches)) => self
                    .send_json(
                        r,
                        200,
                        &json!({
                            "ok": true,
                            "can_manage": is_owner,
                            "plugins": list,
                            "dispatches": dispatches,
                        }),
                        &[],
                    )
                    .await,
                Err(err) => self.plugin_err(r, err).await,
            };
        }

        if r.header("x-bridge") != Some("1") {
            return self.member_deny(r, 403, "缺少 X-Bridge 请求头").await;
        }

        if r.path == "/api/vessel/plugins/submit" {
            let role = data["members"][&actor_id]["role"].as_str().unwrap_or("");
            if role == "guest" {
                return self.member_deny(r, 403, "访客不能提交插件").await;
            }
            let raw = match read_body(body, r).await {
                Ok(v) => v,
                Err(e) => return self.member_error(r, e).await,
            };
            let mut draft: SubmitDraft = match serde_json::from_value(raw) {
                Ok(v) => v,
                Err(_) => return self.send_json(r, 400, &error("插件提交参数格式不合法"), &[]).await,
            };
            let plugin_id = draft.id.clone();
            enum SubmitReject {
                Deny(u16, String),
                Plugin(PluginError),
                Unavailable,
            }
            // Re-read the live registry inside the member write lock so role/grant revocations
            // during read_body cannot bypass checks, and return a unified 403 + identical body
            // for both nonexistent and unauthorized projects for non-admins (no enumeration oracle).
            let result = self.member_write(r, &actor_id, || {
                let live = self.registry.data().map_err(|_| SubmitReject::Unavailable)?;
                let live_role = live["members"][&actor_id]["role"].as_str().unwrap_or("");
                if live_role == "guest" {
                    return Err(SubmitReject::Deny(403, "访客不能提交插件".into()));
                }
                let live_owner = live_role == "owner";
                if !live_owner && draft.projects.is_empty() {
                    return Err(SubmitReject::Deny(
                        403,
                        "非管理员提交插件必须指定至少一个有写权限的项目".into(),
                    ));
                }
                let mut canonical_projects = Vec::with_capacity(draft.projects.len());
                for p in &draft.projects {
                    let Some(key) = project_key(&live, p) else {
                        if live_owner {
                            return Err(SubmitReject::Deny(400, format!("未知项目：{p}")));
                        }
                        return Err(SubmitReject::Deny(
                            403,
                            "只能为自己有写权限的项目提交插件".into(),
                        ));
                    };
                    if !live_owner && !has_write_level(&live, &actor_id, key) {
                        return Err(SubmitReject::Deny(
                            403,
                            "只能为自己有写权限的项目提交插件".into(),
                        ));
                    }
                    canonical_projects.push(key.clone());
                }
                let own_lower: BTreeSet<String> = canonical_projects
                    .iter()
                    .map(|p| p.to_ascii_lowercase())
                    .collect();
                let foreign: Vec<String> = other_project_labels(&live, None)
                    .into_iter()
                    .filter(|label| {
                        let l = label.to_ascii_lowercase();
                        !own_lower.contains(&l)
                            && !canonical_projects
                                .iter()
                                .any(|p| repo_of(&live, p).eq_ignore_ascii_case(label))
                    })
                    .collect();
                draft.projects = canonical_projects;
                manager
                    .submit(draft, &actor_id, &foreign)
                    .map_err(SubmitReject::Plugin)
            });
            return match result {
                Ok(Ok(view)) => {
                    self.registry.audit(&actor_id, &r.ip, "plugin-submit", &plugin_id, true, 0);
                    self.send_json(r, 201, &json!({"ok": true, "plugin": view}), &[]).await
                }
                Ok(Err(SubmitReject::Deny(403, msg))) => self.member_deny(r, 403, &msg).await,
                Ok(Err(SubmitReject::Deny(code, msg))) => self.send_json(r, code, &error(msg), &[]).await,
                Ok(Err(SubmitReject::Plugin(err))) => self.plugin_err(r, err).await,
                Ok(Err(SubmitReject::Unavailable)) => self.send_json(r, 503, &error("成员表不可用"), &[]).await,
                Err(err) => self.member_error(r, err).await,
            };
        }

        let Some((plugin_id, action)) = split_plugin_action(&r.path) else {
            return self.send_json(r, 404, &error("没有这个插件接口"), &[]).await;
        };
        let (plugin_id, action) = (plugin_id.to_owned(), action.to_owned());
        if !is_owner {
            return self.member_deny(r, 403, "只有管理员可以审批或启停插件").await;
        }
        let approve_body = if action == "approve" {
            let raw = match read_body(body, r).await {
                Ok(v) => v,
                Err(e) => return self.member_error(r, e).await,
            };
            match serde_json::from_value::<ApproveBody>(raw) {
                Ok(v) => Some(v),
                Err(_) => return self.send_json(r, 400, &error("审批参数须为 {sha256, start_now?}"), &[]).await,
            }
        } else {
            if let Err(e) = read_body(body, r).await {
                return self.member_error(r, e).await;
            }
            None
        };

        // 先在成员锁下核验管理员身份并立即释放锁，避免跨 async 等待子进程健康检查。
        if let Err(err) = self.member_write_owner(r, &actor_id, || ()) {
            return self.member_error(r, err).await;
        }
        let result = match action.as_str() {
            "approve" => {
                let b = approve_body.unwrap();
                manager.approve(&plugin_id, &b.sha256, &actor_id, b.start_now).await
            }
            "reject" => manager.reject(&plugin_id, &actor_id).await,
            "start" => manager.start(&plugin_id).await,
            "stop" => manager.stop(&plugin_id).await,
            "revoke" => manager.revoke(&plugin_id, &actor_id).await,
            _ => Err(PluginError::NotFound("没有这个插件动作".into())),
        };
        match result {
            Ok(view) => {
                self.registry.audit(&actor_id, &r.ip, &format!("plugin-{action}"), &plugin_id, true, 0);
                self.send_json(r, 200, &json!({"ok": true, "plugin": view}), &[]).await
            }
            Err(err) => self.plugin_err(r, err).await,
        }
    }

    pub(super) async fn plugin_dispatch_token(
        &self,
        r: &mut Req,
        body: &mut Body,
        manager: Option<&Arc<PluginManager>>,
        intel: Option<&IntelApp>,
    ) -> Response<Body> {
        let resp = self.plugin_dispatch_token_inner(r, body, manager, intel).await;
        no_store_nosniff(resp)
    }

    async fn plugin_dispatch_token_inner(
        &self,
        r: &mut Req,
        body: &mut Body,
        manager: Option<&Arc<PluginManager>>,
        intel: Option<&IntelApp>,
    ) -> Response<Body> {
        let Some((plugin_id, "dispatch")) = split_plugin_action(&r.path) else {
            return member_read_error(r, 404, "没有这个插件派发接口");
        };
        let plugin_id = plugin_id.to_owned();
        if r.header("x-bridge") != Some("1") {
            return member_read_error(r, 403, "缺少 X-Bridge 请求头");
        }
        let (Some(manager), Some(intel)) = (manager, intel) else {
            return member_read_error(r, 503, "插件派发服务未就绪");
        };
        if !manager.allows_token_source_ip(&r.ip) {
            return member_read_error(r, 403, "插件运行时令牌仅允许本机回环调用");
        }
        let Some(token) = bearer(&r.headers).map(str::to_owned) else {
            return member_read_error(r, 401, "需要有效的插件令牌");
        };
        let Some(grant) = manager.authenticate_plugin_token(&token) else {
            return member_read_error(r, 401, "插件运行时令牌无效或已撤销");
        };
        if grant.plugin_id != plugin_id {
            return member_read_error(r, 403, "插件令牌与目标插件 ID 不匹配");
        }
        if !grant.capabilities.contains(&Capability::DispatchSubtasks) {
            return member_read_error(r, 403, "该插件未获 dispatch_subtasks 权限");
        }
        let raw = match read_body(body, r).await {
            Ok(v) => v,
            Err(_) => return member_read_error(r, 400, "请求体要是合法的 JSON 对象"),
        };
        let req: DispatchBody = match serde_json::from_value(raw) {
            Ok(v) => v,
            Err(_) => return member_read_error(r, 400, "派发参数格式不合法"),
        };
        let Some(to_member) = req.to_member.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
            return member_read_error(r, 400, "插件自动派发必须显式指定 to_member");
        };
        let to_member = to_member.to_owned();
        enum TokenDispatchErr {
            Reject(u16, &'static str),
            Intel(vessel_intel::ApiError),
        }
        // 在 dispatch_gate 读锁内串行完成二次验签、权限/频控核验与任务落盘；
        // stop/revoke 清除内存令牌后会获取写锁，确保 revoke 返回后绝无在途派发再落盘。
        let dispatched = tokio::task::block_in_place(|| {
            let _dispatch_guard = manager.read_dispatch_gate();
            let Some(live_grant) = manager.authenticate_plugin_token(&token) else {
                return Err(TokenDispatchErr::Reject(401, "插件运行时令牌无效或已撤销"));
            };
            if live_grant.plugin_id != plugin_id || live_grant.generation != grant.generation {
                return Err(TokenDispatchErr::Reject(401, "插件运行时令牌已失效或已轮换"));
            }
            if !live_grant.capabilities.contains(&Capability::DispatchSubtasks) {
                return Err(TokenDispatchErr::Reject(403, "该插件未获 dispatch_subtasks 权限"));
            }
            let data = self
                .registry
                .data()
                .map_err(|_| TokenDispatchErr::Reject(503, "成员表不可用"))?;
            let Some(project) = project_key(&data, &req.project).cloned() else {
                return Err(TokenDispatchErr::Reject(403, "目标项目不存在或未授权"));
            };
            if !live_grant.projects.iter().any(|p| p.eq_ignore_ascii_case(&project)) {
                return Err(TokenDispatchErr::Reject(403, "插件无权向该项目派发子任务"));
            }
            if active(&data, &live_grant.approved_by).is_none()
                || !has_write_level(&data, &live_grant.approved_by, &project)
            {
                return Err(TokenDispatchErr::Reject(
                    403,
                    "插件审批人已停用或无目标项目写权限，暂停派发",
                ));
            }
            if !manager.check_dispatch_rate(&plugin_id) {
                return Err(TokenDispatchErr::Reject(
                    429,
                    "插件子任务派发过于频繁（每分钟最多 20 次）",
                ));
            }
            let actor = live_grant.approved_by.clone();
            let out = intel
                .dispatch_plugin_subtask(
                    &plugin_id,
                    &project,
                    &actor,
                    &req.goal,
                    Some(to_member.as_str()),
                    req.prompt.as_deref(),
                    req.command,
                    req.request_id.as_deref(),
                    true,
                    false,
                )
                .map_err(TokenDispatchErr::Intel)?;
            Ok((project, out))
        });
        match dispatched {
            Ok((project, mut out)) => {
                let replayed = out["replayed"].as_bool().unwrap_or(false);
                let work_id = out["work_id"].as_str().unwrap_or("").to_owned();
                out["ok"] = json!(true);
                if !replayed {
                    self.registry.audit(
                        &format!("plugin:{plugin_id}"),
                        &r.ip,
                        "plugin-dispatch",
                        &format!("{project} · {work_id}"),
                        true,
                        0,
                    );
                }
                r.members.as_mut().unwrap().raw = true;
                self.send_json(r, if replayed { 200 } else { 201 }, &out, &[]).await
            }
            Err(TokenDispatchErr::Reject(code, msg)) => {
                no_store_nosniff(member_read_error(r, code, msg))
            }
            Err(TokenDispatchErr::Intel(err)) => no_store_nosniff(err.into_response()),
        }
    }

    pub(super) async fn plugin_dispatch_member(
        &self,
        r: &mut Req,
        body: &mut Body,
        data: &Value,
        manager: Option<&Arc<PluginManager>>,
        intel: Option<&IntelApp>,
    ) -> Response<Body> {
        r.members.as_mut().unwrap().raw = true;
        let resp = self.plugin_dispatch_member_inner(r, body, data, manager, intel).await;
        no_store_nosniff(resp)
    }

    async fn plugin_dispatch_member_inner(
        &self,
        r: &mut Req,
        body: &mut Body,
        data: &Value,
        manager: Option<&Arc<PluginManager>>,
        intel: Option<&IntelApp>,
    ) -> Response<Body> {
        if r.header("x-bridge") != Some("1") {
            return self.member_deny(r, 403, "缺少 X-Bridge 请求头").await;
        }
        let Some((plugin_id, "dispatch")) = split_plugin_action(&r.path) else {
            return self.send_json(r, 404, &error("没有这个插件派发接口"), &[]).await;
        };
        let plugin_id = plugin_id.to_owned();
        let (Some(manager), Some(intel)) = (manager, intel) else {
            return self.send_json(r, 503, &error("插件派发服务未就绪"), &[]).await;
        };
        let actor_id = r.members.as_ref().unwrap().member.as_ref().unwrap().id.clone();

        let rec = match tokio::task::block_in_place(|| manager.get(&plugin_id)) {
            Ok(Some(rec)) => rec,
            Ok(None) => return self.send_json(r, 404, &error("没有这个插件"), &[]).await,
            Err(err) => return self.plugin_err(r, err).await,
        };
        if !matches!(rec.status, PluginStatus::Running | PluginStatus::Approved) {
            return self
                .send_json(r, 409, &error("插件未处于已审批/运行状态，不能派发子任务"), &[])
                .await;
        }
        if !rec.capabilities.contains(&Capability::DispatchSubtasks) {
            return self.member_deny(r, 403, "该插件未获 dispatch_subtasks 权限").await;
        }
        let raw = match read_body(body, r).await {
            Ok(v) => v,
            Err(e) => return self.member_error(r, e).await,
        };
        let req: DispatchBody = match serde_json::from_value(raw) {
            Ok(v) => v,
            Err(_) => return self.send_json(r, 400, &error("派发参数格式不合法"), &[]).await,
        };
        let Some(project) = project_key(data, &req.project).cloned() else {
            return self.member_deny(r, 403, "目标项目不存在或未授权").await;
        };
        if !rec.projects.iter().any(|p| p.eq_ignore_ascii_case(&project)) {
            return self.member_deny(r, 403, "该插件未被授权操作此项目").await;
        }
        // 先验证成员写会话有效并立即释放成员锁，避免与 NativeTasks::create_card 重入死锁。
        if let Err(err) = self.member_write(r, &actor_id, || ()) {
            return self.member_error(r, err).await;
        }
        let confirmed_by_human = r.header("x-bridge-confirm") == Some("1");
        let dispatched = tokio::task::block_in_place(|| {
            intel.dispatch_plugin_subtask(
                &plugin_id,
                &project,
                &actor_id,
                &req.goal,
                req.to_member.as_deref(),
                req.prompt.as_deref(),
                req.command,
                req.request_id.as_deref(),
                false,
                confirmed_by_human,
            )
        });
        match dispatched {
            Ok(mut out) => {
                let replayed = out["replayed"].as_bool().unwrap_or(false);
                let work_id = out["work_id"].as_str().unwrap_or("").to_owned();
                out["ok"] = json!(true);
                if !replayed {
                    self.registry.audit(
                        &actor_id,
                        &r.ip,
                        "plugin-dispatch",
                        &format!("{plugin_id} · {project} · {work_id}"),
                        true,
                        0,
                    );
                }
                self.send_json(r, if replayed { 200 } else { 201 }, &out, &[]).await
            }
            Err(err) => no_store_nosniff(err.into_response()),
        }
    }

    pub(super) async fn plugin_ext_proxy(
        &self,
        r: &mut Req,
        body: Body,
        data: &Value,
        manager: Option<&Arc<PluginManager>>,
    ) -> Response<Body> {
        r.members.as_mut().unwrap().raw = true;
        let resp = self.plugin_ext_proxy_inner(r, body, data, manager).await;
        no_store_nosniff(resp)
    }

    async fn plugin_ext_proxy_inner(
        &self,
        r: &mut Req,
        body: Body,
        data: &Value,
        manager: Option<&Arc<PluginManager>>,
    ) -> Response<Body> {
        let Some(manager) = manager else {
            return self.send_json(r, 503, &error("插件管理器未就绪"), &[]).await;
        };
        let is_post = r.method == "POST";
        if is_post && r.header("x-bridge") != Some("1") {
            return self.member_deny(r, 403, "缺少 X-Bridge 请求头").await;
        }
        let Some((plugin_id, rest)) = split_ext_path(&r.path) else {
            return self.send_json(r, 404, &error("没有这个插件扩展路径"), &[]).await;
        };
        let (plugin_id, rest) = (plugin_id.to_owned(), rest.to_owned());
        let actor = r.members.as_ref().unwrap().member.as_ref().unwrap();
        let (actor_id, is_owner) = (actor.id.clone(), actor.owner);
        let role = data["members"][&actor_id]["role"]
            .as_str()
            .unwrap_or(if is_owner { "owner" } else { "member" })
            .to_owned();
        if is_post && role == "guest" {
            return self.member_deny(r, 403, "访客不可向插件面板发起 POST").await;
        }

        let rec = match tokio::task::block_in_place(|| manager.get(&plugin_id)) {
            Ok(Some(rec)) => rec,
            Ok(None) => return self.send_json(r, 404, &error("没有这个插件"), &[]).await,
            Err(err) => return self.plugin_err(r, err).await,
        };

        let query = parse_qs(&r.query);
        let mut canonical_project = match query.get("project") {
            None => None,
            Some(v) if v.len() == 1 && !v[0].is_empty() => {
                if rec.projects.is_empty() {
                    return self.member_deny(r, 403, "该插件未绑定具体项目，禁止传入 project 参数").await;
                }
                let Some(key) = project_key(data, &v[0]).cloned() else {
                    return self.member_deny(r, 403, "项目不存在或无访问权限").await;
                };
                let allowed = if is_post {
                    has_write_level(data, &actor_id, &key)
                } else {
                    level(data, &actor_id, &key).is_some()
                };
                if !allowed {
                    return self.member_deny(r, 403, if is_post { "没有该项目的写权限" } else { "没有该项目的访问权限" }).await;
                }
                if !rec.projects.iter().any(|p| p.eq_ignore_ascii_case(&key)) {
                    return self.member_deny(r, 403, "该插件未被授权访问此项目").await;
                }
                Some(key)
            }
            _ => return self.send_json(r, 400, &error("project 参数不合法"), &[]).await,
        };

        if !is_owner && canonical_project.is_none() {
            if rec.projects.is_empty() {
                if role == "guest" {
                    return self.member_deny(r, 403, "访客不能访问全局插件面板").await;
                }
                let member_grants = grants(data, &actor_id).unwrap_or_default();
                let ok = if is_post {
                    member_grants.keys().any(|p| has_write_level(data, &actor_id, p))
                } else {
                    !member_grants.is_empty()
                };
                if !ok {
                    return self.member_deny(r, 403, "没有访问该插件面板的权限").await;
                }
            } else if rec.projects.len() > 1 {
                return self.member_deny(r, 403, "多项目插件请显式指定 project 参数").await;
            } else {
                let Some(only) = rec.projects.first() else {
                    return self.member_deny(r, 403, "插件未绑定项目").await;
                };
                let Some(key) = project_key(data, only).cloned() else {
                    return self.member_deny(r, 403, "插件绑定项目不存在或无访问权限").await;
                };
                let ok = if is_post {
                    has_write_level(data, &actor_id, &key)
                } else {
                    level(data, &actor_id, &key).is_some()
                };
                if !ok {
                    return self.member_deny(r, 403, if is_post { "没有向该插件面板发起 POST 的写权限" } else { "没有访问该插件面板的权限" }).await;
                }
                canonical_project = Some(key);
            }
        }

        if is_post {
            if let Err(err) = self.member_write(r, &actor_id, || ()) {
                return self.member_error(r, err).await;
            }
        }

        let method = match r.method.as_str() {
            "GET" => Method::GET,
            "HEAD" => Method::HEAD,
            "POST" => Method::POST,
            _ => return self.member_deny(r, 405, "不支持的请求方法").await,
        };
        let ct = r.header("content-type").map(str::to_owned);
        match manager
            .proxy(
                &plugin_id,
                method,
                &rest,
                &r.query,
                body,
                ct.as_deref(),
                &actor_id,
                canonical_project.as_deref(),
                &role,
            )
            .await
        {
            Ok(resp) => resp,
            Err(err) => self.plugin_err(r, err).await,
        }
    }
}
