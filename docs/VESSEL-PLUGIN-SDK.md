# 舰艇自研常驻插件开发与审批部署指南（Vessel Plugin SDK）

本文档说明如何为舰艇（Bridge Vessel）编写、审批并常驻运行自研 Rust 外部插件。所有插件均以**审批制回环子进程**运行，不与主内核共享内存，不开放公网监听，也不需要向主仓库引入任何额外依赖。

---

## 1. 安全模型与核心边界

- **审批后才可运行**：提交插件仅在数据库登记 `pending` 记录，绝不会自动拉起进程；只有舰艇管理员（`owner`）核验二进制 SHA-256 后才能审批并启动（全舰艇插件总数上限 `64`）。
- **双重 SHA-256 校验与私密执行副本**：管理员审批时校验一次磁盘文件，**每次启动和崩溃重启子进程前再次校验**；Unix 下逐级使用 `O_NOFOLLOW | O_DIRECTORY` 校验 `<state>/plugins` 至目标文件整条链均为同属主（`uid == geteuid()`）且无组/其他写权限（`(mode & 0o022) == 0`），要求普通单链接文件（`nlink == 1`）、体积不超过 `128 MiB`，并边流式校验 SHA-256 边原子写入宿主独占 `0700` 执行副本 `<state>/plugin-exec/<id>/<gen>.bin` 再 `spawn`，消除校验到启动的 TOCTOU 窗口。
- **最小环境隔离**：宿主使用 `env_clear()` 启动插件，只注入白名单环境变量，不继承宿主凭证或全局代理变量。
- **只监听回环地址**：插件只允许监听 `127.0.0.1:$BRIDGE_PLUGIN_PORT`，宿主通过固定回环反代转发请求，消除 SSRF 风险。
- **前端零 HTML 注入**：项目舱「组件与插件」页拉取 `/api/vessel/ext/{id}/` 时一律以 `textContent` 纯文本展示 JSON 或文本摘要，不解析、不执行任何 HTML 或脚本。

---

## 2. 目录与清单约定

### 2.1 磁盘路径

插件二进制必须放置在舰艇状态目录下的固定位置，且 Unix 下从 `<state>/plugins` 到二进制文件整条路径必须为舰艇进程同属主（`uid == geteuid()`）且无组/其他写权限（建议统一 `0700`）；运行时可写数据位于独立的 `0700` 专属目录，实际执行走宿主独占的 `0700` 私有执行副本目录：

```text
<state>/
├── plugins/                    # 0700，同属主、禁止组/其他写权限
│   └── <plugin-id>/            # 0700
│       └── <entrypoint>        # 例如 bin/demo-plugin（0700，相对路径、非符号链接）
├── plugin-exec/
│   └── <plugin-id>/            # 宿主独占私有执行副本（0700），每次校验 SHA-256 后写入并 spawn
└── plugin-data/
    └── <plugin-id>/            # 宿主自动创建（0700），通过 BRIDGE_PLUGIN_STATE_DIR 传入
```

### 2.2 字段与保留名规范

| 字段 | 约束 |
|---|---|
| `id` | 匹配 `^[a-z][a-z0-9_-]{1,39}$`，且**禁止**与内置组件/路径重名：`weekly`、`daily`、`radar`、`chat`、`knowledge`、`cards`、`core`、`pod`、`files` |
| `name` | 1–80 字，不含控制字符 |
| `version` | 1–40 位字母数字与 `. _ + -`（例如 `0.1.0`） |
| `description` | 0–500 字，允许普通文字与换行 `\n`，禁止其它控制字符 |
| `entrypoint` | 相对 `<state>/plugins/<id>/` 的路径，禁止绝对路径、`..`、反斜杠、空段及敏感文件名 |
| `sha256` | 二进制文件全文的 64 位小写十六进制 SHA-256 |
| `projects` | 允许该插件访问或派发子任务的公开项目 ID 列表；**非管理员（`owner`）提交时须至少指定 1 个本人具备写权限的项目**（仅管理员可留空） |
| `resident` | `true` 表示常驻插件（舰艇启动时自动重验 SHA-256 并拉起）；全舰艇已登记插件上限 `64` 个 |

### 2.3 能力白名单（`capabilities`）

