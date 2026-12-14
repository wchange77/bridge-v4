//! 舰桥的工具（第 1 步 B4）：给 Orca 里的智能体用，经一个小程序（标准输入输出上的 MCP 服务）转到舰桥。
//!
//! - 小程序按 Codex 每次调用时带的会话目录（`_meta` 里 `codex/sandbox-state` 的 `sandboxCwd`）找卡；
//!   没带就用自己的当前目录。Codex 会先剔除调用方自己填的这一项，智能体改不了它。
//! - 令牌只管一张卡，舰桥每次起来重发，写在那张卡工作树自己的 git 目录里：不进工作树，也不进智能体的配置。
//! - 认不出卡、舰桥没开、舰桥答不上来，一律拒绝，不放行。

#[cfg(test)]
mod tests;

use crate::{
    git,
    loopback::{self, MAX_MCP_REQUEST_BYTES},
    orca::SetupItem,
    process::capture,
    vessel::{CardBoard, ToolError, Vessel},
};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::{BufRead, Write},
    net::{Ipv4Addr, SocketAddrV4},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::process::Command;

/// 卡的工作树 git 目录里那张小纸条的文件名。
pub const CARD_FILE: &str = "bridge-card.json";
/// 舰桥主程序带这个参数起来，就只当小程序用。
pub const SHIM_FLAG: &str = "--card-tools";
/// 在 Codex 设置里的名字。
pub const SERVER: &str = "bridge";
/// 舰桥本机端点上收工具调用的地址。
pub const ROUTE: &str = "/card/tool";
/// 七个工具：第 1 步五个，第 2 步加了取知识，之后加了审阅源码读取（`review_read_source`）。
pub const TOOLS: [&str; 7] = [
    "card_get",
    "knowledge",
    "card_progress",
    "ask_owner",
    "review_read_source",
    "submit_evidence",
    "card_create",
];

const FILE_LIMIT: u64 = 4096;
const LINE_LIMIT: usize = 256 * 1024;
const VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const SANDBOX_KEYS: [&str; 2] = ["codex/sandbox-state", "codex/sandbox-state-meta"];
const NOT_A_CARD: &str = "认不出这是哪张卡：舰桥的工具只在舰桥派到 Orca 的卡的工作树里能用";
const NO_BRIDGE: &str = "连不上舰桥：打开舰桥后再试";
const INSTRUCTIONS: &str = "舰桥的工具，只在舰桥派到 Orca 的卡里能用：先用 card_get 看卡，要项目的文档和 Skill 用 knowledge；要问机主用 ask_owner，问完就停下等答复；做完用 submit_evidence 交说明，交完就停下。";

/// 写在卡的工作树 git 目录里的小纸条：哪张卡、这一次的令牌、舰桥在本机哪个端口。
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CardFile {
    pub v: u8,
    pub work_id: String,
    pub token: String,
    pub address: String,
}

impl CardFile {
    fn valid(&self) -> bool {
        self.v == 1
            && git::is_work_id(&self.work_id)
            && self.token.len() == 64
            && self.token.bytes().all(|byte| byte.is_ascii_hexdigit())
            && self
                .address
                .parse::<SocketAddrV4>()
                .is_ok_and(|address| *address.ip() == Ipv4Addr::LOCALHOST && address.port() != 0)
    }
}

/// 解析仓库的规范 `git-common-dir`（普通仓库是 `.git`，链接工作树经 `commondir` 找回主仓库 `.git`）。
fn git_common_dir(repo: &Path) -> Option<PathBuf> {
    let dot = repo.join(".git");
    let meta = std::fs::symlink_metadata(&dot).ok()?;
    if meta.is_dir() {
        return dot.canonicalize().ok();
    }
    if !meta.is_file() || meta.len() > FILE_LIMIT {
        return None;
    }
    let text = std::fs::read_to_string(&dot).ok()?;
    let target = text.lines().next()?.strip_prefix("gitdir:")?.trim();
    if target.is_empty() {
        return None;
    }
    let target = Path::new(target);
    let dir = if target.is_absolute() {
        target.to_path_buf()
    } else {
        repo.join(target)
    };
    let dir = dir.canonicalize().ok()?;
    let common = dir.join("commondir");
    if let Ok(common_meta) = std::fs::symlink_metadata(&common)
        && common_meta.is_file()
        && common_meta.len() <= FILE_LIMIT
        && let Ok(raw) = std::fs::read_to_string(&common)
    {
        let rel = raw.lines().next().map(str::trim).unwrap_or_default();
        if !rel.is_empty() {
            let rel = Path::new(rel);
            let resolved = if rel.is_absolute() {
                rel.to_path_buf()
            } else {
                dir.join(rel)
            };
            return resolved.canonicalize().ok().filter(|path| path.is_dir());
        }
    }
    dir.is_dir().then_some(dir)
}

