#[cfg(test)]
mod tests;

use crate::{
    brain,
    desk::Desk,
    discover,
    git,
    guard::LocalGuard,
    loopback::{self, ControlInfo, MAX_MCP_REQUEST_BYTES},
    orca::{Partner, WorkRequest},
    pow::Suite,
    vessel::Vessel,
    vessel_client,
};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    path::PathBuf,
    sync::Arc,
};

const PROTOCOL_VERSION: &str = "2025-11-25";
const SUPPORTED_VERSIONS: &[&str] = &[PROTOCOL_VERSION, "2025-06-18", "2025-03-26"];
const MAX_DIFF_LINES: usize = 400;
const DEFAULT_DIFF_LINES: usize = 200;
const MAX_AUDIT_TOOL_CHARS: usize = 64;

/// 普通会话只问正在运行的本机桌面。设备令牌和舰艇地址始终由桌面持有。
pub async fn list_vessel_projects() -> Result<Value, &'static str> {
    if cfg!(target_os = "macos") {
        return Err("macOS 请在桌面舰桥查看项目，普通会话不开放此入口");
    }
    query_projects(&control_info()?).await
}

pub(crate) fn control_info() -> Result<ControlInfo, &'static str> {
    let root = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        discover::user_home().map(|home| home.join("Library/Application Support"))
    } else {
        std::env::var_os("XDG_DATA_HOME").map(PathBuf::from)
            .filter(|dir| dir.is_absolute())
            .or_else(|| discover::user_home().map(|home| home.join(".local/share")))
    };
    let dir = std::env::var_os("BRIDGE_DESKTOP_STATE_DIR")
        .map(PathBuf::from)
        .or_else(|| root.map(|dir| dir.join("work.bridge.desktop")))
        .filter(|dir| dir.is_absolute())
        .ok_or("找不到桌面舰桥目录")?;
    let raw = crate::vessel::read_regular_nofollow(&dir.join("instance.json"), 4096, true)
        .ok_or("请先启动本机桌面舰桥")?;
    serde_json::from_str(&raw).map_err(|_| "本机舰桥信息无效")
}

async fn query_projects(info: &ControlInfo) -> Result<Value, &'static str> {
    let unavailable = "请启动本机 0.4.2 或更新版本的桌面舰桥并连接舰艇";
    let addr = info.address.parse::<std::net::SocketAddrV4>().map_err(|_| unavailable)?;
    if *addr.ip() != std::net::Ipv4Addr::LOCALHOST || addr.port() == 0
        || info.token.len() != 64 || !info.token.bytes().all(|c| c.is_ascii_hexdigit())
    {
        return Err(unavailable);
    }
    let response = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(std::time::Duration::from_secs(6))
        .build().map_err(|_| unavailable)?
        .post(format!("http://{addr}/mcp"))
        .bearer_auth(&info.token)
        .json(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":"list_vessel_projects","arguments":{}}}))
        .send().await.map_err(|_| unavailable)?;
    let result: Value = brain::read_json_checked(response, 1024 * 1024).await.map_err(|_| unavailable)?;
    if result["id"] != 1 || result["result"]["isError"] != false || result.get("error").is_some() {
        return Err(unavailable);
    }
    let rows = result.pointer("/result/structuredContent/projects")
        .and_then(Value::as_array).ok_or(unavailable)?;
    let mut projects = Vec::with_capacity(rows.len());
    for row in rows {
        let id = row["project_id"].as_str().ok_or(unavailable)?;
        let repo = row["repo"].as_str().ok_or(unavailable)?;
        vessel_client::project_id(id).map_err(|_| unavailable)?;
        if !vessel_client::repo_id(repo) { return Err(unavailable); }
        projects.push(json!({"project_id":id,"repo":repo}));
    }
    Ok(json!({"projects":projects}))
}

