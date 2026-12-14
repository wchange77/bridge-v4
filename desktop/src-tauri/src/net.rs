use crate::{
    brain::{self, JsonError, read_json_checked},
    egress::{self, Egress},
    process::capture,
};
use reqwest::{Client, Proxy, Url, redirect::Policy};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    net::{IpAddr, Ipv4Addr, SocketAddrV4},
    path::PathBuf,
    time::Duration,
};
use tokio::{
    process::Command,
    time::{Instant, timeout_at},
};

const OPTIONAL_AGENTD: &str = "可选本机网络代理未配置（BRIDGE_AGENTD_URL）";
const STATUS_TIMEOUT: Duration = Duration::from_secs(3);
const CONNECT_TIMEOUT: Duration = Duration::from_millis(950);
const DELAY_TIMEOUT: Duration = Duration::from_secs(15);
const SELECT_TIMEOUT: Duration = Duration::from_secs(10);
const NETCHECK_TIMEOUT: Duration = Duration::from_secs(25);
const PING_TIMEOUT: Duration = Duration::from_secs(12);
const HEAL_TIMEOUT: Duration = Duration::from_secs(18);
const EGRESS_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_NET_BYTES: usize = 512 * 1024;
const MAX_CMD_BYTES: usize = 256 * 1024;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct LocalNetStatus {
    pub source: String,
    pub host: String,
    pub collected_at: Option<u64>,
    pub proxy: ProxyStatus,
    pub egress: EgressSummary,
    pub tailscale: TailscaleStatus,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProxyStatus {
    pub available: bool,
    pub absent: bool,
    pub port: u16,
    pub listening: bool,
    pub mode: Option<String>,
    pub version: Option<String>,
    pub connections: Option<u64>,
    pub groups: Vec<ProxyGroup>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProxyGroup {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub now: Option<String>,
    #[serde(default)]
    pub fixed: String,
    pub egress: Option<String>,
    #[serde(default)]
    pub nodes: Vec<ProxyNode>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProxyNode {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub alive: Option<bool>,
    pub delay: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct EgressSummary {
    pub ip: Option<String>,
    pub asn: Option<u32>,
    pub country: Option<String>,
    pub expected_country: Option<String>,
    pub gate_ok: Option<bool>,
    pub source: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CurrentEgress {
    pub ip: String,
    pub asn: u32,
    pub country: Option<String>,
    pub via_proxy: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TailscaleStatus {
    pub installed: bool,
    pub state: Option<String>,
    pub version: Option<String>,
    pub tailnet: Option<String>,
    pub suffix: Option<String>,
    pub self_name: Option<String>,
    pub self_dns: Option<String>,
    pub self_ip: Option<String>,
    pub exit_node_active: bool,
    pub exit_node_id: Option<String>,
    pub exit_node_name: Option<String>,
    pub health: Vec<String>,
    pub netcheck: Option<TailscaleNetcheck>,
    pub peers: Vec<TailscalePeer>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TailscaleNetcheck {
    pub udp: Option<bool>,
    pub ipv4: Option<bool>,
    pub ipv6: Option<bool>,
    pub hard_nat: Option<bool>,
    pub nearest: Option<String>,
    pub derp: Vec<DerpLatency>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct DerpLatency {
    pub code: String,
    pub name: String,
    pub ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct TailscalePeer {
    pub name: String,
    pub host: String,
    pub dns: String,
    pub os: Option<String>,
    pub ip: String,
    pub online: bool,
    pub active: bool,
    pub mode: String,
    pub cur_addr: String,
    pub relay: String,
    pub exit_node: bool,
    pub latency_ms: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProxyDelayResult {
    pub ok: bool,
    pub group: String,
    pub delays: BTreeMap<String, Option<u64>>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProxySelectResult {
    pub ok: bool,
    pub group: String,
    pub now: Option<String>,
    pub fixed: String,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct TailscaleProbeResult {
    pub kind: String,
    pub target: Option<String>,
    pub ok: bool,
    pub latency_ms: Option<u64>,
    pub via: Option<String>,
    pub mode: Option<String>,
    pub netcheck: Option<TailscaleNetcheck>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct TailscaleHealResult {
    pub action: String,
    pub ok: bool,
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HealAction {
    ClearExit,
    Up,
}

impl HealAction {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim() {
            "clear_exit" => Ok(Self::ClearExit),
            "up" => Ok(Self::Up),
            _ => Err(
                "安全策略禁止停用 Tailscale (down) 或设置任意 Exit-Node；仅允许 clear_exit 与 up"
                    .into(),
            ),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ClearExit => "clear_exit",
            Self::Up => "up",
        }
    }
}

pub fn validate_proxy_group(group: &str) -> Result<(), String> {
    let trimmed = group.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || trimmed.starts_with('-')
        || trimmed.chars().any(char::is_control)
    {
        return Err("代理分组名无效".into());
    }
    Ok(())
}

pub fn validate_proxy_node(node: &str) -> Result<(), String> {
    let trimmed = node.trim();
    if trimmed.len() > 128 || trimmed.starts_with('-') || trimmed.chars().any(char::is_control) {
        return Err("代理节点名无效".into());
    }
    Ok(())
}

pub fn is_egress_group(group: &str) -> bool {
    group.trim().eq_ignore_ascii_case("OPENAI")
}

pub fn validate_ts_target(target: &str) -> Result<(), String> {
    let trimmed = target.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || trimmed.starts_with('-')
        || !trimmed
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._:-".contains(&byte))
    {
        return Err("Tailscale 目标节点标识无效".into());
    }
    Ok(())
}

pub fn base64url_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as usize;
        let b1 = chunk.get(1).copied().unwrap_or(0) as usize;
        let b2 = chunk.get(2).copied().unwrap_or(0) as usize;
        out.push(TABLE[b0 >> 2] as char);
        out.push(TABLE[((b0 & 0x03) << 4) | (b1 >> 4)] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((b1 & 0x0f) << 2) | (b2 >> 6)] as char);
        }
        if chunk.len() > 2 {
            out.push(TABLE[b2 & 0x3f] as char);
        }
    }
    out
}

fn diagnostic_client(timeout: Duration) -> reqwest::ClientBuilder {
    Client::builder()
        .no_proxy()
        .redirect(Policy::none())
        .connect_timeout(CONNECT_TIMEOUT.min(timeout))
        .timeout(timeout)
}

pub(crate) fn parse_agentd_url(value: &str) -> Result<Url, &'static str> {
    brain::endpoint_url(value)
        .filter(|url| {
            brain::loopback_host(url)
                && url.path() == "/"
                && url.query().is_none()
                && url.fragment().is_none()
        })
        .ok_or("本机网络代理地址必须是无凭证的回环 HTTP(S) 源")
}

pub async fn local_net_status(agentd: Option<&Url>) -> LocalNetStatus {
    let deadline = Instant::now() + STATUS_TIMEOUT;
    if let Some(url) = agentd
        && let Ok(status) = fetch_agentd_net(url).await
    {
        return status;
    }
    let local = local_cli_status(deadline.saturating_duration_since(Instant::now())).await;
    agentd_fallback(local, agentd)
}

fn agentd_fallback(mut status: LocalNetStatus, agentd: Option<&Url>) -> LocalNetStatus {
    // Only warn when an explicitly configured agentd failed to respond; leaving agentd unconfigured is normal.
    if agentd.is_some() {
        status
            .warnings
            .push("本机网络代理未响应，已改用本机工具".into());
    }
    status
}

pub async fn local_net_egress(
    port: Option<u16>,
    agentd: Option<&Url>,
) -> Result<CurrentEgress, String> {
    let proxy_port = match port {
        Some(0) => return Err("代理端口无效".into()),
        Some(port) => port,
        None => configured_proxy_port(&local_net_status(agentd).await.proxy)?,
    };
    probe_egress_url(egress::PROBE_URL, proxy_port).await
}

fn configured_proxy_port(proxy: &ProxyStatus) -> Result<u16, String> {
    if proxy.listening && proxy.port > 0 {
        Ok(proxy.port)
    } else {
        Err("没有可用的本机代理，无法校验固定出口".into())
    }
}

async fn probe_egress_url(url: &str, port: u16) -> Result<CurrentEgress, String> {
    probe_egress_with_budget(url, port, EGRESS_TIMEOUT).await
}

async fn probe_egress_with_budget(
    url: &str,
    port: u16,
    budget: Duration,
) -> Result<CurrentEgress, String> {
    let proxy_address = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
    let proxy = Proxy::all(format!("http://{proxy_address}")).map_err(|_| "本机代理地址无效")?;
    let client = diagnostic_client(budget)
        .proxy(proxy)
        .build()
        .map_err(|_| "本机出口探测客户端不可用")?;
    #[derive(Deserialize)]
    struct IpSbSample {
        ip: IpAddr,
        asn: u32,
        country_code: Option<String>,
        country: Option<String>,
    }
    let request = || async {
        let response = client
            .get(url)
            .timeout(budget / 2)
            .send()
            .await
            .map_err(|error| {
                if error.is_timeout() {
                    ("本机代理出口探测超时", true)
                } else {
                    (
                        "无法经本机代理读取公网出口（网络或代理不可达）",
                        error.is_connect(),
                    )
                }
            })?;
        if matches!(response.status().as_u16(), 502 | 503 | 504) {
            return Err(("本机代理暂时无法访问出口探测端点", true));
        }
        read_json_checked::<IpSbSample>(response, 8192)
            .await
            .map_err(|error| match error {
                JsonError::Transport => ("本机代理出口响应中断或超时", true),
                JsonError::Invalid => ("公网出口探测响应无效", false),
            })
    };
    // This is a read-only probe. Both attempts are confined to the same proxy.
    let sample = match request().await {
        Ok(sample) => sample,
        Err((_, true)) => request().await.map_err(|(message, _)| message)?,
        Err((message, false)) => return Err(message.into()),
    };
    let validated = Egress {
        ip: sample.ip,
        asn: sample.asn,
    }
    .validate()?;
    Ok(CurrentEgress {
        ip: validated.ip.to_string(),
        asn: validated.asn,
        country: sample
            .country_code
            .or(sample.country)
            .map(|c| c.trim().to_ascii_uppercase())
            .filter(|c| !c.is_empty()),
        via_proxy: true,
    })
}

async fn fetch_agentd_net(base: &Url) -> Result<LocalNetStatus, String> {
    let client = diagnostic_client(STATUS_TIMEOUT / 2)
        .build()
        .map_err(|_| "本机 HTTP 客户端不可用")?;
    let url = base
        .join("/api/local/net")
        .map_err(|_| "本机网络代理地址无效")?;
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|_| "kit-agentd 未响应")?;
    let payload: Value = read_json_checked(response, MAX_NET_BYTES)
        .await
        .map_err(|_| "kit-agentd 响应无效")?;
    parse_agentd_net(&payload)
}

pub async fn local_proxy_delay(
    group: &str,
    agentd: Option<&Url>,
) -> Result<ProxyDelayResult, String> {
    validate_proxy_group(group)?;
    let group = group.trim();
    let (reply, remaining) = diagnostic_action(
        agentd,
        json!({ "action": "proxy_delay", "group": group }),
        DELAY_TIMEOUT,
    )
    .await?;
    if let Some(reply) = reply {
        return parse_proxy_delay(&reply, group);
    }
    let argv = json!(["delay", group]);
    let encoded = base64url_encode(argv.to_string().as_bytes());
    let out = match run_kit_proxy(&["--argv64", &encoded, "--json"], remaining).await {
        Ok(Some(out)) => out,
        other => {
            return Ok(ProxyDelayResult {
                ok: false,
                group: group.to_owned(),
                delays: BTreeMap::new(),
                error: Some(other.err().unwrap_or_else(|| OPTIONAL_AGENTD.into())),
            });
        }
    };
    let reply: Value = serde_json::from_slice(&out).map_err(|_| "kit-proxy 延迟响应无效")?;
    parse_proxy_delay(&reply, group)
}

pub async fn local_proxy_select(
    group: &str,
    name: &str,
    confirm_egress: bool,
    agentd: Option<&Url>,
) -> Result<ProxySelectResult, String> {
    validate_proxy_group(group)?;
    validate_proxy_node(name)?;
    let group = group.trim();
    let name = name.trim();
    if is_egress_group(group) && !name.is_empty() && !confirm_egress {
        return Err("切换固定出口节点前必须经机主二次确认".into());
    }
    if let Some(reply) = try_agentd_action(
        agentd,
        json!({
            "action": "proxy_select",
            "group": group,
            "name": name,
            "confirm_egress": confirm_egress,
        }),
        SELECT_TIMEOUT,
    )
    .await?
    {
        return parse_proxy_select(&reply, group);
    }
    let mut argv = vec!["select", group];
    if name.is_empty() {
        argv.push("--auto");
    } else {
        argv.push(name);
        if confirm_egress {
            argv.push("--confirm-egress");
        }
    }
    let encoded = base64url_encode(
        serde_json::to_vec(&argv)
            .map_err(|_| "参数编码失败")?
            .as_slice(),
    );
    let Some(out) = run_kit_proxy(&["--argv64", &encoded, "--json"], SELECT_TIMEOUT).await? else {
        return Ok(ProxySelectResult {
            ok: false,
            group: group.into(),
            now: None,
            fixed: String::new(),
            error: Some(OPTIONAL_AGENTD.into()),
        });
    };
    let reply: Value = serde_json::from_slice(&out).map_err(|_| "kit-proxy 切换响应无效")?;
    parse_proxy_select(&reply, group)
}

pub async fn local_tailscale_probe(
    kind: &str,
    target: Option<&str>,
    agentd: Option<&Url>,
) -> Result<TailscaleProbeResult, String> {
    match kind.trim() {
        "netcheck" => {
            if target.is_some_and(|value| !value.trim().is_empty()) {
                return Err("netcheck 不接受目标节点参数".into());
            }
            let (reply, remaining) =
                diagnostic_action(agentd, json!({ "action": "ts_netcheck" }), NETCHECK_TIMEOUT)
                    .await?;
            if let Some(reply) = reply {
                let nc = parse_agentd_netcheck(&reply);
                let ok = nc.error.is_none() && nc.udp.is_some();
                return Ok(TailscaleProbeResult {
                    kind: "netcheck".into(),
                    target: None,
                    ok,
                    latency_ms: None,
                    via: nc.nearest.clone(),
                    mode: None,
                    error: nc.error.clone(),
                    netcheck: Some(nc),
                });
            }
            let (ok, nc) = match run_tailscale(&["netcheck"], remaining).await {
                Ok((status, out)) => {
                    let nc = parse_netcheck_output(&String::from_utf8_lossy(&out));
                    (
                        status.success() && nc.error.is_none() && nc.udp.is_some(),
                        nc,
                    )
                }
                Err(error) => (
                    false,
                    TailscaleNetcheck {
                        error: Some(error),
                        ..Default::default()
                    },
                ),
            };
            Ok(TailscaleProbeResult {
                kind: "netcheck".into(),
                target: None,
                ok,
                latency_ms: None,
                via: nc.nearest.clone(),
                mode: None,
                error: nc.error.clone(),
                netcheck: Some(nc),
            })
        }
        "ping" => {
            let target = target.map(str::trim).unwrap_or("");
            validate_ts_target(target)?;
            let (reply, remaining) = diagnostic_action(
                agentd,
                json!({ "action": "ts_ping", "target": target }),
                PING_TIMEOUT,
            )
            .await?;
            if let Some(reply) = reply {
                return Ok(parse_agentd_ping(&reply, target));
            }
            Ok(
                match run_tailscale(&["ping", "-c", "2", "--timeout", "3s", target], remaining)
                    .await
                {
                    Ok((status, out)) => {
                        parse_ping_output(&String::from_utf8_lossy(&out), target, status.success())
                    }
                    Err(error) => TailscaleProbeResult {
                        kind: "ping".into(),
                        target: Some(target.into()),
                        ok: false,
                        latency_ms: None,
                        via: None,
                        mode: None,
                        netcheck: None,
                        error: Some(error),
                    },
                },
            )
        }
        _ => Err("仅支持 netcheck 或 ping 探测".into()),
    }
}

pub async fn local_tailscale_heal(
    action: &str,
    agentd: Option<&Url>,
) -> Result<TailscaleHealResult, String> {
    let parsed = HealAction::parse(action)?;
    let (agentd_action, cli_args): (&str, &[&str]) = match parsed {
        HealAction::ClearExit => ("ts_clear_exit", &["set", "--exit-node="]),
        HealAction::Up => ("ts_up", &["up", "--timeout=15s"]),
    };
    if let Some(reply) =
        try_agentd_action(agentd, json!({ "action": agentd_action }), HEAL_TIMEOUT).await?
    {
        if reply.get("ok").and_then(Value::as_bool) == Some(false) {
            let err = reply
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("Tailscale 操作未完成");
            return Err(err.into());
        }
        let msg = reply
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or(match parsed {
                HealAction::ClearExit => "已清除 Exit-Node",
                HealAction::Up => "已触发 Tailscale 重连",
            });
        return Ok(TailscaleHealResult {
            action: parsed.as_str().into(),
            ok: true,
            message: msg.into(),
        });
    }
    let (status, out) = run_tailscale(cli_args, HEAL_TIMEOUT).await?;
    if !status.success() {
        let snippet = last_nonempty_line(&String::from_utf8_lossy(&out))
            .unwrap_or_else(|| "Tailscale 命令未成功".into());
        return Err(snippet);
    }
    Ok(TailscaleHealResult {
        action: parsed.as_str().into(),
        ok: true,
        message: match parsed {
            HealAction::ClearExit => "已清除 Tailscale Exit-Node".into(),
            HealAction::Up => "已执行 tailscale up 重连".into(),
        },
    })
}

async fn diagnostic_action(
    base: Option<&Url>,
    body: Value,
    budget: Duration,
) -> Result<(Option<Value>, Duration), String> {
    if base.is_none() {
        return Ok((None, budget));
    }
    let start = Instant::now();
    let response = timeout_at(
        start + budget * 2 / 3,
        try_agentd_action(base, body, budget),
    )
    .await
    .unwrap_or(Ok(None))?;
    Ok((
        response,
        (start + budget).saturating_duration_since(Instant::now()),
    ))
}

async fn try_agentd_action(
    base: Option<&Url>,
    body: Value,
    timeout: Duration,
) -> Result<Option<Value>, String> {
    let Some(base) = base else {
        return Ok(None);
    };
    let client = diagnostic_client(timeout)
        .build()
        .map_err(|_| "本机 HTTP 客户端不可用")?;
    let url = base
        .join("/api/local/action")
        .map_err(|_| "本机网络代理地址无效")?;
    let Ok(mut response) = client
        .post(url)
        .header("X-Bridge", "1")
        .json(&body)
        .send()
        .await
    else {
        return Ok(None);
    };
    let status = response.status();
    if status.as_u16() == 404 || status.as_u16() == 502 {
        return Ok(None);
    }
    if response
        .content_length()
        .is_some_and(|size| size > MAX_NET_BYTES as u64)
    {
        return Err("kit-agentd 动作响应超过上限".into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "kit-agentd 动作响应不可读")?
    {
        if bytes.len() + chunk.len() > MAX_NET_BYTES {
            return Err("kit-agentd 动作响应超过上限".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    let Ok(payload) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok(None);
    };
    if let Some(error) = payload.get("error").and_then(Value::as_str)
        && error.contains("不认识的动作")
    {
        return Ok(None);
    }
    if !status.is_success() {
        let msg = payload
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("kit-agentd 拒绝动作");
        return Err(msg.into());
    }
    Ok(Some(payload))
}

async fn local_cli_status(timeout: Duration) -> LocalNetStatus {
    let (proxy, tailscale) =
        tokio::join!(probe_kit_proxy_cli(timeout), probe_tailscale_cli(timeout));
    let mut warnings = Vec::new();
    if tailscale.exit_node_active {
        warnings.push(
            "检测到 Tailscale Exit-Node 已开启，易与本地代理形成环路，建议清除 Exit-Node".into(),
        );
    }
    if proxy.available && !proxy.listening {
        warnings.push(format!("本机代理端口 127.0.0.1:{} 未监听", proxy.port));
    }
    LocalNetStatus {
        source: "local_cli".into(),
        host: local_hostname(),
        collected_at: None,
        proxy,
        egress: EgressSummary::default(),
        tailscale,
        warnings,
    }
}

async fn probe_kit_proxy_cli(timeout: Duration) -> ProxyStatus {
    match run_kit_proxy(&["status", "--json"], timeout).await {
        Ok(Some(out)) => match serde_json::from_slice::<Value>(&out) {
            Ok(value) => parse_proxy_value(&value),
            Err(_) => ProxyStatus {
                error: Some("kit-proxy 输出不是有效 JSON".into()),
                ..ProxyStatus::default()
            },
        },
        result => ProxyStatus {
            absent: true,
            error: result.err(),
            ..ProxyStatus::default()
        },
    }
}

async fn probe_tailscale_cli(timeout: Duration) -> TailscaleStatus {
    let mut command = tailscale_command(&["status", "--json"]);
    let known = PathBuf::from(command.as_std().get_program()).is_file();
    match capture_tailscale(&mut command, timeout).await {
        Ok((status, out)) => {
            if out.is_empty() && !status.success() {
                return TailscaleStatus {
                    installed: true,
                    error: Some("tailscale status 返回为空".into()),
                    ..TailscaleStatus::default()
                };
            }
            let text = String::from_utf8_lossy(&out);
            let slice = text
                .find('{')
                .map(|idx| &text[idx..])
                .unwrap_or(text.as_ref());
            match serde_json::from_str::<Value>(slice) {
                Ok(value) if status.success() || value.get("BackendState").is_some() => {
                    parse_tailscale_value(&value)
                }
                _ => TailscaleStatus {
                    installed: true,
                    error: Some(
                        last_nonempty_line(&text)
                            .unwrap_or_else(|| "tailscale status 解析失败".into()),
                    ),
                    ..TailscaleStatus::default()
                },
            }
        }
        Err(error) => TailscaleStatus {
            installed: known || error.contains("超时"),
            error: Some(error),
            ..TailscaleStatus::default()
        },
    }
}

pub fn parse_agentd_net(payload: &Value) -> Result<LocalNetStatus, String> {
    if payload.get("ok").and_then(Value::as_bool) == Some(false) {
        return Err(payload
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("kit-agentd 本机网络接口返回失败")
            .into());
    }
    let proxy = payload
        .get("proxy")
        .map(parse_proxy_value)
        .unwrap_or_default();
    let tailscale = payload
        .get("tailscale")
        .map(parse_tailscale_value)
        .unwrap_or_default();
    let egress = parse_egress_summary(payload);
    let mut warnings = Vec::new();
    if tailscale.exit_node_active {
        warnings.push(
            "检测到 Tailscale Exit-Node 已开启，易与本地代理形成环路，建议清除 Exit-Node".into(),
        );
    }
    if proxy.available && !proxy.listening {
        warnings.push(format!("本机代理端口 127.0.0.1:{} 未监听", proxy.port));
    }
    if let Some(issues) = payload
        .get("verify")
        .and_then(|v| v.get("issues"))
        .and_then(Value::as_array)
    {
        for issue in issues.iter().take(6) {
            if let Some(msg) = issue.get("msg").and_then(Value::as_str)
                && !msg.trim().is_empty()
            {
                warnings.push(msg.trim().to_owned());
            }
        }
    }
    Ok(LocalNetStatus {
        source: "agentd".into(),
        host: payload
            .get("host")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(local_hostname),
        collected_at: payload
            .get("collected_at")
            .and_then(Value::as_f64)
            .map(|ts| ts.max(0.0) as u64),
        proxy,
        egress,
        tailscale,
        warnings,
    })
}

fn parse_egress_summary(payload: &Value) -> EgressSummary {
    let mut summary = EgressSummary::default();
    if let Some(verify) = payload.get("verify").filter(|v| v.is_object()) {
        summary.expected_country = verify
            .get("expected_country")
            .and_then(Value::as_str)
            .map(|s| s.to_ascii_uppercase());
        summary.gate_ok = verify.get("gate_ok").and_then(Value::as_bool);
        if let Some(trace) = verify.get("egress_trace").filter(|t| t.is_object())
            && trace.get("ok").and_then(Value::as_bool) != Some(false)
        {
            if let Some(ip) = trace.get("ip").and_then(Value::as_str)
                && ip.parse::<IpAddr>().is_ok()
            {
                summary.ip = Some(ip.to_owned());
                summary.source = Some("cf_trace".into());
            }
            if let Some(loc) = trace.get("loc").and_then(Value::as_str)
                && !loc.trim().is_empty()
            {
                summary.country = Some(loc.trim().to_ascii_uppercase());
            }
        }
        if let Some(iprisk) = verify
            .get("claude_11")
            .and_then(|c| c.get("live"))
            .and_then(|l| l.get("iprisk"))
            .filter(|r| r.is_object())
        {
            if summary.ip.is_none()
                && let Some(ip) = iprisk.get("ip").and_then(Value::as_str)
                && ip.parse::<IpAddr>().is_ok()
            {
                summary.ip = Some(ip.to_owned());
            }
            if let Some(asn) = iprisk
                .get("asn")
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok())
            {
                summary.asn = Some(asn);
            }
            if summary.country.is_none()
                && let Some(cc) = iprisk.get("country_code").and_then(Value::as_str)
                && !cc.trim().is_empty()
            {
                summary.country = Some(cc.trim().to_ascii_uppercase());
            }
        }
    }
    if let Some(egress) = payload.get("egress").filter(|e| e.is_object()) {
        if let Some(ip) = egress.get("ip").and_then(Value::as_str)
            && ip.parse::<IpAddr>().is_ok()
        {
            summary.ip = Some(ip.to_owned());
            summary.source = Some("agentd".into());
        }
        if let Some(asn) = egress
            .get("asn")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
        {
            summary.asn = Some(asn);
        }
        if let Some(cc) = egress
            .get("country")
            .or_else(|| egress.get("country_code"))
            .or_else(|| egress.get("loc"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            summary.country = Some(cc.trim().to_ascii_uppercase());
        }
    }
    summary
}

pub fn parse_proxy_value(value: &Value) -> ProxyStatus {
    let absent = value
        .get("absent")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let ok = value.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let port = value
        .get("port")
        .and_then(Value::as_u64)
        .and_then(|p| u16::try_from(p).ok())
        .unwrap_or(if absent { 0 } else { 7897 });
    let listening = value
        .get("listening")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let groups = value
        .get("groups")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| serde_json::from_value::<ProxyGroup>(item.clone()).ok())
                .collect()
        })
        .unwrap_or_default();
    ProxyStatus {
        available: ok && !absent,
        absent,
        port,
        listening,
        mode: value
            .get("mode")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        version: value
            .get("version")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        connections: value.get("connections").and_then(Value::as_u64),
        groups,
        error: value
            .get("error")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
    }
}

pub fn parse_tailscale_value(value: &Value) -> TailscaleStatus {
    // Support both kit-agentd normalized tailscale JSON and raw `tailscale status --json`.
    let is_raw = value.get("BackendState").is_some() || value.get("Self").is_some();
    if is_raw {
        return parse_raw_tailscale(value);
    }
    let installed = value
        .get("installed")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let state = value
        .get("state")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let self_obj = value.get("self");
    let pings = value.get("pings").and_then(Value::as_object);
    let mut peers = Vec::new();
    let mut active_exit_peer: Option<String> = None;
    if let Some(items) = value.get("peers").and_then(Value::as_array) {
        for item in items {
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let host = item
                .get("host")
                .and_then(Value::as_str)
                .unwrap_or(&name)
                .to_owned();
            let dns = item
                .get("dns")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let ip = item
                .get("ip")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let online = item.get("online").and_then(Value::as_bool).unwrap_or(false);
            let active = item.get("active").and_then(Value::as_bool).unwrap_or(false);
            let cur_addr = item
                .get("cur")
                .or_else(|| item.get("cur_addr"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let relay = item
                .get("relay")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let exit_node = item
                .get("exit_node")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if exit_node && active_exit_peer.is_none() {
                active_exit_peer = Some(if !name.is_empty() {
                    name.clone()
                } else {
                    ip.clone()
                });
            }
            let ping = pings.and_then(|map| map.get(&name));
            let latency_ms = ping
                .and_then(|p| p.get("ms"))
                .and_then(Value::as_f64)
                .map(|ms| ms.round().max(0.0) as u64);
            let ping_kind = ping.and_then(|p| p.get("kind")).and_then(Value::as_str);
            let mode = peer_mode(online, active, &cur_addr, &relay, ping_kind);
            peers.push(TailscalePeer {
                name,
                host,
                dns,
                os: item
                    .get("os")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                ip,
                online,
                active,
                mode,
                cur_addr,
                relay,
                exit_node,
                latency_ms,
            });
        }
    }
    let exit_obj = value.get("exit_node");
    let exit_id = exit_obj
        .and_then(|e| e.get("id"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let exit_name = exit_obj
        .and_then(|e| e.get("name"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or(active_exit_peer.clone());
    let exit_active = (state.as_deref() != Some("Stopped"))
        && (exit_obj
            .and_then(|e| e.get("active"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || exit_id.is_some()
            || active_exit_peer.is_some());
    TailscaleStatus {
        installed,
        state,
        version: value
            .get("version")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        tailnet: value
            .get("tailnet")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        suffix: value
            .get("suffix")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        self_name: self_obj
            .and_then(|s| s.get("name"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        self_dns: self_obj
            .and_then(|s| s.get("dns"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        self_ip: self_obj
            .and_then(|s| s.get("ip"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        exit_node_active: exit_active,
        exit_node_id: exit_id,
        exit_node_name: exit_name,
        health: value
            .get("health")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default(),
        netcheck: value.get("netcheck").map(parse_agentd_netcheck),
        peers,
        error: value
            .get("error")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
    }
}

fn parse_raw_tailscale(value: &Value) -> TailscaleStatus {
    let state = value
        .get("BackendState")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let version = value
        .get("Version")
        .and_then(Value::as_str)
        .and_then(|s| s.split('-').next())
        .map(ToOwned::to_owned);
    let tn = value.get("CurrentTailnet");
    let self_node = value.get("Self");
    let first_ip = |node: Option<&Value>| {
        node.and_then(|n| n.get("TailscaleIPs"))
            .and_then(Value::as_array)
            .and_then(|ips| {
                ips.iter()
                    .filter_map(Value::as_str)
                    .find(|ip| ip.contains('.'))
                    .or_else(|| ips.first().and_then(Value::as_str))
            })
            .map(ToOwned::to_owned)
    };
    let short_name = |node: Option<&Value>| {
        let dns = node
            .and_then(|n| n.get("DNSName"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let first = dns.split('.').next().unwrap_or("");
        if !first.is_empty() {
            first.to_owned()
        } else {
            node.and_then(|n| n.get("HostName"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned()
        }
    };
    let mut peers = Vec::new();
    let mut active_exit_peer = None;
    if let Some(peer_map) = value.get("Peer").and_then(Value::as_object) {
        for item in peer_map.values() {
            let name = short_name(Some(item));
            let host = item
                .get("HostName")
                .and_then(Value::as_str)
                .unwrap_or(&name)
                .to_owned();
            let dns = item
                .get("DNSName")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim_end_matches('.')
                .to_owned();
            let ip = first_ip(Some(item)).unwrap_or_default();
            let online = item.get("Online").and_then(Value::as_bool).unwrap_or(false);
            let active = item.get("Active").and_then(Value::as_bool).unwrap_or(false);
            let cur_addr = item
                .get("CurAddr")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let relay = item
                .get("Relay")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let exit_node = item
                .get("ExitNode")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if exit_node && active_exit_peer.is_none() {
                active_exit_peer = Some(if !name.is_empty() {
                    name.clone()
                } else {
                    ip.clone()
                });
            }
            let mode = peer_mode(online, active, &cur_addr, &relay, None);
            peers.push(TailscalePeer {
                name,
                host,
                dns,
                os: item
                    .get("OS")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                ip,
                online,
                active,
                mode,
                cur_addr,
                relay,
                exit_node,
                latency_ms: None,
            });
        }
    }
    peers.sort_by(|a, b| a.name.cmp(&b.name));
    let exit_id = value
        .get("ExitNodeStatus")
        .and_then(|e| e.get("ID"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let exit_active =
        (state.as_deref() != Some("Stopped")) && (exit_id.is_some() || active_exit_peer.is_some());
    TailscaleStatus {
        installed: true,
        state,
        version,
        tailnet: tn
            .and_then(|t| t.get("Name"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        suffix: tn
            .and_then(|t| t.get("MagicDNSSuffix"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        self_name: Some(short_name(self_node)).filter(|s| !s.is_empty()),
        self_dns: self_node
            .and_then(|n| n.get("DNSName"))
            .and_then(Value::as_str)
            .map(|s| s.trim_end_matches('.').to_owned())
            .filter(|s| !s.is_empty()),
        self_ip: first_ip(self_node),
        exit_node_active: exit_active,
        exit_node_id: exit_id,
        exit_node_name: active_exit_peer,
        health: value
            .get("Health")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default(),
        netcheck: None,
        peers,
        error: None,
    }
}

fn peer_mode(
    online: bool,
    active: bool,
    cur_addr: &str,
    relay: &str,
    ping_kind: Option<&str>,
) -> String {
    if !online {
        return "offline".into();
    }
    if matches!(ping_kind, Some("lan" | "wan")) || !cur_addr.trim().is_empty() {
        return "direct".into();
    }
    if ping_kind == Some("derp") || (active && !relay.trim().is_empty()) {
        return "relay".into();
    }
    if !relay.trim().is_empty() && !active {
        return "idle".into();
    }
    "idle".into()
}

fn parse_agentd_netcheck(value: &Value) -> TailscaleNetcheck {
    let source = value.get("netcheck").unwrap_or(value);
    let derp = source
        .get("derp")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    Some(DerpLatency {
                        code: item.get("code")?.as_str()?.to_owned(),
                        name: item.get("name")?.as_str()?.to_owned(),
                        ms: item.get("ms")?.as_f64()?.round().max(0.0) as u64,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    TailscaleNetcheck {
        udp: source.get("udp").and_then(Value::as_bool),
        ipv4: source.get("ipv4").and_then(Value::as_bool),
        ipv6: source.get("ipv6").and_then(Value::as_bool),
        hard_nat: source.get("hard_nat").and_then(Value::as_bool),
        nearest: source
            .get("nearest")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        derp,
        error: source
            .get("error")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
    }
}

fn parse_proxy_delay(reply: &Value, group: &str) -> Result<ProxyDelayResult, String> {
    let ok = reply.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let error = reply
        .get("error")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    if !ok {
        return Err(error.unwrap_or_else(|| "测延迟失败".into()));
    }
    let mut delays = BTreeMap::new();
    if let Some(map) = reply.get("delays").and_then(Value::as_object) {
        for (node, val) in map {
            delays.insert(node.clone(), val.as_u64().filter(|&ms| ms > 0));
        }
    }
    Ok(ProxyDelayResult {
        ok,
        group: reply
            .get("group")
            .and_then(Value::as_str)
            .unwrap_or(group)
            .to_owned(),
        delays,
        error,
    })
}

fn parse_proxy_select(reply: &Value, group: &str) -> Result<ProxySelectResult, String> {
    let ok = reply.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let error = reply
        .get("error")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    if !ok {
        return Err(error.unwrap_or_else(|| "切换节点失败".into()));
    }
    Ok(ProxySelectResult {
        ok,
        group: reply
            .get("group")
            .and_then(Value::as_str)
            .unwrap_or(group)
            .to_owned(),
        now: reply
            .get("now")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        fixed: reply
            .get("fixed")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        error,
    })
}

fn parse_agentd_ping(reply: &Value, target: &str) -> TailscaleProbeResult {
    let ok = reply.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let latency_ms = reply
        .get("ms")
        .and_then(Value::as_f64)
        .map(|ms| ms.round().max(0.0) as u64);
    let via = reply
        .get("via")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let mode = reply
        .get("kind")
        .and_then(Value::as_str)
        .map(|k| if k == "derp" { "relay" } else { "direct" }.to_owned());
    let error = reply
        .get("error")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    TailscaleProbeResult {
        kind: "ping".into(),
        target: Some(target.into()),
        ok,
        latency_ms,
        via,
        mode,
        netcheck: None,
        error,
    }
}

pub fn parse_netcheck_output(text: &str) -> TailscaleNetcheck {
    let mut kv = BTreeMap::new();
    let mut derp = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix('*')
            && let Some((key, val)) = rest.trim().split_once(':')
        {
            kv.insert(key.trim().to_owned(), val.trim().to_owned());
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix('-')
            && let Some((code, right)) = rest.trim().split_once(':')
            && let Some((lat, name_part)) = right.trim().split_once('(')
        {
            let name = name_part.trim_end_matches(')').trim();
            if let Some(ms) = parse_duration_ms(lat.trim()) {
                derp.push(DerpLatency {
                    code: code.trim().to_owned(),
                    name: name.to_owned(),
                    ms,
                });
            }
        }
    }
    derp.sort_by_key(|item| item.ms);
    derp.truncate(3);
    if !kv.contains_key("UDP") {
        return TailscaleNetcheck {
            error: Some(
                last_nonempty_line(text).unwrap_or_else(|| "netcheck 未返回有效结论".into()),
            ),
            ..TailscaleNetcheck::default()
        };
    }
    TailscaleNetcheck {
        udp: kv.get("UDP").map(|v| v == "true"),
        ipv4: kv.get("IPv4").map(|v| v.starts_with("yes")),
        ipv6: kv.get("IPv6").map(|v| v.starts_with("yes")),
        hard_nat: kv.get("MappingVariesByDestIP").map(|v| v == "true"),
        nearest: kv.get("Nearest DERP").filter(|v| !v.is_empty()).cloned(),
        derp,
        error: None,
    }
}

pub fn parse_ping_output(text: &str, target: &str, exit_ok: bool) -> TailscaleProbeResult {
    let mut best: Option<(String, u64)> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with("pong from ") {
            continue;
        }
        if let Some((_, after_via)) = trimmed.split_once(" via ")
            && let Some((via, dur)) = after_via.rsplit_once(" in ")
            && let Some(ms) = parse_duration_ms(dur.trim())
        {
            best = Some((via.trim().to_owned(), ms));
        }
    }
    if let Some((via, ms)) = best {
        let mode = if via.starts_with("DERP(") {
            "relay"
        } else {
            "direct"
        };
        return TailscaleProbeResult {
            kind: "ping".into(),
            target: Some(target.into()),
            ok: true,
            latency_ms: Some(ms),
            via: Some(via),
            mode: Some(mode.into()),
            netcheck: None,
            error: None,
        };
    }
    TailscaleProbeResult {
        kind: "ping".into(),
        target: Some(target.into()),
        ok: false,
        latency_ms: None,
        via: None,
        mode: None,
        netcheck: None,
        error: Some(last_nonempty_line(text).unwrap_or_else(|| {
            if exit_ok {
                "ping 未收到 pong 回应".into()
            } else {
                "tailscale ping 执行失败".into()
            }
        })),
    }
}

fn parse_duration_ms(token: &str) -> Option<u64> {
    let token = token.trim();
    if let Some(raw) = token.strip_suffix("ms") {
        let val: f64 = raw.trim().parse().ok()?;
        return Some(val.round().max(0.0) as u64);
    }
    if let Some(raw) = token
        .strip_suffix("µs")
        .or_else(|| token.strip_suffix("us"))
    {
        let val: f64 = raw.trim().parse().ok()?;
        return Some((val / 1000.0).round().max(0.0) as u64);
    }
    if let Some(raw) = token.strip_suffix('s') {
        let val: f64 = raw.trim().parse().ok()?;
        return Some((val * 1000.0).round().max(0.0) as u64);
    }
    None
}

fn last_nonempty_line(text: &str) -> Option<String> {
    text.lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| line.chars().take(160).collect())
}

fn local_hostname() -> String {
    for key in ["HOSTNAME", "COMPUTERNAME"] {
        if let Ok(value) = std::env::var(key) {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
    }
    "local".into()
}

fn local_program(path: &std::path::Path) -> bool {
    path.is_absolute() && path.is_file() && !crate::git::private_path(path)
}

fn proxy_on_path(path: Option<&OsStr>) -> Option<PathBuf> {
    #[cfg(windows)]
    let names = ["kit-proxy.exe", "kit-proxy.cmd", "kit-proxy"];
    #[cfg(not(windows))]
    let names = ["kit-proxy"];
    std::env::split_paths(path?)
        .flat_map(|dir| names.map(|name| dir.join(name)))
        .find(|path| local_program(path))
}

fn kit_proxy_command(args: &[&str]) -> Option<Command> {
    let program = match std::env::var_os("BRIDGE_KIT_PROXY") {
        Some(explicit) => {
            let path = PathBuf::from(explicit);
            local_program(&path).then_some(path)?
        }
        None => proxy_on_path(std::env::var_os("PATH").as_deref())?,
    };
    Some(python_or_direct(&program, args))
}

fn python_or_direct(path: &std::path::Path, args: &[&str]) -> Command {
    #[cfg(windows)]
    {
        let executable = path.extension().is_some_and(|ext| {
            ["exe", "cmd", "bat"]
                .iter()
                .any(|kind| ext.eq_ignore_ascii_case(kind))
        });
        let mut cmd = if executable {
            Command::new(path)
        } else {
            let mut python = Command::new("python.exe");
            python.arg(path);
            python
        };
        cmd.args(args);
        cmd
    }
    #[cfg(not(windows))]
    {
        let mut cmd = Command::new(path);
        cmd.args(args);
        cmd
    }
}

async fn run_kit_proxy(args: &[&str], timeout: Duration) -> Result<Option<Vec<u8>>, String> {
    let Some(mut cmd) = kit_proxy_command(args) else {
        return Ok(None);
    };
    let (status, out) = capture(&mut cmd, timeout, MAX_CMD_BYTES)
        .await
        .map_err(|error| format!("kit-proxy 不可用（{error}）"))?;
    if !status.success() && out.is_empty() {
        return Err("kit-proxy 无响应，请检查本机代理是否安装并启动".into());
    }
    Ok(Some(out))
}

fn tailscale_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(explicit) = std::env::var_os("BRIDGE_TAILSCALE_CLI")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute() && path.is_file() && !crate::git::private_path(path))
    {
        out.push(explicit);
    }
    #[cfg(target_os = "linux")]
    out.push(PathBuf::from("/usr/bin/tailscale"));
    #[cfg(target_os = "macos")]
    {
        out.push(PathBuf::from(
            "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
        ));
        out.push(PathBuf::from("/opt/homebrew/bin/tailscale"));
        out.push(PathBuf::from("/usr/local/bin/tailscale"));
    }
    #[cfg(windows)]
    {
        out.extend(
            ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"]
                .iter()
                .filter_map(std::env::var_os)
                .map(PathBuf::from)
                .filter(|dir| dir.is_absolute())
                .map(|dir| dir.join("Tailscale").join("tailscale.exe")),
        );
    }
    out
}

fn tailscale_command(args: &[&str]) -> Command {
    let program = tailscale_candidates()
        .into_iter()
        .find(|path| path.is_file())
        .unwrap_or_else(|| {
            #[cfg(windows)]
            {
                PathBuf::from("tailscale.exe")
            }
            #[cfg(not(windows))]
            {
                PathBuf::from("tailscale")
            }
        });
    let mut cmd = Command::new(program);
    cmd.args(args);
    #[cfg(target_os = "macos")]
    if std::env::var_os("SHLVL").is_none() {
        cmd.env("SHLVL", "1");
    }
    cmd
}

#[cfg(target_os = "linux")]
pub(crate) async fn pinned_tailscale_peer(ip: std::net::Ipv4Addr, pin: &[u8; 32]) -> bool {
    let Ok((status, bytes)) = run_tailscale(&["status", "--json"], Duration::from_secs(2)).await else {
        return false;
    };
    status.success() && serde_json::from_slice(&bytes).is_ok_and(|state| pinned_peer_matches(&state, ip, pin))
}

#[cfg(target_os = "linux")]
fn pinned_peer_matches(state: &Value, ip: std::net::Ipv4Addr, pin: &[u8; 32]) -> bool {
    use subtle::ConstantTimeEq;

    if state["BackendState"] != "Running" {
        return false;
    }
    let Some(peers) = state["Peer"].as_object() else { return false };
    let ip = ip.to_string();
    let mut matches = peers.iter().filter(|(_, row)| {
        row["TailscaleIPs"].as_array().is_some_and(|ips| ips.iter().any(|value| value == ip.as_str()))
    });
    let Some((key, peer)) = matches.next() else { return false };
    let Some(public_key) = key.strip_prefix("nodekey:").and_then(|hex| hex::decode(hex).ok()) else {
        return false;
    };
    matches.next().is_none()
        && peer["Online"] == true
        && peer["Active"] == true
        && public_key.len() == 32
        && bool::from(ring::digest::digest(&ring::digest::SHA256, &public_key).as_ref().ct_eq(pin))
}

async fn run_tailscale(
    args: &[&str],
    timeout: Duration,
) -> Result<(std::process::ExitStatus, Vec<u8>), String> {
    capture_tailscale(&mut tailscale_command(args), timeout).await
}

async fn capture_tailscale(
    command: &mut Command,
    timeout: Duration,
) -> Result<(std::process::ExitStatus, Vec<u8>), String> {
    capture(command, timeout, MAX_CMD_BYTES)
        .await
        .map_err(|error| format!("Tailscale 暂不可用（{error}）"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Json, Router,
        extract::State,
        http::{HeaderMap, StatusCode},
        routing::{get, post},
    };
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    #[cfg(target_os = "linux")]
    #[test]
    fn backup_wireguard_checks_identity_over_direct_and_derp_paths() {
        let bytes = [7u8; 32];
        let key = format!("nodekey:{}", hex::encode(bytes));
        let pin = ring::digest::digest(&ring::digest::SHA256, &bytes);
        let pin = pin.as_ref().try_into().unwrap();
        let ip = std::net::Ipv4Addr::new(100, 76, 3, 2);
        let mut value = serde_json::json!({"BackendState":"Running","Peer":{(&key):{
            "Online":true,"Active":true,"CurAddr":"192.0.2.1:1234","TailscaleIPs":[ip.to_string()],
        }}});
        assert!(pinned_peer_matches(&value, ip, pin));
        value["Peer"][&key]["CurAddr"] = serde_json::json!("");
        assert!(pinned_peer_matches(&value, ip, pin));
        assert!(!pinned_peer_matches(&value, ip, &[0; 32]));
        for flag in ["Online", "Active"] {
            value["Peer"][&key][flag] = json!(false);
            assert!(!pinned_peer_matches(&value, ip, pin));
            value["Peer"][&key][flag] = json!(true);
        }
        value["Peer"]["duplicate"] = value["Peer"][&key].clone();
        assert!(!pinned_peer_matches(&value, ip, pin));
    }

    #[tokio::test]
    async fn optional_agentd_requires_a_loopback_origin_and_skips_unconfigured_calls() {
        let url = |scheme, authority| format!("{scheme}://{authority}");
        assert!(parse_agentd_url(&url("http", "localhost:5100")).is_ok());
        assert!(parse_agentd_url(&format!("http://[{}]:5101/", std::net::Ipv6Addr::LOCALHOST)).is_ok());
        for authority in [
            "user@localhost",
            "localhost:5100/path",
            "localhost?key=test",
            "localhost#fragment",
            "localhost.evil.invalid",
            "example.invalid",
        ] {
            assert!(parse_agentd_url(&url("https", authority)).is_err());
        }
        let budget = Duration::from_secs(3);
        let (result, remaining) = diagnostic_action(None, json!({"action": "proxy_delay"}), budget)
            .await
            .unwrap();
        assert!(result.is_none());
        assert_eq!(remaining, budget);
        assert!(agentd_fallback(LocalNetStatus::default(), None).warnings.is_empty());
        let configured = parse_agentd_url(&url("http", "localhost")).unwrap();
        assert_eq!(
            agentd_fallback(LocalNetStatus::default(), Some(&configured)).warnings,
            ["本机网络代理未响应，已改用本机工具"]
        );
        assert!(proxy_on_path(None).is_none());
    }

    #[test]
    fn parameter_validation_rejects_injection_and_dangerous_tailscale_actions() {
        assert!(validate_proxy_group("OPENAI").is_ok());
        assert!(validate_proxy_group("Proxy-Auto").is_ok());
        assert!(validate_proxy_group("").is_err());
        assert!(validate_proxy_group("-flag").is_err());
        assert!(validate_proxy_group("bad\ngroup").is_err());

        assert!(validate_proxy_node("").is_ok()); // empty means --auto
        assert!(validate_proxy_node("OPENAI-B").is_ok());
        assert!(validate_proxy_node("--auto").is_err());
        assert!(validate_proxy_node("bad\0node").is_err());

        assert!(validate_ts_target("ubuntu").is_ok());
        assert!(validate_ts_target("100.64.0.1").is_ok());
        assert!(validate_ts_target("mac.tail123.ts.net").is_ok());
        assert!(validate_ts_target("").is_err());
        assert!(validate_ts_target("-c").is_err());
        assert!(validate_ts_target("ubuntu;rm").is_err());
        assert!(validate_ts_target("ubuntu id").is_err());

        assert_eq!(HealAction::parse("clear_exit"), Ok(HealAction::ClearExit));
        assert_eq!(HealAction::parse("up"), Ok(HealAction::Up));
        assert!(HealAction::parse("down").is_err());
        assert!(HealAction::parse("set --exit-node=100.64.0.1").is_err());
        assert!(HealAction::parse("exit-node").is_err());
    }

    #[tokio::test]
    async fn egress_group_select_requires_explicit_confirm_and_heal_blocks_down() {
        let err = local_proxy_select("OPENAI", "OPENAI-A", false, None)
            .await
            .unwrap_err();
        assert!(err.contains("二次确认"));

        let err = local_tailscale_heal("down", None).await.unwrap_err();
        assert!(err.contains("禁止"));

        let err = local_tailscale_probe("ping", Some("-bad"), None)
            .await
            .unwrap_err();
        assert!(err.contains("无效"));

        let err = local_tailscale_probe("down", None, None).await.unwrap_err();
        assert!(err.contains("netcheck"));
    }

    #[test]
    fn base64url_matches_kit_proxy_argv64() {
        let encoded = base64url_encode(br#"["select","OPENAI","OPENAI-B","--confirm-egress"]"#);
        assert!(!encoded.contains('+'));
        assert!(!encoded.contains('/'));
        assert!(!encoded.contains('='));
        assert_eq!(
            encoded,
            "WyJzZWxlY3QiLCJPUEVOQUkiLCJPUEVOQUktQiIsIi0tY29uZmlybS1lZ3Jlc3MiXQ"
        );
    }

    #[test]
    fn parses_agentd_net_without_leaking_secrets_and_detects_exit_loop() {
        let payload = json!({
            "ok": true,
            "host": "win-laptop",
            "collected_at": 1733110000.0,
            "proxy": {
                "ok": true,
                "port": 7897,
                "listening": true,
                "mode": "rule",
                "version": "1.19.0",
                "connections": 12,
                "secret": "top-secret-password-never-expose",
                "groups": [{
                    "name": "OPENAI",
                    "type": "Selector",
                    "now": "OPENAI-B",
                    "fixed": "",
                    "egress": "OpenAI",
                    "nodes": [
                        { "name": "OPENAI-B", "type": "Selector", "alive": true, "delay": 118 },
                        { "name": "OPENAI-A", "type": "Selector", "alive": true, "delay": 180 }
                    ]
                }]
            },
            "verify": {
                "expected_country": "US",
                "gate_ok": true,
                "egress_trace": { "ok": true, "ip": "203.0.113.17", "loc": "US" },
                "claude_11": { "live": { "iprisk": { "asn": 64512, "country_code": "US" } } },
                "issues": []
            },
            "tailscale": {
                "installed": true,
                "state": "Running",
                "version": "1.76.1",
                "tailnet": "example.github",
                "suffix": "tail1234.ts.net",
                "self": { "name": "win-laptop", "dns": "win-laptop.tail1234.ts.net", "ip": "100.64.0.2" },
                "exit_node": { "active": true, "id": "node-exit-1", "name": "ubuntu" },
                "peers": [
                    {
                        "name": "ubuntu",
                        "host": "ubuntu",
                        "dns": "ubuntu.tail1234.ts.net",
                        "os": "linux",
                        "ip": "100.64.0.1",
                        "online": true,
                        "active": true,
                        "cur": "192.168.1.10:41641",
                        "relay": "tok",
                        "exit_node": true
                    },
                    {
                        "name": "mac",
                        "host": "mac",
                        "dns": "mac.tail1234.ts.net",
                        "os": "macOS",
                        "ip": "100.64.0.3",
                        "online": true,
                        "active": true,
                        "cur": "",
                        "relay": "hkg",
                        "exit_node": false
                    }
                ],
                "pings": {
                    "ubuntu": { "ok": true, "ms": 2.4, "via": "192.168.1.10:41641", "kind": "lan" },
                    "mac": { "ok": true, "ms": 48.2, "via": "DERP(hkg)", "kind": "derp" }
                }
            }
        });
        let status = parse_agentd_net(&payload).unwrap();
        let serialized = serde_json::to_string(&status).unwrap();
        assert!(!serialized.contains("top-secret-password-never-expose"));
        assert_eq!(status.source, "agentd");
        assert_eq!(status.proxy.port, 7897);
        assert_eq!(status.egress.ip.as_deref(), Some("203.0.113.17"));
        assert_eq!(status.egress.asn, Some(64512));
        assert_eq!(status.egress.country.as_deref(), Some("US"));
        assert!(status.tailscale.exit_node_active);
        assert!(status.warnings.iter().any(|w| w.contains("Exit-Node")));
        assert_eq!(status.tailscale.peers[0].mode, "direct");
        assert_eq!(status.tailscale.peers[0].latency_ms, Some(2));
        assert_eq!(status.tailscale.peers[1].mode, "relay");
        assert_eq!(status.tailscale.peers[1].latency_ms, Some(48));
    }

    #[test]
    fn parses_raw_tailscale_status_and_cli_probe_outputs() {
        let raw = json!({
            "BackendState": "Running",
            "Version": "1.78.0-t123",
            "CurrentTailnet": { "Name": "bridge.net", "MagicDNSSuffix": "tail99.ts.net" },
            "Self": { "HostName": "dev", "DNSName": "dev.tail99.ts.net.", "TailscaleIPs": ["100.100.1.2"] },
            "ExitNodeStatus": { "ID": "n123" },
            "Peer": {
                "nodekey:1": {
                    "HostName": "hub",
                    "DNSName": "hub.tail99.ts.net.",
                    "OS": "linux",
                    "TailscaleIPs": ["100.100.1.1"],
                    "Online": true,
                    "Active": true,
                    "CurAddr": "",
                    "Relay": "nrt",
                    "ExitNode": false
                }
            }
        });
        let ts = parse_tailscale_value(&raw);
        assert!(ts.installed);
        assert!(ts.exit_node_active);
        assert_eq!(ts.self_ip.as_deref(), Some("100.100.1.2"));
        assert_eq!(ts.peers[0].mode, "relay");

        let nc = parse_netcheck_output(
            "Report:\n\t* UDP: true\n\t* IPv4: yes, 203.0.113.5:41641\n\t* IPv6: no\n\t* MappingVariesByDestIP: false\n\t* Nearest DERP: Tokyo\n\t* DERP latency:\n\t\t- tok: 35.4ms (Tokyo)\n\t\t- hkg: 52.1ms (Hong Kong)\n",
        );
        assert_eq!(nc.udp, Some(true));
        assert_eq!(nc.hard_nat, Some(false));
        assert_eq!(nc.nearest.as_deref(), Some("Tokyo"));
        assert_eq!(nc.derp[0].ms, 35);

        let ping = parse_ping_output(
            "pong from hub (100.100.1.1) via DERP(tok) in 42.6ms\npong from hub (100.100.1.1) via 192.168.1.9:41641 in 1.8ms\n",
            "hub",
            true,
        );
        assert!(ping.ok);
        assert_eq!(ping.mode.as_deref(), Some("direct"));
        assert_eq!(ping.latency_ms, Some(2));
    }

    #[test]
    fn platform_discovery_is_clean_across_targets() {
        let candidates = tailscale_candidates();
        assert!(!candidates.is_empty());
        let _ = kit_proxy_command(&["status", "--json"]);
    }

    #[tokio::test]
    async fn agentd_loopback_client_and_action_header_work_end_to_end() {
        let hits = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route(
                "/api/local/net",
                get(|| async {
                    Json(json!({
                        "ok": true,
                        "host": "fixture-host",
                        "proxy": { "ok": true, "port": 7897, "listening": true, "groups": [] },
                        "tailscale": { "installed": true, "state": "Running", "peers": [] }
                    }))
                }),
            )
            .route(
                "/api/local/action",
                post(
                    |State(hits): State<Arc<AtomicUsize>>,
                     headers: HeaderMap,
                     Json(body): Json<Value>| async move {
                        if headers.get("x-bridge").and_then(|v| v.to_str().ok()) != Some("1") {
                            return (
                                StatusCode::FORBIDDEN,
                                Json(json!({ "ok": false, "error": "缺少 X-Bridge" })),
                            );
                        }
                        hits.fetch_add(1, Ordering::Relaxed);
                        (
                            StatusCode::OK,
                            Json(json!({ "ok": true, "group": body["group"], "now": "OPENAI-B", "fixed": "OPENAI-B" })),
                        )
                    },
                ),
            )
            .route(
                "/geoip",
                get(|| async {
                    Json(json!({ "ip": "8.8.4.4", "asn": 15169, "country_code": "us" }))
                }),
            )
            .route(
                "/geoip-private",
                get(|| async {
                    Json(json!({ "ip": "10.0.0.1", "asn": 15169, "country_code": "us" }))
                }),
            )
            .route(
                "/geoip-loopback",
                get(|| async {
                    Json(json!({ "ip": "127.0.0.1", "asn": 15169, "country_code": "us" }))
                }),
            )
            .route(
                "/geoip-cgnat",
                get(|| async {
                    Json(json!({ "ip": "100.64.0.1", "asn": 15169, "country_code": "us" }))
                }),
            )
            .route(
                "/geoip-doc",
                get(|| async {
                    Json(json!({ "ip": "203.0.113.5", "asn": 15169, "country_code": "us" }))
                }),
            )
            .route(
                "/geoip-asn0",
                get(|| async {
                    Json(json!({ "ip": "8.8.4.4", "asn": 0, "country_code": "us" }))
                }),
            )
            .with_state(hits.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let base = format!("http://{addr}");
        let agentd = parse_agentd_url(&base).unwrap();
        let status = local_net_status(Some(&agentd)).await;
        assert_eq!(status.host, "fixture-host");
        assert!(status.proxy.listening);

        let reply = try_agentd_action(
            Some(&agentd),
            json!({ "action": "proxy_select", "group": "OPENAI", "name": "OPENAI-B", "confirm_egress": true }),
            Duration::from_secs(2),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(hits.load(Ordering::Relaxed), 1);
        assert_eq!(
            parse_proxy_select(&reply, "OPENAI").unwrap().now.as_deref(),
            Some("OPENAI-B")
        );

        let egress = probe_egress_url(&format!("{base}/geoip"), addr.port())
            .await
            .unwrap();
        assert!(egress.via_proxy);
        assert_eq!(egress.ip, "8.8.4.4");
        assert_eq!(egress.asn, 15169);
        assert_eq!(egress.country.as_deref(), Some("US"));

        // Invalid public egress responses (private/loopback/CGNAT/doc IP or ASN 0) must all be rejected by Egress::validate().
        for bad_ep in [
            "/geoip-private",
            "/geoip-loopback",
            "/geoip-cgnat",
            "/geoip-doc",
            "/geoip-asn0",
        ] {
            assert!(
                probe_egress_url(&format!("{base}{bad_ep}"), addr.port())
                    .await
                    .is_err(),
                "{bad_ep} must be rejected by Egress::validate"
            );
        }

        server.abort();
    }

    #[tokio::test]
    async fn stalled_agentd_leaves_time_for_the_cli_diagnostic() {
        let hits = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route(
                "/api/local/action",
                post(
                    |State(hits): State<Arc<AtomicUsize>>, headers: HeaderMap| async move {
                        assert_eq!(headers["x-bridge"], "1");
                        hits.fetch_add(1, Ordering::Relaxed);
                        std::future::pending::<Json<Value>>().await
                    },
                ),
            )
            .with_state(hits.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let total = Duration::from_millis(900);
        let agentd = parse_agentd_url(&format!("http://{addr}")).unwrap();
        let (reply, remaining) =
            diagnostic_action(Some(&agentd), json!({"action":"proxy_delay"}), total)
                .await
                .unwrap();
        assert_eq!(hits.load(Ordering::Relaxed), 1);
        assert!(reply.is_none());
        assert!(remaining > Duration::ZERO && remaining <= total / 3);
        server.abort();
        assert!(server.await.unwrap_err().is_cancelled());
    }

    #[tokio::test]
    async fn proxy_timeout_then_healthy_response_recovers_within_one_budget() {
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::{TcpListener, TcpStream},
            time::timeout,
        };

        async fn request(socket: &mut TcpStream) {
            let mut header = Vec::new();
            while !header.ends_with(b"\r\n\r\n") {
                assert!(header.len() < 8192);
                header.push(socket.read_u8().await.unwrap());
            }
            assert!(header.starts_with(b"GET http://127.0.0.1:"));
        }

        let direct = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = proxy.local_addr().unwrap().port();
        let url = format!("http://{}/geoip", direct.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut hung, _) = proxy.accept().await.unwrap();
            request(&mut hung).await;
            hung.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 64\r\n\r\n{")
                .await
                .unwrap();
            let (mut recovered, _) = proxy.accept().await.unwrap();
            request(&mut recovered).await;
            let body = br#"{"ip":"8.8.4.4","asn":15169}"#;
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            recovered.write_all(header.as_bytes()).await.unwrap();
            recovered.write_all(body).await.unwrap();
            assert_eq!(
                timeout(Duration::from_secs(1), hung.read(&mut [0]))
                    .await
                    .unwrap()
                    .unwrap(),
                0
            );
        });
        let budget = Duration::from_millis(800);
        let start = Instant::now();
        let result = probe_egress_with_budget(&url, port, budget).await.unwrap();
        let elapsed = start.elapsed();
        assert!(elapsed >= budget / 2 && elapsed <= budget, "{elapsed:?}");
        assert!(result.via_proxy);
        assert_eq!(result.asn, 15169);
        timeout(Duration::from_secs(2), server)
            .await
            .unwrap()
            .unwrap();
        assert!(
            timeout(Duration::from_millis(40), direct.accept())
                .await
                .is_err()
        );
        eprintln!(
            "proxy-recovery attempts=2 direct_connections=0 budget_ms=800 elapsed_ms={}",
            elapsed.as_millis()
        );
    }

    #[tokio::test]
    async fn configured_but_unreachable_proxy_never_uses_the_direct_route() {
        assert!(
            configured_proxy_port(&ProxyStatus::default())
                .unwrap_err()
                .contains("无法校验")
        );
        let direct = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let unavailable = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = unavailable.local_addr().unwrap().port();
        drop(unavailable);
        let url = format!("http://{}/geoip", direct.local_addr().unwrap());
        let error = probe_egress_url(&url, port).await.unwrap_err();
        assert!(error.contains("代理"), "{error}");
        assert!(
            tokio::time::timeout(Duration::from_millis(60), direct.accept())
                .await
                .is_err()
        );
    }
}
