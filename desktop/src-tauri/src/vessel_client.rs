mod link;
mod pod;

pub use link::{
    CallAuditReport, CardState, Help, HelpCard, HelpProof, LinkCursor, LinkEvent, ProofDiff,
};
pub use pod::{
    DecisionKind, HandoverAnnotation, HandoverCreate, HandoverDecision, HandoverOp, PodEvidence,
    PodMerge, PodReviewer, PodTask,
};

use crate::{
    brain::{self, JsonError, local_client, read_json_checked, shareable_hint},
    git,
};
use blake2::{Blake2b512, Digest};
use reqwest::{Client, Method, RequestBuilder, StatusCode, Url};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};

const MAX_FRAME: usize = 1024 * 1024;

#[derive(Clone)]
pub struct VesselClient {
    kernel: Url,
    intel: Url,
    transport: Client,
    link: Arc<link::LinkTransport>,
    token: String,
    member_token: Option<String>,
    binding: String,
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
            .is_some_and(|body| body.len() == 43 && slug_token(body))
            || member_token.as_deref().is_some_and(|token| {
                !token
                    .strip_prefix("bm_")
                    .is_some_and(|body| (20..=120).contains(&body.len()) && slug_token(body))
            })
        {
            return Err("舰艇需要有效格式的 bvl_ 设备令牌；项目舱另用 bm_ 成员令牌".into());
        }
        let binding = fingerprint(&[kernel.as_str(), intel.as_str(), &token]);
        let transport = local_client(Duration::from_secs(38)).map_err(|_| "舰艇传输不可用")?;
        let link = Arc::new(link::LinkTransport::new().map_err(|_| "舰艇事件传输不可用")?);
        Ok(Self {
            kernel,
            intel,
            transport,
            link,
            token,
            member_token,
            binding,
        })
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

    fn intel(&self, method: Method, route: &str) -> RequestBuilder {
        Self::request(&self.transport, method, &self.intel, route, &self.token)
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
        Ok(Self::request(
            &self.transport,
            method,
            &self.kernel,
            route,
            token,
        ))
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

    pub(crate) async fn advertised_model(&self) -> Result<(Option<Url>, Option<String>), String> {
        #[derive(Deserialize)]
        struct JoinInfo {
            local_llm_url: Option<String>,
            #[serde(default)]
            local_llm_model: Option<String>,
        }

        let response = self
            .device(Method::GET, "/api/vessel/join-info")
            .timeout(Duration::from_secs(3))
            .send()
            .await
            .map_err(|_| "舰艇入舰通告不可用")?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok((None, None));
        }
        let info: JoinInfo = read_json_checked(response, 16_384)
            .await
            .map_err(|_| "舰艇入舰通告无效")?;
        let Some(raw) = info.local_llm_url else {
            return Ok((None, None));
        };
        let url = brain::parse_model_url(&raw)?;
        if !portable_bundle_url(&raw, &url) {
            return Ok((None, None));
        }
        let model = info
            .local_llm_model
            .as_deref()
            .and_then(|name| brain::parse_model_name(name).ok());
        Ok((Some(url), model))
    }