#[derive(Clone)]
pub struct LocalMcpState {
    pub info: ControlInfo,
    pub desk: Arc<Desk>,
    pub vessel: Arc<Vessel>,
    pub guard: Arc<LocalGuard>,
    pub extra_roots: Vec<PathBuf>,
    pub on_dirty: Arc<dyn Fn() + Send + Sync>,
}

pub fn router(state: LocalMcpState) -> Router {
    Router::new()
        .route("/mcp", post(rpc))
        .layer(DefaultBodyLimit::max(MAX_MCP_REQUEST_BYTES))
        .with_state(state)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InitializeParams {
    #[serde(default, rename = "protocolVersion")]
    protocol_version: Option<String>,
    #[serde(default)]
    capabilities: Value,
    #[serde(default, rename = "clientInfo")]
    client_info: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolCallParams {
    name: String,
    #[serde(default)]
    arguments: Value,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct EmptyArgs {}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct DiffArgs {
    terminal_id: Option<u32>,
    repo: Option<String>,
    max_lines: Option<usize>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ExplainArgs {
    terminal_id: Option<u32>,
    repo: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct VerifyArgs {
    terminal_id: Option<u32>,
    repo: Option<String>,
    suite: Option<Suite>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StartWorktreeArgs {
    repo: String,
    #[serde(default)]
    base: Option<String>,
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    partner: Option<Partner>,
    #[serde(default)]
    suite: Option<Suite>,
    #[serde(default)]
    scopes: Vec<String>,
}

fn rpc_ok(id: Value, result: Value) -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result,
        })),
    )
        .into_response()
}

fn rpc_err(status: StatusCode, id: Value, code: i32, message: &str, data: Option<Value>) -> Response {
    let mut err = json!({
        "code": code,
        "message": message,
    });
    if let Some(extra) = data {
        err["data"] = extra;
    }
    (
        status,
        Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": err,
        })),
    )
        .into_response()
}

fn tool_ok(id: Value, structured: Value) -> Response {
    let text = serde_json::to_string(&structured).unwrap_or_else(|_| "{}".to_owned());
    rpc_ok(
        id,
        json!({
            "content": [{ "type": "text", "text": text }],
            "structuredContent": structured,
            "isError": false,
        }),
    )
}

fn tool_err(id: Value, message: &str) -> Response {
    rpc_ok(
        id,
        json!({
            "content": [{ "type": "text", "text": message }],
            "isError": true,
        }),
    )
}

fn safe_tool_label(name: &str) -> String {
    name.trim()
        .chars()
        .filter(|ch| !ch.is_control())
        .take(MAX_AUDIT_TOOL_CHARS)
        .collect()
}

fn confirm_required(id: Value, tool: &str) -> Response {
    let safe = safe_tool_label(tool);
    rpc_err(
        StatusCode::CONFLICT,
        id,
        -32009,
        "高危、跨项目或未隔离操作必须交回桌面端人工确认，本机 MCP 不得直接放行",
        Some(json!({
            "needs_confirm": true,
            "verdict": "confirm",
            "tool": safe,
            "surface": "local_mcp",
        })),
    )
}

fn forbidden_repo(id: Value, message: &str) -> Response {
    rpc_err(StatusCode::FORBIDDEN, id, -32003, message, None)
}

pub fn is_high_risk_tool(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "clean_execute"
            | "execute_cleanup"
            | "clean_configure"
            | "clean_undo"
            | "approve_card"
            | "approve_gold_card"
            | "accept_help"
            | "accept_help_card"
            | "vessel_accept"
            | "hand_back"
            | "vessel_proof"
            | "handover_create"
            | "handover_annotate"
            | "handover_decide"
            | "handover_finalize"
            | "finalize_handover"
            | "pod_merge"
            | "git_push"
            | "write_file"
            | "delete_files"
            | "delete_worktree"
            | "cage_start"
            | "cage_update"
            | "prison_recover"
            | "terminal_stop"
            | "runner_stop"
    ) || [
        "delete",
        "purge",
        "remove",
        "approve",
        "finalize",
        "hand_back",
        "clean_execute",
        "force_push",
        "git_push",
        "reset_hard",
        "pod_merge",
        "write_file",
        "handover_",
    ]
    .iter()
    .any(|keyword| lower.contains(keyword))
}