/// 工作树自己的 git 目录：`.git` 是个文件，指到主仓库的 `.git/worktrees/<名>`，
/// 且不在工作树内部、其 `gitdir` 文件必须指回这个工作树的 `.git`。
/// 主检出（`.git` 是目录）不算：卡只在 Orca 建的工作树里跑。
pub fn git_dir(root: &Path) -> Option<PathBuf> {
    let canon_root = root.canonicalize().ok()?;
    let dot = canon_root.join(".git");
    let meta = std::fs::symlink_metadata(&dot).ok()?;
    if !meta.is_file() || meta.len() > FILE_LIMIT {
        return None;
    }
    let text = std::fs::read_to_string(&dot).ok()?;
    let target = text.lines().next()?.strip_prefix("gitdir:")?.trim();
    if target.is_empty() {
        return None;
    }
    let target = Path::new(target);
    let path = if target.is_absolute() {
        target.to_path_buf()
    } else {
        canon_root.join(target)
    };
    let path = path.canonicalize().ok()?;
    let linked = path
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|name| name == "worktrees");
    if !path.is_dir() || !linked || path.starts_with(&canon_root) {
        return None;
    }
    // 反向校验：<gitdir>/gitdir 必须指回本工作树的 `.git`，拦住工作树内改写 `.git` 重定向到别处。
    let back = path.join("gitdir");
    let back_meta = std::fs::symlink_metadata(&back).ok()?;
    if !back_meta.is_file() || back_meta.len() > FILE_LIMIT {
        return None;
    }
    let back_text = std::fs::read_to_string(&back).ok()?;
    let back_target = back_text.lines().next()?.trim();
    if back_target.is_empty() {
        return None;
    }
    let back_target = Path::new(back_target);
    let back_dot = if back_target.is_absolute() {
        back_target.to_path_buf()
    } else {
        path.join(back_target)
    };
    let canon_dot = dot.canonicalize().ok()?;
    (back_dot.canonicalize().ok()? == canon_dot).then_some(path)
}

/// 工作树自己的 git 目录，且必须严格落在 `repo` 规范 `git-common-dir/worktrees/` 下。
pub fn git_dir_in_repo(repo: &Path, root: &Path) -> Option<PathBuf> {
    let dir = git_dir(root)?;
    let worktrees = git_common_dir(repo)?.join("worktrees").canonicalize().ok()?;
    (dir.parent() == Some(worktrees.as_path())).then_some(dir)
}

/// 从一个目录往上，找到工作树的根（有 `.git` 的那一层）。
pub fn worktree_root(dir: &Path) -> Option<PathBuf> {
    let dir = dir.canonicalize().ok()?;
    dir.ancestors()
        .take(64)
        .find(|path| std::fs::symlink_metadata(path.join(".git")).is_ok())
        .map(Path::to_path_buf)
}

/// 舰桥写小纸条：先校验工作树属于 `repo` 的 `worktrees/` 且反向指回，再写临时文件、设 0600 权限并改名。
pub fn write_card_file(repo: &Path, root: &Path, file: &CardFile) -> Result<(), String> {
    if !file.valid() {
        return Err("工具令牌无效".into());
    }
    let dir = git_dir_in_repo(repo, root).ok_or("这不是 Orca 建的工作树")?;
    let mut temp = tempfile::NamedTempFile::new_in(&dir).map_err(|_| "工具令牌写不进去")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(|_| "工具令牌权限设置失败")?;
    }
    serde_json::to_writer(&mut temp, file).map_err(|_| "工具令牌写不进去")?;
    temp.as_file().sync_all().map_err(|_| "工具令牌写不进去")?;
    temp.persist(dir.join(CARD_FILE))
        .map_err(|_| "工具令牌写不进去")?;
    Ok(())
}

