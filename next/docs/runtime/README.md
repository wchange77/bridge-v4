# Crush 本机运行核心 1.0.0

本机运行核心负责原生程序发现、能力检查、会话占用、审批和执行回执。它可以脱离桌面运行。舰桥继续显示对话、历史和插件界面。舰艇继续负责设备身份和共享授权。IM、手机、云端、文件传输和整屏控制各自沿用原有权限。本服务只接受本机请求，不监听 TCP 端口。

如需跨设备协作，请选用另发的 `crush-vessel-1.0.0.zip`，按其中的 `VESSEL.md` 启动接收端。它包含同一套运行核心，按明确授权主动向舰艇领取任务。常规运行包不需要设备绑定。

跨端对话另选 `crush-messages-1.0.0.zip`，按其中的 `MESSAGES.md` 逐项启用。常规运行包不包含消息网关。

远程终端与整屏另选 `crush-control-1.0.0.zip`。两端需使用独立公开系统用户，并按 `CONTROL.md` 分别确认本次连接。常规运行包、协作执行和消息网关都不会启动远控。

工程协作另选 `crush-workflow-1.0.0.zip`。按 `WORKFLOW.md` 选择独立的公开 Git 仓库和本机原生引擎。可选 `crush-orca-1.0.0.zip` 内含同版工作流和外部审查适配器。两个包任选其一，普通聊天无需启动调度服务。

## 启动

解压 `crush-runtime-1.0.0.zip`，在解压目录中运行。需要 Node.js 22.13 以上和所选引擎的原生程序。包中不含第三方 CLI、账号或会话。先比对可信来源给出的 ZIP 摘要。解压后的 `SHA256SUMS` 覆盖除清单自身外的全部文件。

```sh
node runtime.cjs --help
node runtime.cjs stdio --workspace "/absolute/path/to/project" --enable codex --enable gemini
```

在 Windows 上使用本机的绝对路径，例如 `node runtime.cjs stdio --workspace "D:\Projects\Demo" --enable codex`。服务使用当前系统用户。只启用明确指定的适配器，按需检查文件摘要并加载。不要从共享写入目录启动。原生程序仍使用本机权限和自己的授权，运行核心没有提供操作系统级隔离。

- `stdio` 支持 Linux、macOS 和 Windows。请求写入标准输入，回执及事件从标准输出读取，诊断走标准错误。输入结束后等待已接受的请求结束，再释放会话。交互审批期间保持输入打开。
- Linux 和 macOS 还可运行 `node runtime.cjs serve --workspace "/absolute/path/to/project" --enable codex`。记录启动输出的 `endpoint` 值，在同一系统用户下执行 `node runtime.cjs attach ENDPOINT`。前台服务允许一名控制端连接。控制端退出后服务保留会话，任务可继续。服务退出后需重新启动、查询回执并显式恢复。
- `--private` 只允许 `stdio`，禁止跨引擎交接。Mac 上启用 DeepSeek 必须加此选项。私有课题仍需独立的系统用户或桌面。运行核心无法遮挡操作系统的整屏共享。
- 仅在允许 Codex 原生工作区写入时加 `--allow-write`。还要逐轮指定 `write: true`。下一轮缺省恢复只读。其他引擎不能用这个字段提权，已有原生工具的权限由对应引擎管理。

## 先看能力，再选择会话

每行一个 UTF-8 JSON-RPC 2.0 对象。以换行符分隔，输入每行至多 1 MiB。客户端为并行请求分配不同的 `id`，用返回的 `id` 匹配结果，事件可以穿插。每个连接最多 48 个未决请求，最多同时持有或打开 24 个会话。

只查看本进程的目录和状态，不启动任何原生引擎。

```jsonl
{"jsonrpc":"2.0","id":1,"method":"runtime/list","params":{}}
{"jsonrpc":"2.0","id":2,"method":"runtime/status","params":{}}
{"jsonrpc":"2.0","id":3,"method":"runtime/plugins","params":{}}
```

`runtime/plugins` 返回每个适配器的运行状态与标准化声明，包括启动方式、支持平台、声明权限、展示入口和空闲释放策略。查询不读取用户配置、不启动子进程，也不会启用 Pi。声明只描述能力，实际调用仍受启动白名单、工作区和本机授权限制。

选择 `source` 后再检查登录、模型目录和恢复方法。程序存在、协议可用、账号已登录、模型能回复是四件事。`auth` 为 `required` 时回到对应原生程序登录。`unconfirmed` 表示授权证据不足。目录为空时不要代填模型，能力未确认时不要自动切换引擎。

```jsonl
{"jsonrpc":"2.0","id":4,"method":"adapter/inspect","params":{"source":"codex"}}
{"jsonrpc":"2.0","id":5,"method":"session/list","params":{"source":"codex","limit":20}}
```

