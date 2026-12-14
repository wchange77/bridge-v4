mod execution;
pub use execution::ExecutionInfo;
mod failover;
mod link;
mod pages;

pub use failover::Fallback;
mod pod;

pub(crate) use link::ParentLink;
pub use link::{
    BoardProgress, BoardReview, CallAuditReport, CardState, Help, HelpCard, HelpProof, LinkCursor,
    LinkError, LinkEvent, Posted, ProofDiff, REPORT_LIMIT, RadarItem,
};
pub use pod::{
    BoardTask, DecisionKind, HandoverAnnotation, HandoverCreate, HandoverDecision, HandoverOp,
    MergePin, PodEvidence, PodMerge, PodReviewer, PodTask, TaskReview, board_tasks,
};

use crate::{
    brain::{self, JsonError, read_json_checked, shareable_hint},
    git,
};
use blake2::{Blake2b512, Digest};
use reqwest::{Client, Method, RequestBuilder, StatusCode, Url};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};

const MAX_FRAME: usize = 1024 * 1024;

#[derive(Clone)]
struct RoutedTransport {
    client: Client,
    failover: Option<Arc<failover::Failover>>,
}

impl RoutedTransport {
    fn route<'a>(&'a self, url: &'a Url) -> Option<(&'a Client, &'a Url)> {
        self.route_with(&self.client, url)
    }

    fn route_with<'a>(&'a self, client: &'a Client, url: &'a Url) -> Option<(&'a Client, &'a Url)> {
        self.failover
            .as_ref()
            .map_or(Some((client, url)), |fallback| fallback.route(client, url))
    }
}

#[derive(Clone)]
pub struct VesselClient {
    kernel: Url,
    intel: Url,
    transport: RoutedTransport,
    link: Arc<link::LinkTransport>,
    token: String,
    member_token: Option<String>,
    binding: String,
    execution: Option<(u64, reqwest::header::HeaderValue)>,
}

#[derive(Clone, Deserialize)]
pub struct Identity {
    ok: bool,
    who: String,
    pub member: String,
    pub device: String,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Catalog {
    Resources,
    Kb,
    Tree,
    Skills,
    Radar,
}

#[derive(Deserialize)]
struct JoinProject {
    project_id: String,
    repo: String,
}

fn valid_projects(entries: Vec<JoinProject>) -> impl Iterator<Item = (String, String)> {
    let mut seen = std::collections::BTreeSet::new();
    entries.into_iter().filter_map(move |entry| {
        let id = entry.project_id.trim();
        let repo = entry.repo.trim();
        (project_id(id).is_ok() && repo_id(repo) && seen.insert(id.to_owned()))
            .then(|| (id.to_owned(), repo.to_owned()))
    })
}

pub(crate) struct AdvertisedJoin {
    pub(crate) intel_url: Option<String>,
    pub(crate) local_llm_url: Option<Url>,
    pub(crate) local_llm_model: Option<String>,
    pub(crate) projects: Vec<(String, String)>,
}

impl VesselClient {
    pub fn new(endpoint: &str, token: String) -> Result<Self, String> {
        Self::with_intel(endpoint, None, token, None)
    }

    pub fn with_intel(
        endpoint: &str,
        intel: Option<&str>,
        token: String,
        member_token: Option<String>,
    ) -> Result<Self, String> {
        let kernel = origin(endpoint)?;
        let intel = intel
            .map(origin)
            .transpose()?
            .unwrap_or_else(|| kernel.clone());
        if !token
            .strip_prefix("bvl_")
            .is_some_and(|body| (32..=80).contains(&body.len()) && slug_token(body))
            || member_token.as_deref().is_some_and(|token| {
                !token
                    .strip_prefix("bm_")
                    .is_some_and(|body| (32..=80).contains(&body.len()) && slug_token(body))
            })
        {
            return Err("舰艇需要有效格式的 bvl_ 设备令牌；项目舱另用 bm_ 成员令牌".into());
        }
        let binding = fingerprint(&[kernel.as_str(), intel.as_str(), &token]);
        let client = failover::client_builder()
            .timeout(Duration::from_secs(38))
            .build()
            .map_err(|_| "舰艇传输不可用")?;
        let link = Arc::new(link::LinkTransport::new().map_err(|_| "舰艇事件传输不可用")?);
        Ok(Self {
            kernel,
            intel,
            transport: RoutedTransport {
                client,
                failover: None,
            },
            link,
            token,
            member_token,
            binding,
            execution: None,
        })
    }