fn tool_definitions() -> Value {
    let mut tools = json!([
        {
            "name": "desktop_status",
            "description": "只读：返回本机工作台快照、舰艇连接状态、终端列表以及自动发现的 Orca / Claude Cage / agy / 本地仓库。",
            "annotations": { "readOnlyHint": true, "destructiveHint": false },
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "list_local_repos",
            "description": "只读：扫描本机默认安全工作区与已授权项目路径并列出公开 Git 仓库、当前分支和自动判定的验收套件。",
            "annotations": { "readOnlyHint": true, "destructiveHint": false },
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "get_local_diff",
            "description": "只读：读取当前工作树或指定已发现本地公开 Git 仓库的 working diff 摘要和截取正文。",
            "annotations": { "readOnlyHint": true, "destructiveHint": false },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "terminal_id": { "type": "integer", "minimum": 1 },
                    "repo": { "type": "string", "minLength": 1, "maxLength": 512 },
                    "max_lines": { "type": "integer", "minimum": 1, "maximum": 400 }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "explain_local_diff",
            "description": "只读：使用离线静态规则或已配局域网小模型解释当前工作树或已发现本地仓库的改动。",
            "annotations": { "readOnlyHint": true, "destructiveHint": false },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "terminal_id": { "type": "integer", "minimum": 1 },
                    "repo": { "type": "string", "minLength": 1, "maxLength": 512 }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "run_local_verify",
            "description": "非破坏性验收：对当前工作树或已发现本地公开仓库运行锁定测试套件并返回 PoW 证据状态。",
            "annotations": { "readOnlyHint": false, "destructiveHint": false },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "terminal_id": { "type": "integer", "minimum": 1 },
                    "repo": { "type": "string", "minLength": 1, "maxLength": 512 },
                    "suite": { "type": "string", "enum": ["cargo", "npm", "python"] }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "list_pending_cards",
            "description": "只读：列出待人工确认的帮忙金卡、清理卡及本机交接/停机提醒（仅查看，审批须由人工在桌面端确认）。",
            "annotations": { "readOnlyHint": true, "destructiveHint": false },
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "start_orca_worktree",
            "description": "受限：按 Desk 校验为已发现或已授权的本地公开 Git 仓库启动 Orca 隔离工作树。",
            "annotations": { "readOnlyHint": false, "destructiveHint": false },
            "inputSchema": {
                "type": "object",
                "required": ["repo"],
                "properties": {
                    "repo": { "type": "string", "minLength": 1, "maxLength": 512 },
                    "base": { "type": "string", "minLength": 1, "maxLength": 180 },
                    "prompt": { "type": "string", "maxLength": 8192 },
                    "partner": { "type": "string", "enum": ["codex", "gemini", "agy"] },
                    "suite": { "type": "string", "enum": ["cargo", "npm", "python"] },
                    "scopes": {
                        "type": "array",
                        "maxItems": 2,
                        "items": { "type": "string", "minLength": 1, "maxLength": 240 }
                    }
                },
                "additionalProperties": false
            }
        }
    ]);
    if !cfg!(target_os = "macos") {
        tools.as_array_mut().unwrap().push(json!({
            "name": "list_vessel_projects",
            "description": "只读查看当前设备有权访问的舰艇公开项目，仅返回项目 ID 和仓库名。",
            "annotations": { "readOnlyHint": true, "destructiveHint": false },
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        }));
    }
    tools
}

fn collect_trusted_scan_roots(state: &LocalMcpState) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for path in state.extra_roots.iter().chain(state.vessel.project_paths().iter()) {
        if path.is_absolute() && !discover::has_private_segment(path) {
            roots.push(path.clone());
        }
    }
    roots
}

