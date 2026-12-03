# Bridge v4 (舰桥 × 舰艇)

[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

**A native desktop workbench for solo engineering and a self-hosted Vessel for teams on a trusted LAN.**

**桌面舰桥可单机工作。团队可在自己的可信局域网部署舰艇，共用项目舱、金卡和验收记录。**

- Start a local terminal or join your team's Vessel from a project Pod. [Quickstart](docs/QUICKSTART.md)
- 在 Ubuntu/Linux 上配置专户、HTTPS、SSH 门卫及可选组件。 [局域网部署](docs/LAN-DEPLOYMENT.md)

---

## Highlights / 核心特性

- **Personal subscriptions stay local / 个人订阅留在本机**
  - Personal subscriptions never leave the user's machine — zero credential extraction, zero raw API proxying, zero account sharing.
  - Machine-wide OS exclusive lock (`personal.lock`) enforces at most 1 active personal Claude slot per host, paired with a fixed-egress IP/ASN circuit breaker (`egress.rs` + `cell-runner`).
  - Free-runner track supports local Git worktrees (Orca) and compliant `agy acp` light-shell / whole-agent delegation.
  - 个人凭证留在本机。个人 Claude 槽位受机级锁和固定出口约束，本机工作流支持 Git 工作树及 `agy acp`。
- **Cross-platform workbench / 三端原生工作台（Windows · macOS · Linux）**
  - Native `portable-pty` + `xterm.js` streaming (32 KiB micro-batches, UTF-8/ANSI/OSC 7501 byte-exact), Windows Job Object & Unix process-tree reaping with zero orphan processes.
  - Virtualized `git diff` viewer tested with 50,000 lines and at most 60 mounted rows, `Ctrl+K` / `Cmd+K` command palette, and keyboard navigation.
  - Diff risk reports use offline rules by default. A local SystemOne endpoint can add model analysis. / Diff 默认离线分析风险，可用本机 SystemOne 兼容端点补充结果。
  - 桌面端提供流式终端、虚拟化 Git 差异和键盘命令面板。
- **LAN Team Vessel & Read-Only `vessel://` MCP / 局域网强隔离舰艇与智力中枢**
  - `bridge --profile vessel` + `vessel-intel` with Linux B-tier isolation (`ProtectHome=tmpfs`, `bridge-co.nft` outbound block, Rust SSH `git-gate` branch ACLs).
  - Project Pods (`#pod`): multi-topic group chat, `@bot` architecture review, and **`vessel-help` gold cards** with deterministic 4-check Proof-of-Work (`commit` ancestor + test exit 0 + diff scope + dual independent reviews) before fast-forward merge.
  - **Batonbox-style 3-action review** (`strike` / `comment` / `insert` + one-click strip), **SQLite `recall(id)`** overflow spill preserving prompt prefix cache stability, hybrid FTS5 + heading-tree (`PageIndex`) KB search, and **multi-step Guard + `work_id` Calls audit timeline**.
  - Linux 专户使用 nftables 和 SSH Git 门卫。项目舱提供群聊、金卡、知识搜索和审计记录。快进合并前核对提交祖先链、测试、改动范围与两份独立审查。
- **Explicit Host-Confirmed Local File Cleanup / 机主显式确认的本机安全清理**
  - Default-off per device; manifests signed by Vessel Ed25519 key and verified via pure-Rust BLAKE2b-512; NTFS handle-pinned / Unix `O_NOFOLLOW` atomic same-volume move into 30-day undo quarantine (rejects symlinks, hardlinks, junctions, and credential paths).
  - 清理默认关闭。桌面核对清单签名，经机主确认后把符合条件的文件移入同盘待删除区，保留 30 天恢复期。
- **Zero GPL/AGPL in Main Binaries / 零 GPL 许可门禁**
  - Enforced across all 5 Cargo targets and npm packages by `desktop/scripts/release-preflight.mjs`.
  - 发布预检审计五个 Cargo 目标和 npm 锁定清单。

Configure your own DNS name, HTTPS origin, project mappings and Git root. Keep tokens in the device or member workflow and use only public project identifiers in shared join JSON.

舰艇地址、项目映射和 Git 根目录由部署者填写。入舰配置仅共享公开字段，设备和成员令牌单独交付。

Orca Desktop and Claude Cage are independent upstream apps with their own installers and license terms. Bridge can create Git worktrees locally and call a separately installed Cage. [Orca releases](https://github.com/stablyai/orca/releases) · [Claude Cage releases](https://github.com/Lee-xeo/Claude-Cage/releases)

舰桥可在本机创建 Git 工作树，也可调用单独安装的 Claude Cage。Orca 桌面版和 Claude Cage 由各自上游分发、授权和更新。 [架构与边界](docs/ARCHITECTURE.md)

---

## Quick Start / 快速开始

### Prerequisites

- **Server (`rust/`)**: Rust toolchain (Edition 2024, `rustc >= 1.97` nightly/stable matching `rust/Cargo.toml`)
- **Desktop (`desktop/`)**: Rust `>= 1.92`, Node.js 24 LTS and npm. Linux native packaging requires `libwebkit2gtk-4.1-dev` and `libgtk-3-dev`.

### 1. Build & Test the Vessel Server (`bridge` + `vessel-intel`)

```bash
# Run full server test suite
cargo test --locked --manifest-path rust/Cargo.toml --workspace

# Build release binaries
cargo build --release --locked --manifest-path rust/Cargo.toml --bin bridge --bin vessel-intel

# Run built-in isolated loopback self-test
./rust/target/release/bridge selftest
```

### 2. Build & Test the Desktop Workbench (Tauri 2)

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

### 3. Build Native Installers (`.deb` / `.dmg` / `.msi` + `.exe`)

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

Pushing a `v*` tag or selecting an existing tag in the **Desktop release** workflow builds and verifies installers on Linux, macOS and Windows. After all three jobs pass, the workflow uploads the installers, SBOMs and `SHA256SUMS` to a draft release for review.

推送 `v*` 标签或在 **Desktop release** 工作流手动选择已有标签，会在三端构建并校验安装包。三端都通过后，工作流把安装包、SBOM 和 `SHA256SUMS` 上传到发布草稿。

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