    pub(crate) fn configure_failover(&mut self, fallback: &Fallback) -> Result<(), String> {
        if !self.embedded_intel() {
            return Err("备用舰艇要求核心与知识服务使用同一源地址".into());
        }
        self.transport.failover = Some(Arc::new(failover::Failover::new(fallback, &self.kernel)?));
        Ok(())
    }

    pub(crate) fn has_failover(&self) -> bool {
        self.transport.failover.is_some()
    }

    pub(crate) async fn refresh_failover(&self) {
        if let Some(failover) = &self.transport.failover {
            failover.refresh(&self.transport.client, &self.kernel).await;
        }
    }

    pub(crate) fn embedded_intel(&self) -> bool {
        self.kernel == self.intel
    }

    pub fn binding(&self) -> &str {
        &self.binding
    }

    pub(crate) fn device_binding(&self, who: &Identity) -> String {
        fingerprint(&[self.kernel.as_str(), &who.member, &who.device])
    }

    pub(crate) fn help_binding(&self, who: &Identity) -> String {
        fingerprint(&[
            self.kernel.as_str(),
            self.intel.as_str(),
            &who.member,
            &who.device,
        ])
    }

    fn request(
        transport: &RoutedTransport,
        method: Method,
        url: &Url,
        route: &str,
        token: &str,
    ) -> RequestBuilder {
        let Some((client, url)) = transport.route(url) else {
            return transport.client.request(method, "");
        };
        Self::request_on_origin(client, method, url, route, token).timeout(Duration::from_secs(38))
    }

    fn request_on_origin(
        client: &Client,
        method: Method,
        url: &Url,
        route: &str,
        token: &str,
    ) -> RequestBuilder {
        match url.join(route) {
            Ok(endpoint)
                if endpoint.origin() == url.origin()
                    && endpoint.username().is_empty()
                    && endpoint.password().is_none() =>
            {
                client
                    .request(method, endpoint)
                    .bearer_auth(token)
                    .header("X-Bridge", "1")
            }
            // reqwest keeps this invalid URL as a builder error. No authenticated request
            // can leave the configured origin even when a caller supplies a bad route.
            _ => client.request(method, ""),
        }
    }

    pub(crate) fn device(&self, method: Method, route: &str) -> RequestBuilder {
        Self::request(&self.transport, method, &self.kernel, route, &self.token)
    }

    pub(crate) fn has_member_token(&self) -> bool {
        self.member_token.is_some()
    }

    pub(crate) fn is_lan_http(&self) -> bool {
        is_non_loopback_lan_http(&self.kernel) || is_non_loopback_lan_http(&self.intel)
    }

    pub(crate) fn with_bvl_confirm(
        &self,
        request: RequestBuilder,
    ) -> Result<RequestBuilder, String> {
        let member = self.member_token.as_deref().ok_or(
            "多步门卫需要人工确认，请先在「连接舰艇 → 高级选项」补充 bm_ 成员令牌后再确认重试",
        )?;
        Ok(request
            .header("X-Bridge-Confirm", "1")
            .header("X-Bridge-Confirm-Token", member))
    }

    fn intel(&self, method: Method, route: &str) -> RequestBuilder {
        let scoped = method == Method::POST && ["/launch","/return","/notes"].iter().any(|end| route.ends_with(end));
        let req = Self::request(&self.transport, method, &self.intel, route, &self.token);
        if scoped { self.round_headers(req, false) } else { req }
    }

    pub(crate) fn intel_member(
        &self,
        method: Method,
        route: &str,
    ) -> Result<RequestBuilder, String> {
        let token = self
            .member_token
            .as_deref()
            .ok_or("需要项目成员 bm_ 令牌")?;
        Ok(Self::request(
            &self.transport,
            method,
            &self.intel,
            route,
            token,
        ))
    }