fn vessel_authorized_repos(state: &LocalMcpState) -> BTreeSet<PathBuf> {
    let mut allowed = BTreeSet::new();
    for path in state.vessel.project_paths() {
        if let Ok(canonical) = path.canonicalize()
            && !discover::has_private_segment(&canonical)
        {
            allowed.insert(canonical);
        }
    }
    allowed
}

fn authorized_repo_set(state: &LocalMcpState) -> BTreeSet<PathBuf> {
    let mut allowed = vessel_authorized_repos(state);
    for tree in state.desk.orca.worktrees() {
        if tree.session > 0
            && let Ok(canonical) = tree.path.canonicalize()
            && !discover::has_private_segment(&canonical)
        {
            allowed.insert(canonical);
        }
    }
    allowed
}

enum TargetError {
    Forbidden(String),
    NotFound(String),
}

fn canonicalize_public_repo_arg(raw: &str) -> Result<PathBuf, TargetError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 512 || trimmed.contains('\0') {
        return Err(TargetError::Forbidden("仓库路径无效".into()));
    }
    let requested = PathBuf::from(trimmed);
    if !requested.is_absolute() || discover::has_private_segment(&requested) {
        return Err(TargetError::Forbidden("拒绝访问受保护或私有路径".into()));
    }
    let canonical = requested
        .canonicalize()
        .map_err(|_| TargetError::Forbidden("目标本地仓库不存在或不可访问".into()))?;
    if !canonical.is_dir() || discover::has_private_segment(&canonical) {
        return Err(TargetError::Forbidden("拒绝访问受保护或私有路径".into()));
    }
    Ok(canonical)
}

fn resolve_authorized_read_dir(
    state: &LocalMcpState,
    terminal_id: Option<u32>,
    repo: Option<&str>,
) -> Result<PathBuf, TargetError> {
    if let Some(tid) = terminal_id {
        let path = state
            .desk
            .work_path(tid)
            .ok_or_else(|| TargetError::NotFound("未找到对应终端的工作树路径".to_owned()))?;
        if discover::has_private_segment(&path) {
            return Err(TargetError::Forbidden("拒绝访问受保护或私有路径".into()));
        }
        return Ok(path);
    }
    if let Some(raw) = repo.map(str::trim).filter(|value| !value.is_empty()) {
        let canonical = canonicalize_public_repo_arg(raw)?;
        let allowed = authorized_repo_set(state);
        if !allowed.contains(&canonical) {
            return Err(TargetError::Forbidden(
                "目标仓库不在当前 Vessel 已授权项目或活跃工作树列表中".into(),
            ));
        }
        return Ok(canonical);
    }
    state
        .desk
        .orca
        .worktrees()
        .into_iter()
        .rev()
        .find(|tree| tree.session > 0 && !discover::has_private_segment(&tree.path))
        .map(|tree| tree.path)
        .ok_or_else(|| TargetError::NotFound("当前无活跃工作树，请传入 terminal_id 或已授权项目 repo 路径".into()))
}

