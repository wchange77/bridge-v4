# Bridge v4 architecture / 舰桥 v4 架构

Desktop Bridge runs personal tools on the user's device. The self-hosted Vessel serves team projects and verifies evidence on the LAN.

桌面舰桥在个人设备上运行工具，局域网舰艇托管团队项目并核验交回证据。

```text
+---------------------------------------------------------------+
|  Personal Desktop Bridge (Windows / macOS / Linux · Tauri 2)  |
|  - Dark Pecan 3-pane UI + xterm.js PTY + Cmd+K palette        |
|  - Free-Runner Track: local Orca worktrees + `agy acp` shell  |
|  - Single-Slot Isolated Track: machine `personal.lock`        |
|    + fixed-egress IP/ASN circuit breaker + `cell-runner`      |
|  - Offline Diff analysis + optional SystemOne enhancement    |
|  - Batonbox 3-action review & SQLite `recall(id)`             |
|  - Host-confirmed, BLAKE2b + Ed25519 local file cleanup       |
+------------------------------+--------------------------------+
                               | Outbound-only `vessel_link`
                               | (HTTPS long-poll + SSE, `bvl_`/`bm_`)
                               v
+---------------------------------------------------------------+
|  LAN Team Vessel (`bridge --profile vessel` + `vessel-intel`) |
|  - Prebuilt server archives, Docker, or Linux B-tier          |
|  - Git bare repos + Rust SSH `git-gate` branch ACLs           |
|  - Project Pod (`#pod`): threads, `@bot`, `vessel-help` cards |
|  - Deterministic Proof-of-Work (`pow.rs`) 4-check merge gate  |
|  - Read-only `vessel://` MCP (FTS5 + PageIndex + Skills +     |
|    TrendRadar public inbox) + Multi-step Guard Calls timeline |
+---------------------------------------------------------------+
```

## Key components / 核心组件

| Path / 路径 | Role / 分工 |
| :--- | :--- |
| `rust/kernel/` | Vessel HTTP server, SSH `git-gate`, PoW and Ed25519 cleanup authority. / 舰艇服务、SSH 门卫、合并证明及清理签名。 |
| `rust/vessel-intel/` | Read-only `vessel://` MCP, FTS5 and PageIndex search, `recall(id)`, group chat, Batonbox and Calls audit. / 只读智力中枢、知识搜索、按需召回、群聊、交接审批及审计。 |
| `desktop/src-tauri/` | Native Tauri runtime, PTY, `personal.lock`, fixed-egress checks, `cell-runner` and handle-pinned cleanup. / 原生终端与进程管理、机级锁、固定出口校验及本机清理。 |
| `desktop/src/` | TypeScript UI with DOM-only rendering, virtual diff, `xterm.js` and command palette. / 桌面工作台、虚拟化差异、终端和命令面板。 |
| `static/views/pod*.js` | Web Project Pod with DOM-only rendering and gold-card workflows. / 网页项目舱、金卡及入舰配置。 |
| `tools/release/package-server.mjs` | Release archives with both server binaries, Web Pod assets and installers. / 打包服务端程序、网页资源和初始化脚本。 |
| `tools/company/` | B-tier systemd, SSH and nftables templates, checks and dry-run. / B 档系统服务、SSH 和防火墙模板及验收脚本。 |
| `tools/trend_radar_worker/` | Separate public bulletin feeder using a scoped `brf_` token. / 使用专用 `brf_` 令牌的独立公开简报投递器。 |

## Deployment boundaries / 部署边界

- **Server distribution / 服务端分发** — Release archives contain both binaries and the `static/` directory. Docker Compose builds the same programs, initializes the named volume on first start and publishes only the configured LAN address and port. [LAN deployment](LAN-DEPLOYMENT.md)
  Release 提供两个服务端程序及 `static/`。Docker Compose 首次启动时初始化数据卷，只映射指定的宿主机局域网地址和端口。
- **Configuration / 配置** — The operator supplies DNS, certificates, project IDs, repository aliases, the Git root and origins. Public examples use fixture names. The device token identifies a member's device, while the member token authorizes Pod operations. The payload and required fields are documented in the [join configuration](QUICKSTART.md#join-configuration--入舰配置).
  部署者提供 DNS、证书、项目 ID、仓库标识、Git 根目录和服务地址。设备令牌用于识别设备，成员令牌用于项目舱授权。入舰 JSON 可在项目舱中生成，不含令牌或本机目录。
- **Model / 模型** — The desktop reads the local Git diff and displays a bounded static report with zero network calls by default. Teams may optionally configure a LAN/loopback HTTP or non-credentialed HTTPS SystemOne endpoint (`local_llm_url` + optional `local_llm_model`) through `bridge ops init-vessel` / `/api/vessel/join-info`, the desktop `Connect` dialog (`vessel-config.json`), `desktop-config.json`, or `BRIDGE_BRAIN_URL` / `BRIDGE_BRAIN_MODEL`. [Model setup](LAN-DEPLOYMENT.md#optional-diff-model--可选-diff-模型)
  桌面默认完全离线分析本机 Git 差异，不发起任何网络请求。团队可按需通过 `bridge ops init-vessel`、`/api/vessel/join-info`、桌面 **连接舰艇**（`Connect` 内含 `local_llm_url` 与 `local_llm_model`）、`desktop-config.json` 或环境变量动态配置局域网/HTTPS 小模型增强。
- **Independent apps / 独立应用** — The desktop's Orca-style workflow uses Git worktrees. Orca Desktop and Claude Cage retain their own binaries, accounts and releases. The `personal.lock` and egress gates apply when Bridge starts a personal slot. [Desktop hardening](../desktop/HARDENING-R3.md)
  舰桥的 Orca 工作流使用 Git 工作树。Orca 桌面版和 Claude Cage 各自维护安装包、账户和发布流。舰桥启动的个人槽位受机级锁和固定出口约束。
- **LAN traffic / 局域网流量** — Desktop clients use a trusted HTTPS origin. In the Linux B-tier deployment, a dedicated account handles inbound Vessel and restricted Git SSH traffic. nftables blocks new outbound connections from that account. Optional model and public-feed processes use separate accounts. [Linux B-tier setup](LAN-DEPLOYMENT.md#b-tier-linux-installation--linux-b-档专户)
  桌面客户端使用受信任的 HTTPS 地址。Linux B 档由专户处理入站请求与受限 Git SSH 流量，nftables 阻断专户主动建连。可选模型及公开简报进程使用独立账户。