/// 撤掉工作树 git 目录里的小纸条（只删归属 `repo` 且反向指回校验通过的普通文件）。
pub fn remove_card_file(repo: &Path, root: &Path) {
    let Some(dir) = git_dir_in_repo(repo, root) else {
        return;
    };
    let path = dir.join(CARD_FILE);
    if std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file()) {
        let _ = std::fs::remove_file(path);
    }
}

/// 小程序读小纸条。不是普通文件、太大、格式不对，都当没有。
pub fn read_card_file(root: &Path) -> Option<CardFile> {
    let path = git_dir(root)?.join(CARD_FILE);
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > FILE_LIMIT {
        return None;
    }
    let file: CardFile = serde_json::from_slice(&std::fs::read(&path).ok()?).ok()?;
    file.valid().then_some(file)
}

// ---------- 舰桥这头：本机端点上的 /card/tool ----------

#[derive(Clone)]
pub struct ToolsState {
    pub cards: Arc<CardBoard>,
    /// 取知识时向舰艇读，用的是舰桥自己的连接，令牌不经过智能体。
    pub vessel: Arc<Vessel>,
    pub on_dirty: Arc<dyn Fn() + Send + Sync>,
}

pub fn router(state: ToolsState) -> Router {
    Router::new()
        .route(ROUTE, post(call))
        .layer(DefaultBodyLimit::max(MAX_MCP_REQUEST_BYTES))
        .with_state(state)
}

/// 小程序转来的一次调用。主机和来源已经由本机端点查过（只认本机回环地址、不带 Origin）。
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Call {
    work_id: String,
    worktree: PathBuf,
    tool: String,
    #[serde(default)]
    arguments: Value,
}

async fn call(State(state): State<ToolsState>, headers: HeaderMap, body: Bytes) -> Response {
    let Ok(token) = loopback::bearer(&headers) else {
        return answer(StatusCode::UNAUTHORIZED, Err(NOT_A_CARD.into()));
    };
    let Ok(call) = serde_json::from_slice::<Call>(&body) else {
        return answer(StatusCode::BAD_REQUEST, Err("请求格式不对".into()));
    };
    let result = if call.tool == "knowledge" {
        state
            .cards
            .knowledge(&state.vessel, &call.work_id, token, &call.worktree, call.arguments)
            .await
    } else {
        state
            .cards
            .tool(&call.work_id, token, &call.worktree, &call.tool, call.arguments)
            .await
    };
    match result {
        Ok((result, changed)) => {
            if changed {
                (state.on_dirty)();
            }
            answer(StatusCode::OK, Ok(result))
        }
        Err(ToolError::Unknown) => answer(StatusCode::UNAUTHORIZED, Err(NOT_A_CARD.into())),
        Err(ToolError::Refused(message)) => answer(StatusCode::OK, Err(message)),
    }
}

fn answer(status: StatusCode, result: Result<Value, String>) -> Response {
    let body = match result {
        Ok(result) => json!({ "ok": true, "result": result }),
        Err(error) => json!({ "ok": false, "error": error }),
    };
    (status, Json(body)).into_response()
}

// ---------- 智能体那头：标准输入输出上的 MCP 小程序 ----------

/// 舰桥主程序带 `--card-tools`：一行一条消息，把工具调用转给舰桥。
pub fn run_stdio() -> i32 {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let cwd = std::env::current_dir().ok();
    run_stdio_inner(stdin.lock(), stdout.lock(), cwd.as_deref())
}

/// 在指定的输入输出流和工作目录上跑一行一条的 MCP 服务（给测试复用，不再单独编 `bridge-mcp` 二进制）。
pub fn run_stdio_with(input: impl BufRead, output: impl Write, cwd: &Path) -> i32 {
    run_stdio_inner(input, output, Some(cwd))
}

