# 舰艇智力中枢

`vessel-intel` 是独立 Rust crate。用数据盘上的 SQLite 库与 ACL 文件启动，监听默认 `127.0.0.1:18092`。办公网部署由舰艇受控 TLS 入口转发到此端口。桌面主动建立连接，服务端无需回连桌面。

```sh
cargo build --release --locked --offline --manifest-path rust/vessel-intel/Cargo.toml
vessel-intel serve /var/lib/bridge-vessel/state/vessel.db /path/to/acl.json
vessel-intel import /var/lib/bridge-vessel/state/vessel.db /path/to/acl.json /path/to/import.json
```

ACL JSON 用 `projects` 声明明确批准的公开工程。每项必须有 `public_engineering: true`，可列 `repos` 和用于跨项目出站过滤的 `aliases`。`grants` 按成员、项目填 `read` 或 `write`。`tokens` 的项含 `kind`（`member`、`link` 或 `radar`）、完整令牌的十六进制 `sha256`、成员令牌的 `member`，可设 Unix 秒级 `expires_at`。配置只存摘要，随机令牌分别以 `bm_`、`bvl_`、`brf_` 开头。`origins` 是浏览器需通过的完整来源白名单。`private_fingerprints` 只接受已批准的拒绝词 SHA-256 摘要，按小写词或 `owner/repo` 计算。主库、授权和内容导入仅从受控配置进入，服务进程无需接触私有仓名表。

导入清单是 JSON 数组，`kind` 取 `markdown`（`project_id`、项目内 `path`、文件 `from`）、`repository`（`project_id`、批准的 `repo`、只读 `immutable_export`）、`skill`（`id`、`version`、`license`、Markdown `from`）、`radar`（`project_id`、过滤前的雷达数据 `from`）。仓库导入读取导出副本中的 `docs/knowledge/**/*.md`，按仓替换旧索引。雷达导入接收 `pioneers`、`upstream.ubuntu` 和 `ideas`，保留同时有匹配的 `project_id`、`visibility: "public"` 及合规链接的快照行。旧快照须从带可信标签的源重新导入。`VESSEL_BGE_ENDPOINT` 只接受本机 IP 的 `/v1/embeddings`，`VESSEL_BGE_MODEL` 默认 `bge-m3`。端点离线时保留 FTS5，标题树始终可离线查阅。

嵌在舰艇内核里时，知识库跟着项目仓库走：检索、按标题找、读整篇、列文档之前，先看默认分支上 `docs/knowledge` 的树号，变了就按仓库里的 Markdown 重建这个仓库那部分索引（`src/kb/follow.rs`；内核直接读裸仓的 git 对象，不检出，软链接和子模块不读）。`vessel://kb/{project_id}/{path}` 读一篇文档的全部段落，`vessel://kb-docs/{project_id}` 列出文档，权限、隐私过滤和按工作号的审计与其他资源相同。

所有读请求使用 `Authorization: Bearer…`，状态写入另需 `X-Bridge: 1`。`POST /mcp` 使用无会话的 Streamable HTTP，支持 `initialize`、资源列表与读取及只读查询 `search_kb` / `read_kb_tree`。资源 URI 从 `resources/list` 取得。`skills.lock` 中每个版本有 SHA-256，按 `vessel://skills/{project_id}/{id}/{version}` 取正文。8092 演练库的 ECC 目录元数据通过 `vessel://skills/{project_id}/migrated-catalog` 查阅。外置采集器使用单独 `radar` 令牌向 `POST /v1/radar/inbox` 送白名单简报。每个简报的 `source` 与 `id` 合成稳定键。

`GET /v1/projects/{project_id}/link?after=0&wait=25` 长轮询。`GET /v1/projects/{project_id}/link/events` 提供 SSE，可通过 `Last-Event-ID` 续传。桌面按成员与项目保留各自游标，通知只带类型和引用。每个游标能重放附近 1,000 条通知，跨过窗口时重新读取项目和任务快照。Rust 集成可直接挂 `router`，并接入 `AccessPolicy` 复用宿主的身份和 ACL。

## 群聊与本机接单

群聊路径以 `/v1/projects/{project_id}` 开头。

