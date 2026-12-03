# Bridge v4 (舰桥 × 舰艇)

[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

**A native desktop workbench for solo engineering and a self-hosted Vessel for teams on a trusted LAN.**

**桌面舰桥可单机工作。团队可在自己的可信局域网部署舰艇，共用项目舱、金卡和验收记录。**

- Start a local terminal or join your team's Vessel from a project Pod. [Quickstart](docs/QUICKSTART.md)
- 从 Release 下载舰艇预编译包，或用 Docker Compose 启动舰艇。 [局域网部署](docs/LAN-DEPLOYMENT.md)

---

## Highlights / 核心特性

- **Personal subscriptions stay local / 个人订阅留在本机**
  - Personal subscriptions never leave the user's machine — zero credential extraction, zero raw API proxying, zero account sharing.
  - Machine-wide OS exclusive lock (`personal.lock`) enforces at most 1 active personal Claude slot per host, paired with a fixed-egress IP/ASN circuit breaker (`egress.rs` + `cell-runner`).
  - Free-runner track supports local Git worktrees (Orca) and compliant `agy acp` light-shell / whole-agent delegation.
  - 个人凭证留在本机。个人 Claude 槽位受机级锁和固定出口约束，本机工作流支持 Git 工作树及 `agy acp`。
- **Cross-platform workbench / 三端原生工作台（Windows · macOS · Linux）**
  - Zero-config host auto-discovery (`host_auto_discover`): automatically detects local public Git repos, default branches, verification suites (`cargo` / `npm` / `python`), Orca, Claude Cage, and `agy acp`, with one-click matching on Vessel join.
  - Native `portable-pty` + `xterm.js` streaming (32 KiB micro-batches, UTF-8/ANSI/OSC 7501 byte-exact), Windows Job Object & Unix process-tree reaping with zero orphan processes.
  - Virtualized `git diff` viewer tested with 50,000 lines and at most 60 mounted rows, `Ctrl+K` / `Cmd+K` command palette, and keyboard navigation.
  - Diff risk reports use offline rules by default. A local SystemOne endpoint can add model analysis. / Diff 默认离线分析风险，可用本机 SystemOne 兼容端点补充结果。
  - Built-in **local loopback 7-tool MCP** (`desktop_status`, `list_local_repos`, `get_local_diff`, `explain_local_diff`, `run_local_verify`, `list_pending_cards`, `start_orca_worktree`) with per-session Bearer secret and one-click client config copy in **本机设置**.
  - 桌面端开机自动探测本机工具与公开仓库（分支与验收套件免手填），内置流式终端、虚拟化 Git 差异与本机回环 7 工具 MCP。
- **LAN Team Vessel & 13-Tool `vessel://` MCP / 局域网强隔离舰艇与智力中枢**
  - `bridge --profile vessel` + `vessel-intel` with Linux B-tier isolation (`ProtectHome=tmpfs`, `bridge-co.nft` outbound block, Rust SSH `git-gate` branch ACLs).
  - Symmetric origin policy across Vessel and Desktop: direct HTTP works on loopback, RFC 1918 private LAN IPv4 ranges and Tailscale CGNAT (RFC 6598) with a LAN HTTP notice; public/domain endpoints require trusted HTTPS.
  - Project Pods (`#pod`): multi-topic group chat, `@bot` architecture review, and **`vessel-help` gold cards** with deterministic 4-check Proof-of-Work (`commit` ancestor + test exit 0 + diff scope + dual independent reviews) before fast-forward merge.
  - **13-tool Vessel MCP (`/mcp`)** (`search_kb`, `read_kb_tree`, `recall`, `list_projects`, `list_help_cards`, `get_help_card`, `submit_help_evidence`, `list_handovers`, `get_handover`, `create_handover`, `annotate_handover`, `post_pod_message`, `list_audit_calls`) + `vessel://` resources, Batonbox-style 3-action review (`strike` / `comment` / `insert`), SQLite `recall(id)` overflow spill, hybrid FTS5 + heading-tree (`PageIndex`) KB search, and multi-step Guard + `work_id` Calls audit timeline.
  - 舰艇与桌面端统一支持局域网/Tailscale HTTP 直连、公网强制 HTTPS；项目舱提供群聊、金卡、13 工具 MCP、知识搜索和审计记录，快进合并前核对提交祖先链、测试、改动范围与两份独立审查。
- **Explicit Host-Confirmed Local File Cleanup / 机主显式确认的本机安全清理**
  - Default-off per device; manifests signed by Vessel Ed25519 key and verified via pure-Rust BLAKE2b-512; NTFS handle-pinned / Unix `O_NOFOLLOW` atomic same-volume move into 30-day undo quarantine (rejects symlinks, hardlinks, junctions, and credential paths).
  - 清理默认关闭。桌面核对清单签名，经机主确认后把符合条件的文件移入同盘待删除区，保留 30 天恢复期。
- **Zero GPL/AGPL in Main Binaries / 零 GPL 许可门禁**
  - Enforced across all 5 Cargo targets and npm packages by `desktop/scripts/release-preflight.mjs`.
  - 发布预检审计五个 Cargo 目标和 npm 锁定清单。

Configure your own LAN/Tailscale IP or HTTPS origin, project mappings and Git root. Keep tokens in the device or member workflow and use only public project identifiers in shared join JSON.

舰艇地址、项目映射和 Git 根目录由部署者填写。入舰配置仅共享公开字段，设备和成员令牌单独交付。

Orca Desktop and Claude Cage are independent upstream apps with their own installers and license terms. Bridge can create Git worktrees locally and call a separately installed Cage. [Orca releases](https://github.com/stablyai/orca/releases) · [Claude Cage releases](https://github.com/Lee-xeo/Claude-Cage/releases)

舰桥可在本机创建 Git 工作树，也可调用单独安装的 Claude Cage。Orca 桌面版和 Claude Cage 由各自上游分发、授权和更新。 [架构与边界](docs/ARCHITECTURE.md)

---

## Quick Start / 快速开始

Get a desktop installer or a `bridge-vessel-*` server archive from [GitHub Releases](https://github.com/wchange77/bridge-v4/releases). Verify its entry in `SHA256SUMS` before extracting it. The server archive contains `bridge`, `vessel-intel`, the Web Pod assets and the initialization scripts. You can also start the Vessel with Docker Compose. [Server setup](docs/LAN-DEPLOYMENT.md) · [Desktop setup](docs/QUICKSTART.md)

从 [GitHub Releases](https://github.com/wchange77/bridge-v4/releases) 下载安装包。舰艇预编译包名为 `bridge-vessel-*`，用 `SHA256SUMS` 核对后解压，里面有两个可执行文件、网页资源和初始化脚本。也可用 Docker Compose 启动舰艇。 [舰艇部署](docs/LAN-DEPLOYMENT.md) · [桌面快速开始](docs/QUICKSTART.md)

## Advanced source builds / 高级源码构建

### Vessel Server (`bridge` + `vessel-intel`)

Use Rust 1.97 or newer as specified in `rust/Cargo.toml`. / 使用 `rust/Cargo.toml` 要求的 Rust 1.97 或更新版本。

```bash
# Run full server test suite
cargo test --locked --manifest-path rust/Cargo.toml --workspace

# Build release binaries
cargo build --release --locked --manifest-path rust/Cargo.toml --bin bridge --bin vessel-intel

# Run built-in isolated loopback self-test
./rust/target/release/bridge selftest
```

### Desktop Workbench (Tauri 2)

Install Rust 1.92 or newer, Node.js 24 LTS and npm. Linux native packaging requires `libwebkit2gtk-4.1-dev` and `libgtk-3-dev`.

```bash
# Frontend unit tests, coverage & production bundle
cd desktop
npm ci
npm test
npm run build

# Offline zero-GPL SBOM & security preflight
node scripts/release-preflight.mjs --offline
node --test scripts/*.test.mjs

# Desktop Rust backend tests
cargo test --locked --manifest-path src-tauri/Cargo.toml --lib --test vessel_contract
```

### Native installers (`.deb` / `.dmg` / `.msi` + `.exe`)

```bash
# Linux / macOS
cd desktop
scripts/build-release.sh --offline --output ./out-release
scripts/build-release.sh --verify ./out-release
```

```powershell
# Windows (PowerShell 5.1+ / 7+)
cd desktop
.\scripts\build-release.ps1 -Offline -OutputDirectory .\out-release
.\scripts\build-release.ps1 -VerifyDirectory .\out-release
```

---

## Automated release / 自动发布

The **Bridge release** workflow runs on a `v*` tag or by selecting an existing tag. It verifies the desktop installers and Vessel server archives for Linux x86_64, macOS Apple Silicon and Windows x64, then attaches them, the desktop SBOMs and a shared `SHA256SUMS` to a draft release for review.

推送 `v*` 标签或在 **Bridge release** 工作流选择已有标签，会在三端构建和校验桌面安装包及舰艇压缩包。通过后，发布草稿包含两类包、桌面 SBOM 和同一份 `SHA256SUMS`。

## Repository Structure / 目录结构

```text
bridge-v4/
├── rust/
│   ├── kernel/          # `bridge` server, `--profile vessel`, SSH git-gate, PoW, clean_auth
│   └── vessel-intel/    # `vessel://` read-only MCP, FTS5/PageIndex KB, recall(id), guard.rs, chat
├── desktop/
│   ├── src/             # TypeScript Pecan dark 3-pane UI & Chromium smoke/a11y/endurance gates
│   ├── src-tauri/       # Tauri 2 Rust core, PTY, personal.lock, egress breaker, cell-runner
│   └── scripts/         # Cross-platform preflight, zero-GPL SBOM, host diagnostics & packagers
├── static/              # Vessel Web Pod (`#pod`) & lightweight UI views
├── tools/
│   ├── company/         # B-tier systemd, sshd_config, nftables, perm-check & bwrap dry-run
│   ├── cage/            # Reference container/egress templates
│   └── trend_radar_worker/ # Isolated external public bulletin feeder
└── docs/                # Architecture documentation
```

---

## Security & license / 安全与许可

- Security boundaries and vulnerability reporting / 安全边界与漏洞报告 [SECURITY.md](SECURITY.md)
- Third-party notices and zero-GPL policy / 第三方声明与许可证门禁 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)
- License / 许可 [MIT](LICENSE)