| source | 调用方式 | 配置与能力边界 |
|---|---|---|
| `codex` | Codex App Server | `CODEX_HOME`。检查原生登录、模型和 `thread/resume`。允许按轮选择已发现的模型和文件权限。 |
| `claude` | Claude Code CLI | `CLAUDE_CONFIG_DIR`。确认官方命令支持受限参数和登录状态。纯文本输入经 stdin 传递，关闭工具和斜杠命令，首次使用 `--session-id`，后续使用 `--resume`。桌面保留原 SDK 及终端入口。 |
| `gemini` | Gemini CLI 原生 ACP | `GEMINI_CLI_HOME`。仅依据 CLI 实际声明的 `session/resume` 或 `session/load` 恢复。网页和桌面登录分开识别。 |
| `antigravity` | Antigravity 原生 ACP | `ANTIGRAVITY_HOME`。按安装版本和实际协商结果显示可用操作。 |
| `deepseek` | DeepSeek Harness 原生 ACP | `DSH_HOME`。桌面、命令行和 API 配置分别核对。 |
| `zcode` | ZCode CLI 的 `app-server` | 独立服务的文本适配器。仅连接当前用户的本机命令。核对 [ZCode Protocol](https://github.com/zai-org/ZCode/blob/main/packages/shared/src/zcode-protocol/index.ts) 的工作区、会话、修订号和终态。使用 `ZCODE_DATA_BASE_DIR` 下的 `.zcode`，显式 `ZCODE_HOME` 必须与该目录一致。 |
| `pi` | 可选插件 | 只在目录中标识。通过舰桥工具台独立安装、启用、停用和卸载。本服务不会启动 Pi 或将失败请求转给 Pi。 |

显式指定的配置目录必须存在并属于当前用户。每个引擎只接收对应的配置目录。不会遍历其他账号或导入历史。`session/list` 只返回当前设备、配置、工作区及私有范围匹配的本地绑定。按会话键递增排列，下一页在 `before` 传入上一页最后一个 `key`，每页默认 100，最多 200。

同一台设备可以为同一个引擎分别启动使用不同配置目录的运行服务。每个服务使用独立的请求编号。即便两边返回相同的原生会话编号，回执、审批和恢复也要匹配原配置。桌面入口或运行服务发现已绑定的目录消失、被替换或改指向时，会拒绝继续使用原会话。首次运行可以创建默认目录，目录内正常更新文件不影响绑定。

运行期间只核对目录身份，不读取凭证。更换账号或迁移配置前先停止新请求并核实在途结果。恢复原目录或明确选定新配置后，重新启动对应入口并检查原生登录状态。重启时会重新建立目录绑定，目录未变时无法仅凭路径判断原生账号是否改变。

ZCode 采用限制工具的计划模式。对实测的 CLI 0.18.0 单独处理计划状态与基础权限分离的情况。只有完成受限偏好握手、明确请求计划模式并确认修订号推进，才接受该版本返回的基础 `build` 状态。工具白名单不含可调用工具，关闭额外目录、后台代理、应用控制、记忆和自动答复。未支持的交互和工具调用终止该轮。握手不能证明已登录。没有可用模型时仍可能在实际发送后失败。

## 请求和回执

`requestId` 是业务操作编号，独立于 RPC 的 `id`。建议使用随机 UUID，长度上限 128，首字符为字母或数字，后续还可用点、下划线和连字符。记录编号后再派发。相同编号和内容只返回原回执，跨引擎、跨项目或改变内容时拒绝复用。收到 `duplicate` 也需要查看 `status`，历史回执不会重新打开已关闭的会话。

下表按典型调用顺序排列。参数栏为 `params` 中的字段。创建会话不会替用户发送首条消息。只有显式发送或确认交接才向引擎提交内容，这一步可能使用服务商额度。

| 方法 | 参数 | 行为 |
|---|---|---|
| `session/create` | `source, requestId` | 返回当前服务持有的 `key`。请保存此键，勿用标题匹配。 |
| `session/resume` | `source, key, requestId` | 从本地绑定恢复，复核原配置与原生会话身份，不向其他引擎传送历史。 |
| `turn/send` | `source, key, requestId, text`，可选 `model, write` | 发送非空文本，至多 256 KiB。等待原生终态，同时处理事件和审批。 |
| `turn/interrupt` | `key, turn` | `turn` 为发送时的 `requestId`。`interrupting` 只表示请求已提出，最终状态看原回执。 |
| `operation/get` | `source, requestId` | 查询原操作，即使适配器已在本服务中停用或移除。 |
| `session/close` | `key` | 释放空闲会话，不删除原始记录。 |
| `adapter/disable`、`adapter/enable` | `source` | 停用后拒绝新任务，原轮次结束后释放。只能重新启用启动时已授权的适配器。 |
| `adapter/remove` | `source` | 从本进程移除，保留配置和回执。不执行系统卸载。 |

`firstMessagePending` 表示 Claude 预留了首条消息的 UUID，或 ZCode 0.18.0 返回了尚未发出首条消息的草稿 ID。重开草稿沿用同一标识。首次派发前将预留编号标记为已用，派发后只能按原生会话恢复。原生程序拒绝原标识时停止，不创建替代线程。

### 不确定结果的处理

1. 发生断网、进程异常或连接中断时，保留原操作编号。重连后调用 `operation/get`。若尚在 `pending`，继续查同一编号。
2. `done`、`cancelled`、`rejected` 分别表示收到有效结束、确认取消、操作被拒绝。`unknown` 表示无法确定结果，不能自动重发。若新建时尚未返回会话键，先到原生程序核对，无键回执不能用于解锁其他会话。
3. 对有键的 `unknown` 记录，先看原生历史和工作区实际变化。用 `session/list` 获取当前的 `updated` 修订号，确认占用已释放。提交 `session/review`，传入 `source, key, updated, confirmed: true`。过期确认会被拒绝。
4. `reviewed` 只表明已核对。下一步用新操作编号显式恢复。需要新指令时再单独输入。核对本身不会发送原指令。

## 事件、审批和交接

`runtime/event` 的消息事件含 `key, turn, text, sequence`。同一服务内重新连接可用 `runtime/events` 传入 `after` 查询此序号之后的事件。缓存上限为 256 条或 1 MiB，超出任一上限淘汰最早事件。遇到 `gap: true` 要重新核对原生结果。服务重启会清空缓存和序号。查看历史正文仍需原生程序或明确选择的桌面归档。

- 收到 `type: approval` 时展示动作、标题、会话和轮次。只有当前控制端可调用 `approval/decide`，传入原事件的 `key, turn, token` 和布尔值 `allow`。仅支持 Codex 可写轮次中明确的一次性操作。票据单次有效，90 秒过期。断开、取消、停用、信息不完整时拒绝。审批不进入回放缓存。
- 本机宿主登记更新时，原任务仍可在原版本中完成一次性审批。新任务等更新完成后再发起。若停用或移除适配器，已有审批撤回，随后到达的审批直接拒绝。原任务的最终结果以原生回执为准。
- 交接时先展示用户选中的文字，调用 `handoff/prepare`，传入不同引擎的两个活动会话键 `from, to` 与 `text`，至多 64 KiB。核对目标及内容后调用 `handoff/confirm`，传入 `token, hash, confirmed: true, requestId`。也可调用 `handoff/cancel`，只传 `token`。提案保留 90 秒，确认一次或连接断开即失效。确认后丢失回执时，用目标引擎和原操作编号查询 `operation/get`。私有会话禁止交接。

## 恢复尚未发送的交接

运行服务可在本机登记交接草稿。客户端只把选区放在当前用户、设备和项目下的私有草稿区。运行服务只保存摘要和已有会话绑定，无法还原正文。此接口不提供跨设备同步或后台补发。

1. 调用 `handoff/save`，传入 `source`、`target` 两个原生引擎、对应的 `from`、`to` 会话键、`text` 选区和稳定的 `requestId`。两个会话须已登记在同一公开工作区。每个目标会话最多保留 32 条有效草稿。同一编号与内容重复保存不会延长 24 小时的有效期。
2. 重新连接后先用 `operation/get` 查原编号，`source` 填目标引擎。仅当状态仍是 `draft`，且两个原生会话都已恢复、空闲并有权交接时，才用原来六个字段调用 `handoff/restore`。服务重新核对双方身份、项目和文本，返回一次性确认信息。有效期最多 90 秒，且不能超过草稿有效期。
3. 展示来源、目标和完整选区。本人确认后调用 `handoff/confirm`，传回原编号、`token`、`hash` 与 `confirmed: true`。丢失响应时继续查原编号。已过期、被取消或结果不明的交接均不得自动改号重试。
4. `handoff/cancel` 只撤回本次确认。要放弃草稿，请另用目标引擎作为 `source` 和原 `requestId` 调用 `handoff/discard`。客户端自行处理本机草稿。

## 本机数据边界

当前用户的 `.crush-runtime/sessions-v1.sqlite` 保存绑定、原生会话标识、状态、修订号、操作摘要和工作树占用信息。不会将请求正文、回复、审批明细、登录响应或完整环境另存到回执。原生 CLI 自身的历史与日志仍由相应程序管理。Unix 上目录要求当前用户独占，权限为 0700，文件为 0600。遇到链接、目录替换或权限异常时停止访问。

舰桥的四个原生 ACP 入口与本服务共享会话占用和未决结果。占用只覆盖接入此核心的进程。独立启动的外部终端不一定参与，使用前仍要检查原生工具状态。执行中、正在打开或结果未核对时，舰桥阻止相关工作树的自动清理。服务不修改用户权限，也不会接管已经打开的第三方进程。