| 能力标识 | 含义 |
|---|---|
| `ui_panel` | 允许通过 `GET/POST /api/vessel/ext/{id}/*` 向项目舱暴露只读摘要或受控写接口（`POST` 要求调用成员具备写权限） |
| `project_read` | 标记插件具备授权项目的只读数据消费意图 |
| `dispatch_subtasks` | 宿主在拉起进程时注入 `BRIDGE_PLUGIN_TOKEN`（`bvp_` 前缀），允许向授权项目派发子任务金卡 |
| `weekly_contrib` | 标记插件可配合项目周报流程提供数据贡献 |

---

## 3. 进程协议与看护机制

### 3.1 宿主注入的环境变量

| 变量名 | 说明 |
|---|---|
| `BRIDGE_PLUGIN_ID` | 当前插件 ID |
| `BRIDGE_PLUGIN_PORT` | 宿主分配的 `127.0.0.1` 空闲 TCP 端口 |
| `BRIDGE_VESSEL_URL` | 舰艇本机监听入口 URL（`bind` 为 `0.0.0.0`/`::`/`127.0.0.1` 时为 `http://127.0.0.1:<port>`；绑定具体局域网或 Tailscale IP 时为 `http://<bind-ip>:<port>`） |
| `BRIDGE_PLUGIN_TOKEN` | 运行时临时令牌（`bvp_` 前缀），**仅当具备 `dispatch_subtasks` 能力时注入**；撤销或重启后失效 |
| `BRIDGE_PLUGIN_STATE_DIR` | 插件专属持久化目录（`<state>/plugin-data/<id>`，权限 `0700`） |
| `BRIDGE_PLUGIN_PROJECTS` | 逗号分隔的已授权项目 ID 列表 |
| `PATH` | 固定为 `/usr/bin:/bin` |

### 3.2 `/health` 健康检查与熔断

- 插件启动后必须在 `127.0.0.1:$BRIDGE_PLUGIN_PORT` 监听 HTTP，并在 `GET /health` 返回 `200 OK`（建议响应体 `{"ok":true}`）。
- 异常退出时宿主按指数退避自动拉起：`1s → 2s → 4s → 8s → 16s`，且**每次重启前都会重新核验磁盘二进制 SHA-256**。
- 若 60 秒内连续速崩达到 5 次，看护器自动熔断并将插件状态置为 `crashed`，记录 `last_error`；管理员修复并重新核验后可手动重启。
- 舰艇优雅退出时，看护器统一向所有子进程发送终止信号并清理进程。

### 3.3 `/api/vessel/ext/{id}/*` 反向代理协议

仅当插件状态为 `running` 且包含 `ui_panel` 能力时，宿主才放行 `/api/vessel/ext/{id}/*`：

- **目标写死回环**：仅转发至 `http://127.0.0.1:<assigned_port>/<rest>`。
- **请求限制与项目范围**：请求体上限 `128 KB`，单次代理超时 `15s`；`POST /api/vessel/ext/{id}/*` 强制要求成员具备写权限（`handback`/`merge`/`owner`）；未绑定项目（`projects` 为空）的插件禁止携带 `?project=` 查询参数，且仅管理员或具备至少 1 个授权项目的成员可访问。
- **请求头过滤与注入**：自动剥离 `Cookie` 与 `Authorization`，注入以下可信身份头：
  - `X-Bridge-Member`：当前已登录成员 ID
  - `X-Bridge-Project`：当前关联项目 ID（如有）
  - `X-Bridge-Role`：当前成员角色
- **响应安全头**：宿主统一附加 `X-Content-Type-Options: nosniff`、`Cache-Control: no-store` 与严格 `Content-Security-Policy: default-src 'none'; sandbox; frame-ancestors 'none'`。
- **面板根路径建议**：插件应在 `GET /` 返回结构化 `application/json`（或 `text/plain`）摘要，供项目舱「组件与插件」页以纯文本安全展示。

---

## 4. SHA-256 审批与常驻部署流程

1. **构建发布版二进制**：

   ```bash
   cargo build --release
   ```

2. **计算 SHA-256、拷入插件目录并锁紧权限（Unix 必须同属主且无组/其他写权限，默认 `umask 0002` 下若不 `chmod 0700` 审批与启动会回 `403`）**：

   ```bash
   mkdir -p "<state>/plugins/demo-metrics/bin"
   cp target/release/demo-metrics "<state>/plugins/demo-metrics/bin/demo-metrics"
   chmod 0700 "<state>/plugins" "<state>/plugins/demo-metrics" "<state>/plugins/demo-metrics/bin" "<state>/plugins/demo-metrics/bin/demo-metrics"
   sha256sum "<state>/plugins/demo-metrics/bin/demo-metrics"
   ```