async fn rpc(
    State(state): State<LocalMcpState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(status) = loopback::authorize(&headers, &state.info) {
        return status.into_response();
    }
    let input: Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(_) => return rpc_err(StatusCode::BAD_REQUEST, Value::Null, -32700, "Parse error", None),
    };
    let id = input.get("id").cloned().unwrap_or(Value::Null);
    let valid_id = id.is_null()
        || id.is_i64()
        || id.is_u64()
        || id
            .as_str()
            .is_some_and(|raw| raw.len() <= 128 && !raw.contains('\0'));
    if !valid_id || input.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return rpc_err(StatusCode::BAD_REQUEST, Value::Null, -32600, "Invalid Request", None);
    }
    let Some(method) = input.get("method").and_then(Value::as_str) else {
        return rpc_err(StatusCode::BAD_REQUEST, id, -32600, "Invalid Request", None);
    };
    let params = input.get("params").cloned().unwrap_or_else(|| json!({}));

    match method {
        "initialize" => {
            let parsed: InitializeParams = match serde_json::from_value(params) {
                Ok(value) => value,
                Err(_) => return rpc_err(StatusCode::OK, id, -32602, "Invalid params", None),
            };
            let _ = (&parsed.capabilities, &parsed.client_info);
            let version = parsed
                .protocol_version
                .as_deref()
                .filter(|v| SUPPORTED_VERSIONS.contains(v))
                .unwrap_or(PROTOCOL_VERSION);
            rpc_ok(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": {
                        "tools": { "listChanged": false }
                    },
                    "serverInfo": {
                        "name": "bridge-desktop-local",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
            )
        }
        "notifications/initialized" => {
            if id.is_null() {
                StatusCode::ACCEPTED.into_response()
            } else {
                rpc_ok(id, json!({}))
            }
        }
        "ping" => rpc_ok(id, json!({})),
        "tools/list" => {
            let _: EmptyArgs = match serde_json::from_value(params) {
                Ok(value) => value,
                Err(_) => return rpc_err(StatusCode::OK, id, -32602, "Invalid params", None),
            };
            rpc_ok(id, json!({ "tools": tool_definitions() }))
        }
        "tools/call" => {
            let call: ToolCallParams = match serde_json::from_value(params) {
                Ok(value) => value,
                Err(_) => return rpc_err(StatusCode::OK, id, -32602, "Invalid params", None),
            };
            dispatch_tool(&state, id, &call.name, call.arguments).await
        }
        _ => rpc_err(StatusCode::OK, id, -32601, "Method not found", None),
    }
}