fn run_stdio_inner(mut input: impl BufRead, mut output: impl Write, cwd: Option<&Path>) -> i32 {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return 1;
    };
    // 不走代理：令牌只发给本机的舰桥。
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(30))
        .build()
    else {
        return 1;
    };
    let mut line = String::new();
    loop {
        line.clear();
        match input.read_line(&mut line) {
            Ok(0) => return 0,
            Ok(_) => {}
            Err(_) => return 1,
        }
        let reply = if line.len() > LINE_LIMIT {
            Some(rpc_error(Value::Null, -32600, "请求太大"))
        } else {
            runtime.block_on(handle_in(line.trim(), &client, cwd))
        };
        if let Some(reply) = reply
            && writeln!(output, "{reply}").and_then(|()| output.flush()).is_err()
        {
            return 1;
        }
    }
}

/// 处理一条消息。通知和回应不回话。
pub async fn handle(line: &str, client: &reqwest::Client) -> Option<String> {
    handle_in(line, client, None).await
}

async fn handle_in(line: &str, client: &reqwest::Client, cwd: Option<&Path>) -> Option<String> {
    if line.is_empty() {
        return None;
    }
    let Ok(message) = serde_json::from_str::<Value>(line) else {
        return Some(rpc_error(Value::Null, -32700, "Parse error"));
    };
    let (Some(id), Some(method)) = (
        message.get("id").cloned(),
        message.get("method").and_then(Value::as_str),
    ) else {
        return None;
    };
    let valid_id = id.is_i64() || id.is_u64() || id.as_str().is_some_and(|text| text.len() <= 128);
    if !valid_id || message.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Some(rpc_error(Value::Null, -32600, "Invalid Request"));
    }
    let params = message.get("params").cloned().unwrap_or_else(|| json!({}));
    let result = match method {
        "initialize" => initialize(&params),
        "ping" => json!({}),
        "tools/list" => json!({ "tools": definitions() }),
        "tools/call" => call_tool(&params, client, cwd).await,
        _ => return Some(rpc_error(id, -32601, "Method not found")),
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string())
}

fn rpc_error(id: Value, code: i32, message: &str) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }).to_string()
}

fn initialize(params: &Value) -> Value {
    let asked = params
        .get("protocolVersion")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let version = VERSIONS
        .iter()
        .find(|version| **version == asked)
        .copied()
        .unwrap_or(VERSIONS[0]);
    json!({
        "protocolVersion": version,
        // 声明 codex/sandbox-state：Codex 每次调用都在 _meta 里带上会话目录，小程序靠它认卡。
        "capabilities": {
            "tools": { "listChanged": false },
            "experimental": { "codex/sandbox-state": {} }
        },
        "serverInfo": { "name": SERVER, "version": env!("CARGO_PKG_VERSION") },
        "instructions": INSTRUCTIONS,
    })
}