3. **提交审批单（状态进入 `pending`，不会启动）**：
   在项目舱第 6 个页签「组件与插件」点「提交自研插件」，或直接调用：

   ```http
   POST /api/vessel/plugins/submit
   X-Bridge: 1
   Content-Type: application/json

   {
     "id": "demo-metrics",
     "name": "构建指标面板",
     "version": "0.1.0",
     "description": "汇总公开构建耗时并支持按需派发回归子任务",
     "entrypoint": "bin/demo-metrics",
     "sha256": "<64位小写SHA-256>",
     "capabilities": ["ui_panel", "dispatch_subtasks"],
     "projects": ["alpha"],
     "resident": true
   }
   ```

4. **管理员核对 SHA-256 并审批启动**：
   管理员在「组件与插件」页核对提交的 SHA-256 与磁盘产物一致后点击「审批并核验」，或调用：

   ```http
   POST /api/vessel/plugins/demo-metrics/approve
   X-Bridge: 1
   Content-Type: application/json

   {
     "sha256": "<64位小写SHA-256>",
     "start_now": true
   }
   ```

5. **日常运维与紧急撤销**：
   - 停止：`POST /api/vessel/plugins/{id}/stop`
   - 启动：`POST /api/vessel/plugins/{id}/start`（重验 SHA-256）
   - 驳回：`POST /api/vessel/plugins/{id}/reject`
   - **永久撤销**：`POST /api/vessel/plugins/{id}/revoke` —— 立即终止子进程、吊销内存态 `bvp_` 运行时令牌并写入 `revoked`，后续宿主重启绝不再拉起。

---

## 5. 使用 `bvp_` 运行时令牌派发子任务

拥有 `dispatch_subtasks` 能力的运行中插件，可通过环境变量读取宿主颁发的 `BRIDGE_PLUGIN_TOKEN`（`bvp_` 前缀），向 `$BRIDGE_VESSEL_URL` 发起子任务派发请求，在授权项目中创建标准协作任务与帮忙金卡。

> **注意**：使用 `bvp_` 令牌派发时**必须显式指定 `to_member`**，且 **`to_member` 不能是审批管理员本人（`to_member != approved_by`），否则返回 `400`**；派发出的任务**强制走标准档审查**（由审批管理员担任审查人，绝不退化为免审轻档）。

```http
POST /api/vessel/plugins/<plugin-id>/dispatch
Authorization: Bearer <BRIDGE_PLUGIN_TOKEN>
X-Bridge: 1
Content-Type: application/json

{
  "project": "alpha",
  "goal": "复核最新回归测试失败原因",
  "to_member": "alice",
  "prompt": "检查最近一次构建日志中的失败用例并补充最小复现。",
  "command": ["cargo", "test", "--offline"],
  "request_id": "demo-metrics-2026w49-01"
}
```

成功返回 `201 Created` 示例：

```json
{
  "ok": true,
  "work_id": "wk-20261205-0900-a1b2",
  "dispatch": {
    "id": "plgdisp-20261205-a1b2c3d4e5f6",
    "plugin_id": "demo-metrics",
    "project_id": "alpha",
    "work_id": "wk-20261205-0900-a1b2",
    "goal": "复核最新回归测试失败原因",
    "to_member": "alice",
    "dispatched_by": "owner",
    "created_at": 1796432400
  },
  "card": {
    "work_id": "wk-20261205-0900-a1b2",
    "status": "offered"
  }
}
```

其中 `dispatch.dispatched_by` 为审批该插件的管理员（`bvp_` 令牌调用时）或直接触发派发的已登录成员 ID（成员页面调用时）。

派发前宿主强制执行五道门禁：
1. `Cards` 内置组件必须处于开启状态（关闭时回 `404`）；
2. `bvp_` 令牌仅接受来自回环或舰艇本机监听地址的请求，须显式填写 `to_member` 且禁止派发给审批管理员本人（`to_member != approved_by`，否则回 `400`），且原审批管理员仍处于活跃状态并在目标项目具有写权限；
3. `project` 必须在插件获批的 `projects` 清单内，且目标成员具备写权限；
4. `goal`、`prompt`、`command` 必须通过隐私与跨项目标签校验（命中私密词即刻拒私并记入隔离主体 `plugin:<id>` 审计，不留孤儿任务、不投毒管理员账户）；
5. 走统一门卫审计（`Surface::Pod`, action `plugin_dispatch`）并在 `vessel_plugin_dispatches` 留痕；`bvp_` 派发强制要求标准档审查，不可降级为轻档免审。