    pub(crate) fn intel_member_or_device(&self, method: Method, route: &str) -> RequestBuilder {
        let token = self.member_token.as_deref().unwrap_or(&self.token);
        Self::request(&self.transport, method, &self.intel, route, token)
    }

    pub(crate) fn member(&self, method: Method, route: &str) -> Result<RequestBuilder, String> {
        let token = self
            .member_token
            .as_deref()
            .ok_or("需要项目成员 bm_ 令牌")?;
        let scoped = method == Method::POST && matches!(route, "/api/vessel/pod/evidence" | "/api/vessel/pod/rebase");
        let req = Self::request(&self.transport, method, &self.kernel, route, token);
        Ok(if scoped { self.round_headers(req, true) } else { req })
    }

    pub async fn whoami(&self) -> Result<Identity, String> {
        let who: Identity = receive(self.device(Method::GET, "/api/vessel/link/whoami")).await?;
        if !who.ok
            || who.who != "node"
            || !git::safe_id(&who.member, 80)
            || !git::safe_id(&who.device, 80)
        {
            return Err("设备令牌身份无效".into());
        }
        Ok(who)
    }

    pub(crate) async fn join_info<T: DeserializeOwned>(&self, project: Option<&str>) -> Result<T, String> {
        let route = match project {
            Some(id) => {
                project_id(id)?;
                format!("/api/vessel/join-info?project={id}")
            }
            None => "/api/vessel/join-info".to_owned(),
        };
        let response = self
            .device(Method::GET, &route)
            .timeout(Duration::from_secs(3))
            .send()
            .await
            .map_err(|_| "舰艇入舰通告不可用")?;
        match response.status() {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                return Err("设备授权已变更，请重新连接舰艇".into());
            }
            StatusCode::NOT_FOUND => return Err("这台舰艇尚不支持查询授权项目".into()),
            _ => {}
        }
        read_json_checked(response, 256 * 1024)
            .await
            .map_err(|_| "舰艇入舰通告无效".into())
    }

    pub(crate) async fn granted_projects(&self) -> Result<Vec<(String, String)>, String> {
        #[derive(Deserialize)]
        struct Grants {
            projects: Vec<JoinProject>,
        }
        let grants: Grants = self.join_info(None).await?;
        Ok(valid_projects(grants.projects).collect())
    }

    pub(crate) async fn advertised_join(&self) -> Result<AdvertisedJoin, String> {
        #[derive(Deserialize)]
        struct JoinInfo {
            #[serde(default)]
            intel_url: Option<String>,
            #[serde(default)]
            local_llm_url: Option<String>,
            #[serde(default)]
            local_llm_model: Option<String>,
            #[serde(default)]
            projects: Vec<JoinProject>,
        }

        let info: JoinInfo = self.join_info(None).await?;
        let intel_url = info
            .intel_url
            .as_deref()
            .map(str::trim)
            .filter(|raw| !raw.is_empty())
            .and_then(|raw| {
                let parsed = origin(raw).ok()?;
                portable_bundle_url(raw, &parsed).then(|| parsed.to_string())
            });
        let local_llm_url = match info
            .local_llm_url
            .as_deref()
            .map(str::trim)
            .filter(|raw| !raw.is_empty())
        {
            Some(raw) => {
                let url = brain::parse_model_url(raw)?;
                if !portable_bundle_url(raw, &url) {
                    return Err("舰艇通告模型地址无效".into());
                }
                Some(url)
            }
            None => None,
        };
        let local_llm_model = info
            .local_llm_model
            .as_deref()
            .and_then(|name| brain::parse_model_name(name).ok());
        // 16 是同时订阅的接卡上限，浏览和拉取不占用订阅。
        let projects = valid_projects(info.projects).take(16).collect();
        Ok(AdvertisedJoin {
            intel_url,
            local_llm_url,
            local_llm_model,
            projects,
        })
    }