/// 每个工具的参数约定。
pub fn definitions() -> Value {
    json!([
        {
            "name": "card_get",
            "description": "看这张卡：目标、验收命令、规矩、上次验收的结果、机主的答复。",
            "annotations": { "readOnlyHint": true },
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        },
        {
            "name": "knowledge",
            "description": "取这个项目的知识（只读）：op=search 按 query 搜文档，op=list 看有哪些文档和 Skill，op=read 按 path 读一篇文档、一个 Skill（skills/名字）或一段收起来的长内容（recall:编号），长的用 offset 接着读。",
            "annotations": { "readOnlyHint": true },
            "inputSchema": {
                "type": "object",
                "required": ["op"],
                "properties": {
                    "op": { "type": "string", "enum": ["search", "list", "read"] },
                    "query": { "type": "string", "minLength": 1, "maxLength": 200 },
                    "path": { "type": "string", "minLength": 1, "maxLength": 300 },
                    "offset": { "type": "integer", "minimum": 0 }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "card_progress",
            "description": "报一句进展，写在卡上给机主看。",
            "inputSchema": {
                "type": "object",
                "required": ["text"],
                "properties": { "text": { "type": "string", "minLength": 1, "maxLength": 300 } },
                "additionalProperties": false
            }
        },
        {
            "name": "ask_owner",
            "description": "问机主一句。马上返回「已转给人」，不等答复；问完就停下，答复会在你停手后送来。",
            "inputSchema": {
                "type": "object",
                "required": ["question"],
                "properties": {
                    "question": { "type": "string", "minLength": 1, "maxLength": 1000 },
                    "options": {
                        "type": "array",
                        "maxItems": 4,
                        "items": { "type": "string", "minLength": 1, "maxLength": 60 }
                    }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "review_read_source",
            "description": "仅审查卡可用：读取锁定基线到该提交的文本改动。参数 head_sha 与卡一致。",
            "inputSchema": {
                "type": "object",
                "required": ["head_sha"],
                "properties": { "head_sha": { "type": "string", "maxLength": 64 } },
                "additionalProperties": false
            }
        },
        {
            "name": "submit_evidence",
            "description": "做活交说明后开始验收。审查另填锁定的 head_sha 与 reproduction，并在说明里写清反例及观察。",
            "inputSchema": {
                "type": "object",
                "required": ["summary"],
                "properties": {
                    "summary": { "type": "string", "minLength": 1, "maxLength": 2000 },
                    "head_sha": { "type": "string", "maxLength": 64 },
                    "reproduction": { "type": "string", "enum": ["reproduced", "not_reproduced", "blocked"] }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "card_create",
            "description": "请别人帮忙，或拆出一张新卡。只写目标和给谁；机主点头后才出，档位和合并权限只有人能定。",
            "inputSchema": {
                "type": "object",
                "required": ["goal"],
                "properties": {
                    "goal": { "type": "string", "minLength": 1, "maxLength": 200 },
                    "to": { "type": "string", "maxLength": 80, "description": "成员 ID；不写就是给机主自己" }
                },
                "additionalProperties": false
            }
        }
    ])
}

async fn call_tool(params: &Value, client: &reqwest::Client, cwd: Option<&Path>) -> Value {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return tool_error("缺工具名");
    };
    if !TOOLS.contains(&name) {
        return tool_error("没有这个工具");
    }
    let arguments = params
        .get("arguments")
        .filter(|value| !value.is_null())
        .cloned()
        .unwrap_or_else(|| json!({}));
    let dir = sandbox_dir(params.get("_meta"))
        .or_else(|| cwd.map(Path::to_path_buf))
        .or_else(|| std::env::current_dir().ok());
    let Some((root, card)) = dir.as_deref().and_then(locate) else {
        return tool_error(NOT_A_CARD);
    };
    match forward(client, &card, &root, name, arguments).await {
        Ok(result) => tool_ok(result),
        Err(error) => tool_error(&error),
    }
}

fn locate(dir: &Path) -> Option<(PathBuf, CardFile)> {
    let root = worktree_root(dir)?;
    let card = read_card_file(&root)?;
    Some((root, card))
}

/// Codex 在每次调用的 `_meta` 里带的会话目录：`file://` 地址，旧版也可能是绝对路径。
pub fn sandbox_dir(meta: Option<&Value>) -> Option<PathBuf> {
    let meta = meta?;
    let cwd = SANDBOX_KEYS
        .iter()
        .find_map(|key| meta.get(*key)?.get("sandboxCwd")?.as_str())?;
    let path = if cwd.starts_with("file:") {
        let url = reqwest::Url::parse(cwd).ok()?;
        if url.has_host() {
            return None;
        }
        url.to_file_path().ok()?
    } else {
        PathBuf::from(cwd)
    };
    path.is_absolute().then_some(path)
}

async fn forward(
    client: &reqwest::Client,
    card: &CardFile,
    root: &Path,
    tool: &str,
    arguments: Value,
) -> Result<Value, String> {
    let body = Call {
        work_id: card.work_id.clone(),
        worktree: root.to_path_buf(),
        tool: tool.into(),
        arguments,
    };
    let response = client
        .post(format!("http://{}{ROUTE}", card.address))
        .bearer_auth(&card.token)
        .json(&body)
        .send()
        .await
        .map_err(|_| NO_BRIDGE.to_owned())?;
    let reply: Value = response
        .json()
        .await
        .map_err(|_| "舰桥的回答看不懂".to_owned())?;
    if reply.get("ok").and_then(Value::as_bool) == Some(true) {
        return Ok(reply.get("result").cloned().unwrap_or_else(|| json!({})));
    }
    Err(reply
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or("舰桥没接这次调用")
        .chars()
        .take(500)
        .collect())
}

fn tool_ok(result: Value) -> Value {
    let text = result
        .get("text")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| result.to_string());
    json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": result,
        "isError": false,
    })
}

fn tool_error(message: &str) -> Value {
    json!({
        "content": [{ "type": "text", "text": message }],
        "isError": true,
    })
}

// ---------- 装进 Codex ----------

/// Codex 起小程序用的命令：就是舰桥主程序自己，带 `--card-tools`。
pub fn shim() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .filter(|path| path.is_absolute() && path.to_str().is_some())
}

/// 你自己在终端里装的那条命令。
pub fn install_command(exe: &Path) -> String {
    format!(
        "codex mcp add {SERVER} -- \"{}\" {SHIM_FLAG}",
        exe.display()
    )
}

/// 「舰桥的工具」这一项：Codex 的设置里有没有一条指向这个舰桥的 bridge。
pub async fn codex_item(exe: &Path) -> SetupItem {
    match codex(&["mcp", "get", SERVER, "--json"]).await {
        Err(_) => tools_item(
            false,
            false,
            format!(
                "没找到 codex 命令。装好 Codex 后在终端运行：{}",
                install_command(exe)
            ),
        ),
        Ok((false, _)) => tools_item(false, true, "还没装进 Codex".into()),
        Ok((true, out)) => match registered(&out, exe) {
            Some(true) => tools_item(true, false, "装好了：Codex 新开的会话里能用".into()),
            Some(false) => tools_item(
                false,
                true,
                "Codex 里的 bridge 指向别处，装一次就换成这个舰桥".into(),
            ),
            None => tools_item(
                false,
                true,
                "Codex 里的 bridge 读不懂，装一次就换成这个舰桥".into(),
            ),
        },
    }
}

/// 你点了「装进 Codex」：用 Codex 自己的命令写进它的设置，同名那条会被换掉。
pub async fn codex_install(exe: &Path) -> Result<SetupItem, String> {
    let program = exe.to_str().ok_or("舰桥程序的路径编码无效")?;
    let (ok, _) = codex(&["mcp", "add", SERVER, "--", program, SHIM_FLAG])
        .await
        .map_err(|_| format!("没找到 codex 命令。在终端运行：{}", install_command(exe)))?;
    if !ok {
        return Err("Codex 没收下这条设置，去终端里看看".into());
    }
    Ok(codex_item(exe).await)
}

fn tools_item(ok: bool, fix: bool, text: String) -> SetupItem {
    SetupItem {
        key: "tools".into(),
        ok,
        text,
        fix,
    }
}

/// `codex mcp get bridge --json` 的回答里，命令是不是这个舰桥。
fn registered(out: &[u8], exe: &Path) -> Option<bool> {
    let text = String::from_utf8_lossy(out);
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    if start > end {
        return None;
    }
    let json = &text[start..=end];
    let value: Value = serde_json::from_str(json).ok()?;
    let transport = value.get("transport")?;
    let command = transport.get("command")?.as_str()?;
    let args: Vec<&str> = transport
        .get("args")?
        .as_array()?
        .iter()
        .map(Value::as_str)
        .collect::<Option<_>>()?;
    let enabled = value
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    Some(enabled && Path::new(command) == exe && args == [SHIM_FLAG])
}

/// 跑 codex：先按舰桥自己的 PATH，起不来再借登录 shell 找（从桌面打开时 PATH 常常不全）。
async fn codex(args: &[&str]) -> Result<(bool, Vec<u8>), String> {
    let timeout = Duration::from_secs(30);
    if let Ok((status, out)) = capture(Command::new("codex").args(args), timeout, 256 * 1024).await
        && status.code() != Some(127)
    {
        return Ok((status.success(), out));
    }
    if !cfg!(unix) {
        return Err("没找到 codex".into());
    }
    let shell = std::env::var_os("SHELL")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| PathBuf::from("/bin/sh"));
    let (status, out) = capture(
        Command::new(shell)
            .arg("-lc")
            .arg("command -v codex >/dev/null 2>&1 || exit 127; exec codex \"$@\"")
            .arg("codex")
            .args(args),
        timeout,
        256 * 1024,
    )
    .await?;
    if status.code() == Some(127) {
        return Err("没找到 codex".into());
    }
    Ok((status.success(), out))
}
