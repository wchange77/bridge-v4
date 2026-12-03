# Bridge quickstart / 舰桥快速开始

## 5 minutes on one computer / 5 分钟单机体验

1. Install the Bridge desktop package for your OS from [GitHub Releases](https://github.com/wchange77/bridge-v4/releases). Verify the download with `SHA256SUMS` before opening it.

   从 Releases 下载桌面安装包，用 `SHA256SUMS` 核对下载。

2. On launch, Bridge runs **zero-config host auto-discovery** (`host_auto_discover`) to detect local public Git repositories, default branches, verification suites (`cargo` / `npm` / `python`), Orca, Claude Cage, and `agy acp`. Pick a discovered repo in the left rail (or override paths in **本机设置**), open a terminal or create an Orca worktree, press `Ctrl+K` / `⌘K` for the command palette, and try offline risk analysis in the Git Diff panel.

   启动后会自动探测本机公开 Git 仓库、默认分支、验收套件（`cargo` / `npm` / `python`）以及 Orca / Cage / `agy` 状态。在左侧点选自动发现的仓库（或在 **本机设置** 手动指定目录），即可开终端、建 Orca 工作树，用 `Ctrl+K` / `⌘K` 调出命令面板，并在 Git 差异栏试用 **离线静态规则分析**。

3. **Connect local AI tools via loopback MCP (optional) / 接入本机回环 7 工具 MCP（可选）.** Open **本机设置** and copy the per-session MCP JSON (`http://localhost:<port>/mcp` + `Authorization: Bearer <session-secret>`). This exposes 7 loopback-only tools (`desktop_status`, `list_local_repos`, `get_local_diff`, `explain_local_diff`, `run_local_verify`, `list_pending_cards`, `start_orca_worktree`) to your local agent without exposing credentials in the DOM or logs.

   在 **本机设置** 一键复制本机回环 MCP 配置（仅监听本机并附带单次会话随机 Bearer 密钥），即可让本机智能体调用 7 个本地工作台工具（状态、仓库列表、差异读取与分析、本机验收、待办金卡、启动 Orca 工作树）。

4. Use `agy` only if it is already installed locally. If you want the standalone Orca Desktop or Claude Cage apps, install them from their upstream releases. A personal Cage slot started through Bridge also needs the fixed egress setup and a machine-wide lock. [Orca releases](https://github.com/stablyai/orca/releases) · [Claude Cage releases](https://github.com/Lee-xeo/Claude-Cage/releases) · [Personal lock setup](LAN-DEPLOYMENT.md#personal-lock--机级个人订阅锁)

   已安装 `agy` 的设备可以在本机使用它。独立的 Orca 桌面版和 Claude Cage 从各自上游安装。通过舰桥启动 Cage 个人槽位前，还要配置固定出口和机级锁。

## Start a LAN Vessel / 启动局域网舰艇

Download and verify a prebuilt Vessel archive, then run its installer and start `bridge`. If you already use Docker, run `docker compose up --build -d` after setting the LAN address and initial owner. [Prebuilt server](LAN-DEPLOYMENT.md#prebuilt-server--预编译包) · [Docker Compose](LAN-DEPLOYMENT.md#docker-compose--容器部署)

下载并校验预编译包，运行初始化脚本后启动 `bridge`。也可设置局域网地址和初始管理员后用 Docker Compose 启动。

## 10-minute team setup / 10 分钟团队入舰

Both Vessel and Desktop enforce the same origin policy: direct HTTP works on loopback (`127.0.0.1` / `[::1]`), RFC 1918 private LAN IPv4 ranges and Tailscale CGNAT (RFC 6598) with a non-blocking LAN HTTP notice, while public or domain origins require trusted HTTPS. The initialization output includes the `bridge-vessel-join-v1` JSON. Register and seed a Git repository before trying the first gold card. [LAN HTTP and HTTPS setup](LAN-DEPLOYMENT.md#prebuilt-server--预编译包)

舰艇与桌面端采用对称地址策略：回环、RFC 1918 局域网与 Tailscale CGNAT（RFC 6598）支持 HTTP 直连（桌面端给出内网 HTTP 提示），公网或域名入口强制受信任 HTTPS。初始化会打印 `bridge-vessel-join-v1` JSON。体验第一张金卡前，先登记 Git 仓库并推送初始提交。

1. **Invite a member / 添加成员.** In **成员管理**, create a member and grant the project. Grant `handback` to a worker through the grant API when they should write only their own handback branches. Issue a separate `bvl_` per device and share it privately. Issue the member's own `bm_` as well for desktop Pod evidence on the embedded server. [Member and device setup](LAN-DEPLOYMENT.md#projects-and-tokens--项目与令牌)

   在 **成员管理** 添加成员并授权项目。接单人可用 `handback`，只写自己的交回分支。每台设备单独签发并私发一个 `bvl_`。用桌面端登记内置项目舱的验收证据时，再发该成员自己的 `bm_`。

2. **Join from the desktop / 从桌面入舰.** Sign in to the Web Pod and open **如何用桌面舰桥接入当前项目舱** under **概览与周报**. Copy the join JSON. On the desktop, open **连接舰艇**, paste it and choose **导入并回填**. Fill in the `bvl_` token and the local path to each repository you want to connect, plus the `bm_` if you will use Pod evidence. Open the dialog again to disconnect. Terminals and worktrees stay available in solo mode.

   在网页项目舱的 **概览与周报** 展开 **如何用桌面舰桥接入当前项目舱**，复制 JSON。回到桌面 **连接舰艇**，粘贴并点 **导入并回填**。逐个填写要接入的本机仓库目录，输入自己的 `bvl_`，需要项目舱证据时也填 `bm_`。断开后仍可使用本机终端和工作树。

3. **Try the first card / 接第一张金卡.** Start in a scratch project with a designated worker, tester and two independent reviewers. Create a formal task first, then issue a help card with the same work ID. Run the test and reviews before merging. [First gold card and merge](#first-gold-card-and-merge--第一张金卡与合并)

   用练习项目分配一位接单人、一位验收人和两位独立审查者。先登记正式任务，再用同一个工作号发金卡。通过测试和审查后合并。

## Join configuration / 入舰配置

`schema`, `vessel_url` and `projects` are required. For each project, copy the registered ID and repository name (from `bridge ops init-vessel` stdout or `GET /api/vessel/join-info` via the Web Pod). The list can hold up to 16 projects. An empty list connects the device without a project mapping.

`schema`、`vessel_url` 和 `projects` 必填（由 `bridge ops init-vessel` 直接输出，或通过网页项目舱自动调用 `GET /api/vessel/join-info` 获取）。每个项目填已登记的项目 ID 与仓库标识，最多 16 项。空列表可连接设备，项目可稍后补填。

```json
{
  "schema": "bridge-vessel-join-v1",
  "vessel_url": "https://vessel.example.test",
  "intel_url": null,
  "local_llm_url": null,
  "local_llm_model": null,
  "clean_signing_key": null,
  "projects": [{ "project_id": "demo", "repo": "demo-repo" }]
}
```

The Vessel and Intel fields accept HTTPS origins, or direct HTTP on loopback, RFC 1918 LAN, and Tailscale CGNAT (RFC 6598); link-local and public HTTP are rejected. The Intel field defaults to the Vessel origin. The optional Ed25519 key takes 64 hex characters; verify it through a trusted channel before enabling cleanup. `local_llm_url` accepts any loopback/RFC 1918/Tailscale CGNAT HTTP or non-credentialed HTTPS SystemOne endpoint, and `local_llm_model` sets the optional model ID; omit or leave `null` for 100% offline diff analysis. Only public fields belong in a join pack—enter personal `bvl_`/`bm_` tokens and local paths in the desktop dialog (auto-discovered local repos are matched automatically when possible).

舰艇及 Intel 字段接受 HTTPS 源地址，以及回环、RFC 1918 局域网和 Tailscale CGNAT（RFC 6598）HTTP 直连（拒绝链路本地与公网明文 HTTP），Intel 留空时复用舰艇地址。清理公钥可选（64 位十六进制），开启清理前应经可信渠道核对。`local_llm_url` 支持局域网/回环 HTTP 或无凭证 HTTPS 模型地址，`local_llm_model` 指定可选模型名，留空则完全离线分析。入舰包严禁夹带令牌和本机路径，两者只在桌面弹窗内填写（本机已探测到的同名仓库会自动回填路径）。

### Vessel 13-tool MCP / 舰艇 13 工具 MCP 接入

Point an MCP-compatible client at `<vessel_origin>/mcp` with `Authorization: Bearer <bm_ or bvl_ token>` to access `vessel://` resources and 13 project-scoped tools (`search_kb`, `read_kb_tree`, `recall`, `list_projects`, `list_help_cards`, `get_help_card`, `submit_help_evidence`, `list_handovers`, `get_handover`, `create_handover`, `annotate_handover`, `post_pod_message`, `list_audit_calls`). Write and review actions (`annotate_handover`, `post_pod_message`, and human-confirmed guard escalations) require a member `bm_` token.

支持 MCP 的客户端可直接连接 `<vessel_origin>/mcp`（附带 `Authorization: Bearer <bm_ 或 bvl_>`），按项目授权访问 `vessel://` 资源与 13 个工具（知识库检索/目录树/溢出分段 `recall`、项目与金卡读写、交接单创建与批注、项目舱发消息及 `Calls` 审计时间线）；涉及审阅批注、项目舱发言及 Guard 人工确认的写操作须使用成员 `bm_` 令牌。

## First gold card and merge / 第一张金卡与合并

The quick **发起帮忙金卡** form is suitable for sending a request. To connect the card to a formal PoW task on the embedded server, use the same ID and branch in both requests below. Use the relevant project's existing chat thread ID. All POST requests use `Content-Type: application/json`, `X-Bridge: 1` and the acting member's own session or `bm_`.

群聊的 **发起帮忙金卡** 可直接发请求。练习 PoW 合并时，通过下面两个接口使用同一个工作号和任务分支。选择项目里已有的话题。每个 POST 带 `Content-Type: application/json`、`X-Bridge: 1`，并使用操作人自己的登录会话或 `bm_`。

1. The owner calls `POST /api/vessel/pod/task?project=demo` with a policy like the following. This example assumes the demo repo has an `npm test` script and the named accounts already have project access.

   管理员调用下面的接口。示例假定练习仓已有 `npm test`，并已给四位参与者授权。

   ```json
   {"title":"Update the example","worker":"worker","tester":"tester","command":["npm","test"],"paths":["src"],"max_files":2,"reviewers":[{"member":"reviewer-a","provider":"openai"},{"member":"reviewer-b","provider":"anthropic"}]}
   ```

2. The owner calls `POST /v1/projects/demo/threads/<thread-id>/help`. Replace `<work-id>` and `<branch>` with the returned `work_id` and `source_ref` respectively. Strip `refs/heads/` from the branch. Use the registered repository name, which can differ from the Pod ID.

   管理员用返回的 `work_id` 和 `source_ref` 发金卡。分支值去掉 `refs/heads/`。`repo` 使用已登记的仓库名。

   ```json
   {"work_id":"<work-id>","repo":"demo-repo","branch":"<branch>","to_member":"worker","goal":"Update the example","prompt":"Update one file in src and run npm test.","criteria":["Only change the approved files","npm test passes"]}
   ```

3. The worker opens the card on the desktop, selects the local runner, confirms scope and makes the change. Commit it, run local verification, push the commit to the returned handback branch through the Git gate, then choose **登记项目舱证据**. The worker can also submit `{"type":"handback","work_id":"<work-id>","head_sha":"<head>"}` to the evidence endpoint.

   接单人在桌面打开金卡并确认范围。提交后跑本机验收，经 Git 门卫推送到任务指定的交回分支，再点 **登记项目舱证据**。也可用上面的 `handback` 请求直接登记。

4. The tester checks out that exact commit and runs the stored command. Use `GET /api/vessel/pod?project=demo` as the tester to retrieve its `command_sha256`. Submit test evidence with `type: "test"`, `work_id`, `head_sha`, `command_sha256`, `exit_code` and the SHA-256 of the retained output as `output_sha256`. Each named reviewer reviews the same commit and submits `type: "review"`, `work_id`, `head_sha`, `verdict: "pass"` or `"fail"`, and `report_sha256`. All three send results to `POST /api/vessel/pod/evidence?project=demo` using their own identities.

   验收人检出同一个提交并运行锁定的命令，从项目舱读到 `command_sha256` 后提交测试退出码和日志摘要。两位指定审查者分别提交结论与报告摘要。三人使用各自身份调用 `/api/vessel/pod/evidence?project=demo`。

5. When ancestry, tests, diff scope and both reviews pass, the worker can choose **交回舰艇** to post the receipt. The owner or a member with `merge` permission calls `POST /api/vessel/pod/merge?project=demo` with `{"work_id":"<work-id>","head_sha":"<head>"}`. A `409` means to inspect the latest branch and evidence before retrying. [PoW API notes](../tools/company/README.md#项目舱)

   祖先链、测试、改动范围与两份独立审查都通过后，接单人点 **交回舰艇** 发回执。有 `merge` 权限的成员或管理员调用合并接口。若收到 `409`，先核对最新分支和验收记录再重试。