    pub async fn catalog(
        &self,
        kind: Catalog,
        project: &str,
        query: &str,
    ) -> Result<Value, String> {
        self.catalog_confirmed(kind, project, query, false).await
    }

    pub async fn catalog_confirmed(
        &self,
        kind: Catalog,
        project: &str,
        query: &str,
        confirm_guard: bool,
    ) -> Result<Value, String> {
        project_id(project)?;
        match kind {
            Catalog::Resources => {
                let mut result = self
                    .mcp_confirmed("resources/list", json!({}), confirm_guard)
                    .await?;
                let resources = result["resources"]
                    .as_array_mut()
                    .ok_or("智力中枢资源格式无效")?;
                resources.retain(|entry| {
                    entry["uri"].as_str().is_some_and(|uri| {
                        uri == format!("vessel://kb/{project}")
                            || uri == format!("vessel://skills/{project}/skills.lock")
                            || uri == format!("vessel://radar/{project}")
                            || uri.starts_with(&format!("vessel://recall/{project}/"))
                            || uri.starts_with(&format!("vessel://handover/{project}/"))
                    })
                });
                Ok(result)
            }
            Catalog::Kb => {
                self.search_confirmed(project, query, false, confirm_guard)
                    .await
            }
            Catalog::Tree if !query.is_empty() => {
                self.search_confirmed(project, query, true, confirm_guard)
                    .await
            }
            Catalog::Tree => {
                self.resource_confirmed(&format!("vessel://kb/{project}"), confirm_guard)
                    .await
            }
            Catalog::Skills => {
                self.resource_confirmed(
                    &format!("vessel://skills/{project}/skills.lock"),
                    confirm_guard,
                )
                .await
            }
            Catalog::Radar => {
                self.resource_confirmed(&format!("vessel://radar/{project}"), confirm_guard)
                    .await
            }
        }
    }

    async fn resource_confirmed(&self, uri: &str, confirm_guard: bool) -> Result<Value, String> {
        let result = self
            .mcp_confirmed("resources/read", json!({"uri":uri}), confirm_guard)
            .await?;
        let entry = result["contents"]
            .as_array()
            .filter(|items| items.len() == 1)
            .and_then(|items| items.first())
            .filter(|item| item["uri"] == uri)
            .ok_or("智力中枢资源标识不匹配")?;
        let text = entry["text"].as_str().ok_or("智力中枢资源为空")?;
        serde_json::from_str(text).map_err(|_| "智力中枢资源格式无效".into())
    }

    /// 舰桥的工具「取知识」：在项目知识库里检索，带工作号让舰艇按卡记账。
    pub async fn knowledge_search(&self, project: &str, query: &str, work: &str) -> Result<Value, String> {
        project_id(project)?;
        let query = query.trim();
        if query.is_empty() || query.len() > 256 || query.contains('\0') || private_marker(query) {
            return Err("含本机敏感内容，已留在本地".into());
        }
        let mut result = self
            .knowledge_rpc(
                "tools/call",
                json!({"name":"search_kb","arguments":{"project_id":project,"query":query,"limit":8,"work_id":work}}),
            )
            .await?;
        tool_content(&mut result)
    }

    /// 舰桥的工具「取知识」：读一份资源（文档目录、一篇文档、Skill 清单、一个 Skill），返回类型和正文。
    pub async fn knowledge_resource(&self, uri: &str, work: &str) -> Result<(String, String), String> {
        let uri = uri.trim();
        if !uri.starts_with("vessel://")
            || uri.len() > 512
            || uri.chars().any(char::is_control)
            || private_marker(uri)
        {
            return Err("含本机敏感内容，已留在本地".into());
        }
        let result = self
            .knowledge_rpc("resources/read", json!({"uri":uri,"work_id":work}))
            .await?;
        let entry = result["contents"]
            .as_array()
            .filter(|items| items.len() == 1)
            .and_then(|items| items.first())
            .filter(|item| item["uri"] == uri)
            .ok_or("舰艇的回答对不上")?;
        let text = entry["text"].as_str().ok_or("舰艇的回答是空的")?;
        Ok((entry["mimeType"].as_str().unwrap_or_default().to_owned(), text.to_owned()))
    }