| 路径 | 用法 |
| --- | --- |
| `GET/POST /threads` | 话题列表与创建。提交 `title` 和客户端生成的 `request_id`。 |
| `GET/POST /threads/{id}/messages` | 消息列表与发送。提交 `text` 和 `request_id`。列表可传 `before`。 |
| `POST /threads/{id}/bot` | 针对本人已发送、确实带 `@bot` 的消息提交 `message_id` 和 `provider`（`deepseek` 或 `karpo`）。重复成功请求返回同一条答复。DeepSeek 已派发且结果未知时，同一消息返回 409。 |
| `GET/POST /threads/{id}/artifacts` | ADR 与任务草稿。提交 `message_id`、`kind`（`adr` 或 `task`）和 `title`。 |
| `POST /threads/{id}/help`、`GET /help` | 发起金卡和读取本人收发记录。创建需要 `work_id/repo/branch/goal/prompt/criteria/to_member`，其中 `criteria` 是字符串数组。 |
| `POST /help/{work_id}/accept`、`POST /help/{work_id}/return` | 接单人确认及交回 Proof-of-Work。通过后原话题自动生成一条回帖。 |
| `POST /help/{work_id}/launch` | 接单人用 `bvl_` 领取启动授权，提交 `{"launch_key":"..."}`。键限 1–128 个 ASCII 字母、数字、点、下划线或短横线。同一接单人在 `accepted` 状态用原键重试返回原卡；换键或其他状态返回 409。 |

导入清单的 `context` 项可给对应 `project_id` 增补授权上下文，`from` 指向 JSON `{"repos":[{"repo":"团队/仓库","paths":["src/lib.rs"],"docs":[{"path":"docs/design.md","text":"批准的摘录"}],"commits":[{"sha":"完整提交哈希","subject":"批准的提交说明"}]}]}`。模型还会收到当前项目的知识库匹配片段。DeepSeek 限额与项目显式批准 `allow_deepseek: true` 生效后，服务才向官方域名发送内容。服务启动时设置 `VESSEL_DEEPSEEK_MODEL`，由权限 `0600` 的服务环境文件注入 `DEEPSEEK_API_KEY`，或指定权限 `0600` 的 `VESSEL_DEEPSEEK_ENV_FILE` 由程序读取。独立服务同时设置 `VESSEL_LOCAL_LLM_URL` 与 `VESSEL_LOCAL_LLM_MODEL` 才启用本地模型。HTTP 只接受回环、RFC 1918 或 Tailscale CGNAT 地址，HTTPS 地址也可用。URL 禁止用户名和密码。群聊继续用 `karpo` 选择 System One 接口，显示选中的下一步建议和引用。 [DeepSeek 接口](https://api-docs.deepseek.com/api/create-chat-completion/)

`static/views/pod_chat.js` 的 `mountPodChat(host, options)` 由桌面宿主传入 `projectId`、`memberId` 和受控 `request(path, { method, body, signal })`。宿主在 `onAcceptLocally(card)` 执行前调用 `POST /help/{work_id}/launch`，按 `(project_id, work_id)` 在本机持久保存 `launch_key` 并去重，再使用服务端返回的卡。升级前已发出的无键授权仍视为用过。`collectProof(card)` 返回已由宿主验过的 `base_sha/head_sha/test_exit_code/diff_stat/review/summary`。宿主可接 `ProofVerifier`。独立进程可设置 `VESSEL_PROOF_DIR`，由独立验收方在 `0700` 目录写 `0600` 文件 `<project_id>.<work_id>.json`，包含 `project_id/work_id/repo/branch/to_member/criteria/proof`。交回须与同一任务、同一提交的独立凭据逐项相等。群聊回帖仅展示 `work_id` 和验收状态，卡片双方仍可查阅证明。

`checks/VesselHelp.cfg` 对一张卡枚举接单人、其他成员、可信及无效凭据的状态转换。`VesselHelp_broken.cfg` 把回执移出交回事务，应得到 `ExactlyOneReceipt` 反例。浏览器验收使用 `node checks/pod_chat.mjs <vessel-intel二进制> <playwright/index.mjs>`，会启动随机回环端口实测接单、交回、回帖及手机宽度。