    pub async fn catalog(
        &self,
        kind: Catalog,
        project: &str,
        query: &str,
    ) -> Result<Value, String> {
        project_id(project)?;
        match kind {
            Catalog::Resources => {
                let mut result = self.mcp("resources/list", json!({})).await?;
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
            Catalog::Kb => self.search(project, query, false).await,
            Catalog::Tree if !query.is_empty() => self.search(project, query, true).await,
            Catalog::Tree => self.resource(&format!("vessel://kb/{project}")).await,
            Catalog::Skills => {
                self.resource(&format!("vessel://skills/{project}/skills.lock"))
                    .await
            }
            Catalog::Radar => self.resource(&format!("vessel://radar/{project}")).await,
        }
    }

    async fn resource(&self, uri: &str) -> Result<Value, String> {
        let result = self.mcp("resources/read", json!({"uri":uri})).await?;
        let entry = result["contents"]
            .as_array()
            .filter(|items| items.len() == 1)
            .and_then(|items| items.first())
            .filter(|item| item["uri"] == uri)
            .ok_or("智力中枢资源标识不匹配")?;
        let text = entry["text"].as_str().ok_or("智力中枢资源为空")?;
        serde_json::from_str(text).map_err(|_| "智力中枢资源格式无效".into())
    }

    pub async fn search(&self, project: &str, query: &str, tree: bool) -> Result<Value, String> {
        project_id(project)?;
        let query = query.trim();
        if query.is_empty() || query.len() > 256 || private_marker(query) || !shareable_hint(query)
        {
            return Err("请输入不含个人路径或凭证的公开检索词".into());
        }
        let name = if tree { "read_kb_tree" } else { "search_kb" };
        let mut response = self
            .mcp(
                "tools/call",
                json!({
                    "name":name,"arguments":{"project_id":project,"query":query,"limit":8}
                }),
            )
            .await?;
        if response["isError"] == true || !response["structuredContent"].is_object() {
            return Err("智力中枢检索失败".into());
        }
        Ok(response["structuredContent"].take())
    }

    async fn mcp(&self, method: &str, params: Value) -> Result<Value, String> {
        let mut reply: Value = receive(self.intel(Method::POST, "/mcp").json(&json!({
            "jsonrpc":"2.0","id":1,"method":method,"params":params
        })))
        .await?;
        if reply["jsonrpc"] != "2.0" || reply["id"] != 1 || reply.get("error").is_some() {
            return Err("智力中枢 RPC 请求被拒绝".into());
        }
        reply
            .as_object_mut()
            .and_then(|object| object.remove("result"))
            .ok_or_else(|| "智力中枢 RPC 响应无效".into())
    }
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
            if let Ok(val) = serde_json::from_slice::<serde_json::Value>(&buf)
                && val["needs_confirm"] == serde_json::Value::Bool(true)
            {
                let flags = val["risk_flags"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .take(8)
                            .collect()
                    })
                    .unwrap_or_default();
                let detail = val["detail"]
                    .as_str()
                    .map(|s| s.chars().take(160).collect())
                    .unwrap_or_default();
                return Err(ReplyError::GuardConfirm { flags, detail });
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
    let client = Client::new();
    let origin = origin("http://127.0.0.1:49152/").unwrap();
    let request =
        |route| VesselClient::request(&client, Method::GET, &origin, route, "fixture").build();
    assert_eq!(request("/v1/status").unwrap().url().path(), "/v1/status");
    assert_eq!(request("v1/status").unwrap().url().path(), "/v1/status");
    assert!(request("//127.0.0.1:49153/status").is_err());
    assert!(request("http://fixture@127.0.0.1:49152/status").is_err());
    assert!(request("http://[").is_err());
}

pub(crate) fn origin(endpoint: &str) -> Result<Url, String> {
    let origin = brain::endpoint_url(endpoint).ok_or("舰艇地址无效")?;
    let loopback = matches!(origin.host_str(), Some("127.0.0.1" | "[::1]"));
    if (origin.scheme() != "https" && !(origin.scheme() == "http" && loopback))
        || origin.host().is_none()
        || !origin.username().is_empty()
        || origin.password().is_some()
        || origin.path() != "/"
        || origin.query().is_some()
        || origin.fragment().is_some()
    {
        return Err("请输入舰艇 HTTPS 源地址。本机联调可用回环 HTTP".into());
    }
    Ok(origin)
}

pub(crate) fn portable_bundle_url(raw: &str, url: &Url) -> bool {
    let raw = raw.to_ascii_lowercase();
    url.query().is_none()
        && url.fragment().is_none()
        && !raw.contains('%')
        && ![
            "bvl_",
            "bm_",
            "brf_",
            "sk-",
            "sk_",
            "ghp_",
            "github_pat_",
            "glpat-",
            "oauth",
            "bearer",
        ]
        .iter()
        .any(|prefix| raw.contains(prefix))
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
    (1..=80).contains(&value.len())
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
        None => public_slug(value),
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
    let value = value.to_ascii_lowercase();
    [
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
        "bvl_",
        "bm_",
        "brf_",
        "sk-",
        "sk_",
        "ghp_",
        "github_pat_",
        "akia",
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
    .any(|marker| value.contains(marker))
}