    /// 舰桥的工具「取知识」：一段收起来的长内容，从 offset 接着读。
    pub async fn knowledge_recall(&self, project: &str, id: &str, offset: usize, work: &str) -> Result<Value, String> {
        project_id(project)?;
        if !git::safe_id(id, 80) || private_marker(id) {
            return Err("含本机敏感内容，已留在本地".into());
        }
        let mut result = self
            .knowledge_rpc(
                "tools/call",
                json!({"name":"recall","arguments":{"project_id":project,"id":id,"offset":offset,"limit":16384,"work_id":work}}),
            )
            .await?;
        tool_content(&mut result)
    }

    /// 给智能体看的话：舰艇为什么没给。不重试，不弹确认。
    async fn knowledge_rpc(&self, method: &str, params: Value) -> Result<Value, String> {
        let request = self.intel(Method::POST, "/mcp").json(&json!({
            "jsonrpc":"2.0","id":1,"method":method,"params":params
        }));
        let mut reply: Value = receive_once(request).await.map_err(|error| match error {
            ReplyError::Transport => "连不上舰艇，过一会儿再试".to_owned(),
            ReplyError::GuardConfirm { .. } => {
                "舰艇这次要机主点头才给看（读得太多或太快），先用手上的".to_owned()
            }
            ReplyError::Status(StatusCode::NOT_FOUND) => "舰艇上没有这一项".to_owned(),
            ReplyError::Status(StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) => {
                "舰艇没给：没有权限，或内容不公开".to_owned()
            }
            ReplyError::Status(StatusCode::BAD_REQUEST) => "舰艇说参数不对".to_owned(),
            other => other.message(),
        })?;
        if reply["jsonrpc"] != "2.0" || reply["id"] != 1 || reply.get("error").is_some() {
            return Err("舰艇没给这一项".into());
        }
        reply
            .as_object_mut()
            .and_then(|object| object.remove("result"))
            .ok_or_else(|| "舰艇的回答看不懂".into())
    }

    pub async fn search(&self, project: &str, query: &str, tree: bool) -> Result<Value, String> {
        self.search_confirmed(project, query, tree, false).await
    }

    async fn search_confirmed(
        &self,
        project: &str,
        query: &str,
        tree: bool,
        confirm_guard: bool,
    ) -> Result<Value, String> {
        project_id(project)?;
        let query = query.trim();
        if query.is_empty() || query.len() > 256 || private_marker(query) || !shareable_hint(query)
        {
            return Err("请输入不含个人路径或凭证的公开检索词".into());
        }
        let name = if tree { "read_kb_tree" } else { "search_kb" };
        let mut response = self
            .mcp_confirmed(
                "tools/call",
                json!({
                    "name":name,"arguments":{"project_id":project,"query":query,"limit":8}
                }),
                confirm_guard,
            )
            .await?;
        if response["isError"] == true || !response["structuredContent"].is_object() {
            return Err("智力中枢检索失败".into());
        }
        Ok(response["structuredContent"].take())
    }

    async fn mcp_confirmed(
        &self,
        method: &str,
        params: Value,
        confirm_guard: bool,
    ) -> Result<Value, String> {
        let request = self.intel(Method::POST, "/mcp").json(&json!({
            "jsonrpc":"2.0","id":1,"method":method,"params":params
        }));
        let request = if confirm_guard {
            self.with_bvl_confirm(request)?
        } else {
            request
        };
        let mut reply: Value = receive(request).await?;
        if reply["jsonrpc"] != "2.0" || reply["id"] != 1 || reply.get("error").is_some() {
            return Err("智力中枢 RPC 请求被拒绝".into());
        }
        reply
            .as_object_mut()
            .and_then(|object| object.remove("result"))
            .ok_or_else(|| "智力中枢 RPC 响应无效".into())
    }
}