---

## 6. 最小零依赖 Rust 常驻插件示例

下面示例仅使用 Rust 标准库（0 第三方 crate），实现 `/health` 探针、支持查询参数的 `/` JSON 摘要面板，以及兼容 `127.0.0.1` 与局域网/Tailscale 绑定地址的 `BRIDGE_PLUGIN_TOKEN` 子任务派发调用。

```rust
use std::env;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

fn main() -> std::io::Result<()> {
    let plugin_id = env::var("BRIDGE_PLUGIN_ID").unwrap_or_else(|_| "demo-metrics".into());
    let port = env::var("BRIDGE_PLUGIN_PORT").unwrap_or_else(|_| "18080".into());
    let projects = env::var("BRIDGE_PLUGIN_PROJECTS").unwrap_or_default();
    let addr = format!("127.0.0.1:{port}");
    let listener = TcpListener::bind(&addr)?;

    for stream in listener.incoming() {
        let Ok(mut conn) = stream else { continue };
        let mut buf = [0u8; 4096];
        let n = conn.read(&mut buf).unwrap_or(0);
        let req = String::from_utf8_lossy(&buf[..n]);
        let first_line = req.lines().next().unwrap_or("");
        let mut parts = first_line.split_whitespace();
        let method = parts.next().unwrap_or("GET");
        let raw_target = parts.next().unwrap_or("/");
        let path = raw_target.split('?').next().unwrap_or("/");

        let (status, body) = match (method, path) {
            ("GET", "/health") => ("200 OK", r#"{"ok":true}"#.to_string()),
            ("GET", "/") => (
                "200 OK",
                format!(
                    r#"{{"plugin":"{}","status":"healthy","projects":"{}"}}"#,
                    json_escape(&plugin_id),
                    json_escape(&projects),
                ),
            ),
            _ => ("404 Not Found", r#"{"ok":false,"error":"not_found"}"#.to_string()),
        };

        let resp = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = conn.write_all(resp.as_bytes());
    }
    Ok(())
}

/// 示例：使用宿主注入的 BRIDGE_PLUGIN_TOKEN（bvp_ 前缀）向舰艇派发子任务。
/// 兼容 BRIDGE_VESSEL_URL 指向 127.0.0.1 或宿主绑定的局域网 / Tailscale 地址。
#[allow(dead_code)]
fn dispatch_subtask(
    project: &str,
    to_member: &str,
    goal: &str,
    request_id: &str,
) -> std::io::Result<String> {
    let vessel_url = env::var("BRIDGE_VESSEL_URL").expect("missing BRIDGE_VESSEL_URL");
    let plugin_id = env::var("BRIDGE_PLUGIN_ID").expect("missing BRIDGE_PLUGIN_ID");
    let token = env::var("BRIDGE_PLUGIN_TOKEN").expect("missing BRIDGE_PLUGIN_TOKEN");

    let authority = vessel_url
        .trim()
        .strip_prefix("http://")
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "unsupported scheme"))?
        .split('/')
        .next()
        .unwrap_or("");
    if authority.is_empty() || authority.contains('@') || authority.chars().any(char::is_whitespace) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid BRIDGE_VESSEL_URL authority",
        ));
    }

    let payload = format!(
        r#"{{"project":"{}","to_member":"{}","goal":"{}","request_id":"{}"}}"#,
        json_escape(project),
        json_escape(to_member),
        json_escape(goal),
        json_escape(request_id),
    );
    let http_req = format!(
        "POST /api/vessel/plugins/{plugin_id}/dispatch HTTP/1.1\r\n\
         Host: {authority}\r\n\
         Authorization: Bearer {token}\r\n\
         X-Bridge: 1\r\n\
         Content-Type: application/json\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n\
         {payload}",
        payload.len()
    );

    let mut stream = TcpStream::connect(authority)?;
    stream.write_all(http_req.as_bytes())?;
    let mut reply = String::new();
    stream.read_to_string(&mut reply)?;
    Ok(reply)
}

fn json_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {}
            c => out.push(c),
        }
    }
    out
}
```