async fn dispatch_tool(
    state: &LocalMcpState,
    id: Value,
    name: &str,
    arguments: Value,
) -> Response {
    if is_high_risk_tool(name) {
        let safe_name = safe_tool_label(name);
        state.guard.record_event(
            "local_mcp",
            &safe_name,
            None,
            "desktop",
            vec!["high_risk_mcp_blocked".into()],
            "confirm",
            "高危或不可逆操作必须交回桌面端人工确认",
        );
        return confirm_required(id, &safe_name);
    }

    let args = if arguments.is_null() {
        json!({})
    } else {
        arguments
    };

    match name {
        "desktop_status" => {
            if serde_json::from_value::<EmptyArgs>(args).is_err() {
                return rpc_err(StatusCode::OK, id, -32602, "Invalid params", None);
            }
            let roots = collect_trusted_scan_roots(state);
            let discovery = discover::discover_host(Some(roots)).await;
            let desk_snapshot = serde_json::to_value(state.desk.snapshot()).unwrap_or_default();
            let vessel_view = serde_json::to_value(state.vessel.view()).unwrap_or_default();
            let terminals = state.desk.terminals.states();
            state.guard.record_event(
                "local_mcp",
                "desktop_status",
                None,
                "desktop",
                vec![],
                "allow",
                "read_only",
            );
            tool_ok(
                id,
                json!({
                    "desk": desk_snapshot,
                    "vessel": vessel_view,
                    "terminals": terminals,
                    "discovery": discovery,
                }),
            )
        }
        "list_vessel_projects" if !cfg!(target_os = "macos") => {
            if serde_json::from_value::<EmptyArgs>(args).is_err() {
                return rpc_err(StatusCode::OK, id, -32602, "Invalid params", None);
            }
            let entries = match state.vessel.available_projects().await {
                Ok(rows) => rows,
                Err(_) => return tool_err(id, "请检查桌面舰桥的连接和项目授权"),
            };
            let projects: Vec<_> = entries.into_iter().map(|row| {
                json!({"project_id": row.project_id, "repo": row.repo})
            }).collect();
            state.guard.record_event("local_mcp", name, None, "desktop", vec![], "allow",
                &format!("count={}", projects.len()));
            tool_ok(id, json!({ "projects": projects }))
        }
        "list_local_repos" => {
            if serde_json::from_value::<EmptyArgs>(args).is_err() {
                return rpc_err(StatusCode::OK, id, -32602, "Invalid params", None);
            }
            let roots = collect_trusted_scan_roots(state);
            let repos = match tokio::task::spawn_blocking(move || discover::discover_repos(Some(&roots))).await {
                Ok(list) => list,
                Err(_) => return tool_err(id, "本地仓库扫描失败"),
            };
            state.guard.record_event(
                "local_mcp",
                "list_local_repos",
                None,
                "desktop",
                vec![],
                "allow",
                &format!("count={}", repos.len()),
            );
            tool_ok(id, json!({ "repos": repos }))
        }
        "get_local_diff" => {
            let parsed: DiffArgs = match serde_json::from_value(args) {
                Ok(value) => value,
                Err(_) => return rpc_err(StatusCode::OK, id, -32602, "Invalid params", None),
            };
            let dir = match resolve_authorized_read_dir(state, parsed.terminal_id, parsed.repo.as_deref()) {
                Ok(path) => path,
                Err(TargetError::Forbidden(err)) => {
                    state.guard.record_event(
                        "local_mcp",
                        "get_local_diff",
                        None,
                        "unauthorized_repo",
                        vec!["cross_project_or_unauthorized_repo".into()],
                        "block",
                        &err,
                    );
                    return forbidden_repo(id, &err);
                }
                Err(TargetError::NotFound(err)) => return tool_err(id, &err),
            };
            let limit = parsed
                .max_lines
                .unwrap_or(DEFAULT_DIFF_LINES)
                .clamp(1, MAX_DIFF_LINES);
            let summary = match git::working_diff_summary(&dir).await {
                Ok(value) => value,
                Err(err) => return tool_err(id, &err),
            };
            let window = match git::working_diff_window(&dir, 0, limit, false).await {
                Ok(value) => value,
                Err(err) => return tool_err(id, &err),
            };
            let target_label = dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "repo".into());
            state.guard.record_event(
                "local_mcp",
                "get_local_diff",
                None,
                &target_label,
                vec![],
                "allow",
                &format!("files={} lines={}", summary.files, window.total_lines),
            );
            let truncated = window.lines.len() < window.total_lines;
            tool_ok(
                id,
                json!({
                    "repo": dir.to_string_lossy(),
                    "summary": summary,
                    "hash": window.hash,
                    "total_lines": window.total_lines,
                    "returned_lines": window.lines.len(),
                    "truncated": truncated,
                    "lines": window.lines,
                }),
            )
        }
        "explain_local_diff" => {
            let parsed: ExplainArgs = match serde_json::from_value(args) {
                Ok(value) => value,
                Err(_) => return rpc_err(StatusCode::OK, id, -32602, "Invalid params", None),
            };
            let dir = match resolve_authorized_read_dir(state, parsed.terminal_id, parsed.repo.as_deref()) {
                Ok(path) => path,
                Err(TargetError::Forbidden(err)) => {
                    state.guard.record_event(
                        "local_mcp",
                        "explain_local_diff",
                        None,
                        "unauthorized_repo",
                        vec!["cross_project_or_unauthorized_repo".into()],
                        "block",
                        &err,
                    );
                    return forbidden_repo(id, &err);
                }
                Err(TargetError::NotFound(err)) => return tool_err(id, &err),
            };
            let (summary, samples) = match git::working_diff_with_summary(&dir).await {
                Ok(value) => value,
                Err(err) => return tool_err(id, &err),
            };
            let model_url = state
                .desk
                .local_llm_url(state.vessel.local_llm_url().as_deref())
                .filter(|url| vessel_client::portable_bundle_url(url.as_str(), url));
            let model_name = state
                .desk
                .local_llm_model(state.vessel.local_llm_model().as_deref());
            let explanation =
                brain::explain_diff_for_model(&summary, &samples, model_url.as_ref(), model_name.as_deref()).await;
            let target_label = dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "repo".into());
            state.guard.record_event(
                "local_mcp",
                "explain_local_diff",
                None,
                &target_label,
                vec![],
                "allow",
                &format!("source={}", explanation.source),
            );
            tool_ok(id, serde_json::to_value(explanation).unwrap_or_default())
        }
        "run_local_verify" => {
            let parsed: VerifyArgs = match serde_json::from_value(args) {
                Ok(value) => value,
                Err(_) => return rpc_err(StatusCode::OK, id, -32602, "Invalid params", None),
            };
            let _ = parsed.suite;
            if let Some(tid) = parsed.terminal_id {
                return match state.desk.verify(tid).await {
                    Ok(view) => {
                        (state.on_dirty)();
                        state.guard.record_event(
                            "local_mcp",
                            "run_local_verify",
                            Some(&view.proof.work_id),
                            &format!("terminal:{tid}"),
                            vec![],
                            "allow",
                            &format!("exit={:?}", view.proof.exit_code),
                        );
                        tool_ok(
                            id,
                            json!({
                                "mode": "worktree",
                                "terminal_id": tid,
                                "proof": view.proof,
                                "output": view.output,
                            }),
                        )
                    }
                    Err(err) => {
                        state.guard.record_event(
                            "local_mcp",
                            "run_local_verify",
                            None,
                            &format!("terminal:{tid}"),
                            vec![],
                            "block",
                            &err,
                        );
                        tool_err(id, &err)
                    }
                };
            }

            let target_tree = if let Some(raw) = parsed.repo.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
                let canonical = match canonicalize_public_repo_arg(raw) {
                    Ok(path) => path,
                    Err(TargetError::Forbidden(err)) | Err(TargetError::NotFound(err)) => {
                        state.guard.record_event(
                            "local_mcp",
                            "run_local_verify",
                            None,
                            "unauthorized_repo",
                            vec!["private_or_invalid_repo".into()],
                            "block",
                            &err,
                        );
                        return forbidden_repo(id, &err);
                    }
                };
                state
                    .desk
                    .orca
                    .worktrees()
                    .into_iter()
                    .find(|tree| {
                        tree.session > 0
                            && !discover::has_private_segment(&tree.path)
                            && tree.path.canonicalize().ok().as_ref() == Some(&canonical)
                    })
            } else {
                state
                    .desk
                    .orca
                    .worktrees()
                    .into_iter()
                    .rev()
                    .find(|tree| tree.session > 0 && !discover::has_private_segment(&tree.path))
            };

            let Some(tree) = target_tree else {
                state.guard.record_event(
                    "local_mcp",
                    "run_local_verify",
                    None,
                    "unisolated_or_cross_project",
                    vec!["verify_requires_active_worktree_or_confirm".into()],
                    "confirm",
                    "仅允许在活跃隔离工作树直接验收，未隔离或跨项目目录须交回桌面端人工确认",
                );
                return confirm_required(id, "run_local_verify");
            };

            match state.desk.verify(tree.session).await {
                Ok(view) => {
                    (state.on_dirty)();
                    state.guard.record_event(
                        "local_mcp",
                        "run_local_verify",
                        Some(&view.proof.work_id),
                        &tree.id,
                        vec![],
                        "allow",
                        &format!("exit={:?}", view.proof.exit_code),
                    );
                    tool_ok(
                        id,
                        json!({
                            "mode": "worktree",
                            "terminal_id": tree.session,
                            "proof": view.proof,
                            "output": view.output,
                        }),
                    )
                }
                Err(err) => {
                    state.guard.record_event(
                        "local_mcp",
                        "run_local_verify",
                        None,
                        &tree.id,
                        vec![],
                        "block",
                        &err,
                    );
                    tool_err(id, &err)
                }
            }
        }
        "list_pending_cards" => {
            if serde_json::from_value::<EmptyArgs>(args).is_err() {
                return rpc_err(StatusCode::OK, id, -32602, "Invalid params", None);
            }
            let vessel_val = serde_json::to_value(state.vessel.view()).unwrap_or_default();
            let desk_val = serde_json::to_value(state.desk.snapshot()).unwrap_or_default();
            let help_cards = vessel_val["help"].as_array().cloned().unwrap_or_default();
            let cleanup_offers = vessel_val["cleanup"].as_array().cloned().unwrap_or_default();
            let frozen_slots: Vec<Value> = desk_val["slots"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|slot| slot["phase"] == "frozen")
                .cloned()
                .collect();
            let handover = desk_val["handover"].clone();
            let issue = desk_val["issue"].clone();
            let local_alerts = frozen_slots.len()
                + usize::from(!handover.is_null())
                + usize::from(handover.is_null() && !issue.is_null() && frozen_slots.is_empty());
            let total_pending = help_cards.len() + cleanup_offers.len() + local_alerts;
            state.guard.record_event(
                "local_mcp",
                "list_pending_cards",
                None,
                "desktop",
                vec![],
                "allow",
                &format!("pending={total_pending}"),
            );
            tool_ok(
                id,
                json!({
                    "help_cards": help_cards,
                    "cleanup_offers": cleanup_offers,
                    "local_handover": handover,
                    "frozen_slots": frozen_slots,
                    "issue": issue,
                    "total_pending": total_pending,
                    "requires_human_confirm": true,
                }),
            )
        }
        "start_orca_worktree" => {
            let parsed: StartWorktreeArgs = match serde_json::from_value(args) {
                Ok(value) => value,
                Err(_) => return rpc_err(StatusCode::OK, id, -32602, "Invalid params", None),
            };
            let dir = match canonicalize_public_repo_arg(&parsed.repo) {
                Ok(path) => path,
                Err(TargetError::Forbidden(err)) | Err(TargetError::NotFound(err)) => {
                    state.guard.record_event(
                        "local_mcp",
                        "start_orca_worktree",
                        None,
                        "unauthorized_repo",
                        vec!["private_or_invalid_repo".into()],
                        "block",
                        &err,
                    );
                    return forbidden_repo(id, &err);
                }
            };
            let authorized = vessel_authorized_repos(state);
            if !authorized.contains(&dir) {
                state.guard.record_event(
                    "local_mcp",
                    "start_orca_worktree",
                    None,
                    "cross_project_or_unconfirmed",
                    vec!["worktree_requires_authorized_project_or_confirm".into()],
                    "confirm",
                    "未在 Vessel 已授权项目中的仓库启动工作树必须交回桌面端人工确认",
                );
                return confirm_required(id, "start_orca_worktree");
            }
            let base = parsed
                .base
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .or_else(|| discover::read_git_head_branch(&dir))
                .unwrap_or_else(|| "main".to_owned());
            let suite = parsed.suite.unwrap_or_else(|| discover::detect_suite(&dir));
            let request = WorkRequest {
                repo: dir.clone(),
                base,
                prompt: parsed.prompt.unwrap_or_default(),
                partner: parsed.partner.unwrap_or(Partner::Codex),
                suite,
                scopes: parsed.scopes,
            };
            let target_label = dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "repo".into());
            match state.desk.orca_start(request).await {
                Ok(worktrees) => {
                    (state.on_dirty)();
                    let wid = worktrees.first().map(|w| w.id.as_str());
                    state.guard.record_event(
                        "local_mcp",
                        "start_orca_worktree",
                        wid,
                        &target_label,
                        vec![],
                        "allow",
                        &format!("worktrees={}", worktrees.len()),
                    );
                    tool_ok(id, json!({ "worktrees": worktrees }))
                }
                Err(err) => {
                    state.guard.record_event(
                        "local_mcp",
                        "start_orca_worktree",
                        None,
                        &target_label,
                        vec![],
                        "block",
                        &err,
                    );
                    tool_err(id, &err)
                }
            }
        }
        _ => rpc_err(StatusCode::OK, id, -32601, "Unknown tool", None),
    }
}