/// 工具调用的结果：要结构化的那份；没有就解析正文。
fn tool_content(result: &mut Value) -> Result<Value, String> {
    if result["isError"] == true {
        return Err("舰艇没给这一项".into());
    }
    if result["structuredContent"].is_object() {
        return Ok(result["structuredContent"].take());
    }
    result["content"][0]["text"]
        .as_str()
        .and_then(|text| serde_json::from_str(text).ok())
        .ok_or_else(|| "舰艇的回答看不懂".into())
}

pub(crate) async fn receive<T: DeserializeOwned>(request: RequestBuilder) -> Result<T, String> {
    receive_once(request).await.map_err(ReplyError::message)
}

pub(crate) enum ReplyError {
    Transport,
    Status(StatusCode),
    GuardConfirm { flags: Vec<String>, detail: String },
    Invalid,
}

impl ReplyError {
    pub(crate) fn message(self) -> String {
        match self {
            Self::Transport => "舰艇连接中断或超时".into(),
            Self::Status(status) => format!("舰艇拒绝该请求（HTTP {}）", status.as_u16()),
            Self::GuardConfirm { flags, detail } => {
                if detail.is_empty() {
                    format!("多步门卫需要人工确认（HTTP 409 · {}）", flags.join(","))
                } else {
                    format!(
                        "多步门卫需要人工确认（HTTP 409 · {}）：{}",
                        flags.join(","),
                        detail
                    )
                }
            }
            Self::Invalid => "舰艇响应格式无效或超过上限".into(),
        }
    }
}

pub(crate) async fn receive_once<T: DeserializeOwned>(
    request: RequestBuilder,
) -> Result<T, ReplyError> {
    let response = request.send().await.map_err(|_| ReplyError::Transport)?;
    receive_response(response).await
}

async fn receive_response<T: DeserializeOwned>(
    mut response: reqwest::Response,
) -> Result<T, ReplyError> {
    let status = response.status();
    if !status.is_success() {
        if status == StatusCode::CONFLICT {
            let mut buf = Vec::new();
            while let Ok(Some(chunk)) = response.chunk().await {
                if buf.len() + chunk.len() > 4096 {
                    break;
                }
                buf.extend_from_slice(&chunk);
            }
            if let Ok(val) = serde_json::from_slice::<serde_json::Value>(&buf) {
                let guard = if val["needs_confirm"] == serde_json::Value::Bool(true) {
                    Some(&val)
                } else if val["error"]["data"]["needs_confirm"] == serde_json::Value::Bool(true) {
                    Some(&val["error"]["data"])
                } else {
                    None
                };
                if let Some(guard) = guard {
                    let flags = guard["risk_flags"]
                        .as_array()
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|v| v.as_str().map(str::to_owned))
                                .take(8)
                                .collect()
                        })
                        .unwrap_or_default();
                    let detail = guard["detail"]
                        .as_str()
                        .map(|s| s.chars().take(160).collect())
                        .unwrap_or_default();
                    return Err(ReplyError::GuardConfirm { flags, detail });
                }
            }
        }
        return Err(ReplyError::Status(status));
    }
    read_json_checked(response, MAX_FRAME)
        .await
        .map_err(|err| match err {
            JsonError::Transport => ReplyError::Transport,
            JsonError::Invalid => ReplyError::Invalid,
        })
}

fn slug_token(body: &str) -> bool {
    body.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

#[cfg(test)]
#[test]
fn request_keeps_bearer_on_configured_origin() {
    let origin = origin("http://127.0.0.1:49152/").unwrap();
    let client = VesselClient::new(origin.as_str(), format!("bvl_{}", "A".repeat(43))).unwrap();
    let request = |route| client.device(Method::GET, route).build();
    let absolute = request("/v1/status").unwrap();
    assert_eq!(absolute.url().path(), "/v1/status");
    assert_eq!(absolute.timeout(), Some(&Duration::from_secs(38)));
    assert_eq!(request("v1/status").unwrap().url().path(), "/v1/status");
    assert!(request("//127.0.0.1:49153/status").is_err());
    assert!(request("http://fixture@127.0.0.1:49152/status").is_err());
    assert!(request("http://[").is_err());
}

#[cfg(test)]
#[tokio::test]
async fn knowledge_outbound_calls_block_sensitive_inputs_locally_with_zero_http() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let seen = hits.clone();
    let server = tokio::spawn(async move {
        while listener.accept().await.is_ok() {
            seen.fetch_add(1, Ordering::SeqCst);
        }
    });
    let client =
        VesselClient::new(&format!("http://{address}"), format!("bvl_{}", "A".repeat(43))).unwrap();
    let work = "wk-20261204-0100-0009";
    let path_probe = ["检查 /", "home", "/alice/secret"].concat();
    let key_probe = ["token sk", "-1234567890abcdef"].concat();
    let private_probe = ["private-", "repo", " 私有仓"].concat();
    for query in [
        path_probe.as_str(),
        key_probe.as_str(),
        "读取 .env 里的 api_key",
        private_probe.as_str(),
    ] {
        let err = client.knowledge_search("demo", query, work).await.unwrap_err();
        assert!(err.contains("敏感"), "{query}: {err}");
    }
    for uri in [
        "vessel://kb/demo/.env",
        "vessel://kb/demo/docs/private/notes.md",
        "vessel://kb/demo/sk-secret.md",
        "vessel://kb/demo/a\nb.md",
        "not-vessel://kb/demo/a.md",
    ] {
        let err = client.knowledge_resource(uri, work).await.unwrap_err();
        assert!(err.contains("敏感"), "{uri}: {err}");
    }
    assert!(
        client
            .knowledge_recall("demo", "private-chunk", 0, work)
            .await
            .is_err()
    );
    tokio::task::yield_now().await;
    assert_eq!(hits.load(Ordering::SeqCst), 0, "敏感内容不得发往网络");
    server.abort();
}

fn is_non_loopback_lan_http(url: &Url) -> bool {
    if url.scheme() != "http" {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let Ok(v4) = host.parse::<std::net::Ipv4Addr>() else {
        return false;
    };
    let [a, b, ..] = v4.octets();
    v4.is_private() || (a == 100 && (64..=127).contains(&b))
}

fn is_vessel_http_host(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    host.parse::<std::net::Ipv4Addr>()
        .is_ok_and(|ip| ip == std::net::Ipv4Addr::LOCALHOST)
        || (host.starts_with('[')
            && host.ends_with(']')
            && host[1..host.len() - 1]
                .parse::<std::net::Ipv6Addr>()
                .is_ok_and(|ip| ip == std::net::Ipv6Addr::LOCALHOST))
        || is_non_loopback_lan_http(url)
}

pub(crate) fn origin(endpoint: &str) -> Result<Url, String> {
    let origin = brain::endpoint_url(endpoint).ok_or("舰艇地址无效")?;
    let allowed_http = origin.scheme() == "http" && is_vessel_http_host(&origin);
    if (origin.scheme() != "https" && !allowed_http)
        || origin.host().is_none()
        || !origin.username().is_empty()
        || origin.password().is_some()
        || origin.path() != "/"
        || origin.query().is_some()
        || origin.fragment().is_some()
        || endpoint.contains('%')
    {
        return Err("请输入舰艇 HTTPS 源地址，或回环/局域网/Tailscale IP 的 HTTP 源地址".into());
    }
    Ok(origin)
}

fn contains_boundary_prefix(lower: &str, prefix: &str) -> bool {
    let bytes = lower.as_bytes();
    let mut offset = 0;
    while let Some(pos) = lower[offset..].find(prefix) {
        let start = offset + pos;
        if start == 0 || !bytes[start - 1].is_ascii_alphanumeric() {
            return true;
        }
        offset = start + 1;
    }
    false
}

fn contains_aws_key_id(lower: &str) -> bool {
    let bytes = lower.as_bytes();
    for prefix in ["akia", "asia"] {
        let mut offset = 0;
        while let Some(pos) = lower[offset..].find(prefix) {
            let start = offset + pos;
            let end = start + 20;
            if (start == 0 || !bytes[start - 1].is_ascii_alphanumeric())
                && end <= bytes.len()
                && bytes[start + 4..end]
                    .iter()
                    .all(|b| b.is_ascii_alphanumeric())
                && (end == bytes.len() || !bytes[end].is_ascii_alphanumeric())
            {
                return true;
            }
            offset = start + 1;
        }
    }
    false
}

fn contains_google_api_key(lower: &str) -> bool {
    let bytes = lower.as_bytes();
    let mut offset = 0;
    while let Some(pos) = lower[offset..].find("aiza") {
        let start = offset + pos;
        if start == 0 || !bytes[start - 1].is_ascii_alphanumeric() {
            let run = bytes[start + 4..]
                .iter()
                .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                .count();
            if run >= 25 {
                return true;
            }
        }
        offset = start + 1;
    }
    false
}

fn contains_jwt_marker(lower: &str) -> bool {
    let bytes = lower.as_bytes();
    let mut offset = 0;
    while let Some(pos) = lower[offset..].find("eyj") {
        let start = offset + pos;
        if start == 0 || !bytes[start - 1].is_ascii_alphanumeric() {
            let token = &lower[start..];
            let end = token
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
                .count();
            let mut parts = token[..end].split('.');
            if let (Some(head), Some(payload), Some(sig), None) =
                (parts.next(), parts.next(), parts.next(), parts.next())
                && head.len() >= 11
                && payload.len() >= 8
                && sig.len() >= 12
            {
                return true;
            }
        }
        offset = start + 1;
    }
    false
}

pub(crate) fn has_credential_marker(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    [
        "bvl_",
        "bm_",
        "brf_",
        "sk-",
        "sk_",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "glpat-",
    ]
    .iter()
    .any(|prefix| contains_boundary_prefix(&lower, prefix))
        || lower.contains("-----begin")
        || contains_aws_key_id(&lower)
        || contains_google_api_key(&lower)
        || contains_jwt_marker(&lower)
}

pub fn portable_bundle_url(raw: &str, url: &Url) -> bool {
    let lower = raw.to_ascii_lowercase();
    url.query().is_none()
        && url.fragment().is_none()
        && !lower.contains('%')
        && !has_credential_marker(&lower)
        && !["oauth", "bearer"].iter().any(|mark| lower.contains(mark))
}

fn fingerprint(parts: &[&str]) -> String {
    let mut digest = Blake2b512::new();
    for part in parts {
        digest.update(part.as_bytes());
        digest.update([0]);
    }
    hex::encode(&digest.finalize()[..32])
}

pub(crate) fn project_id(project: &str) -> Result<(), String> {
    if public_slug(project) {
        Ok(())
    } else {
        Err("舰艇项目标识无效".into())
    }
}

fn public_slug(value: &str) -> bool {
    value.len() <= 80 && public_repo_name(value)
}

fn public_repo_name(value: &str) -> bool {
    (1..=100).contains(&value.len())
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        && !value.contains("..")
        && !private_marker(value)
}

pub fn repo_id(value: &str) -> bool {
    match value.split_once('/') {
        Some((owner, repo)) => public_slug(owner) && public_slug(repo),
        None => public_repo_name(value),
    }
}

pub fn branch(reference: &str) -> bool {
    !reference.is_empty()
        && reference.len() <= 180
        && !reference.starts_with(['-', '/'])
        && !reference.contains("..")
        && !reference.ends_with(['/', '.'])
        && reference
            .split('/')
            .all(|word| !word.is_empty() && !word.starts_with('.') && !word.ends_with(".lock"))
        && reference
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b))
        && !private_marker(reference)
}

pub(crate) fn private_marker(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    has_credential_marker(&lower)
        || [
            "■■",
            "台下",
            "私有仓",
            "private",
            ".env",
            ".ssh",
            ".gemini",
            ".claude",
            ".codex",
            "oauth",
            "credential",
            "cookie",
            "api_key",
            "bearer ",
            "secret_key",
            "access_token",
            "refresh_token",
            "client_secret",
            "passwd",
            "/home/",
            "/users/",
            "c:\\",
            "~/",
            "terminal_log",
            "terminal_history",
            "personal_memory",
            "restricted_skill",
            "id_rsa",
            "id_ed25519",
        ]
        .iter()
        .any(|marker| lower.contains(marker))
}
