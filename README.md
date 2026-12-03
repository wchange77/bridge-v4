# Bridge v4 (舰桥 × 舰艇)

[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

**A compliance-first, cross-platform native desktop workbench (Tauri 2 + Rust) and LAN collaboration vessel for multi-agent software engineering.**

**面向多智能体工程协作的合规极简三端原生桌面舰桥（Tauri 2 + Rust）与局域网协作舰艇。**

---

## Highlights / 核心特性

- **100% Provider-ToS Compliant Local Execution / 个人订阅严格本机直用**
  - Personal subscriptions never leave the user's machine — zero credential extraction, zero raw API proxying, zero account sharing.
  - Machine-wide OS exclusive lock (`personal.lock`) enforces at most 1 active personal Claude slot per host, paired with a fixed-egress IP/ASN circuit breaker (`egress.rs` + `cell-runner`).
  - Free-runner track supports local Git worktrees (Orca) and compliant `agy acp` light-shell / whole-agent delegation.
- **Cross-Platform Pecan Dark Workbench / 三端原生暗黑三栏桌面端（Windows · macOS · Linux）**
  - Native `portable-pty` + `xterm.js` streaming (32 KiB micro-batches, UTF-8/ANSI/OSC 7501 byte-exact), Windows Job Object & Unix process-tree reaping with zero orphan processes.
  - 50,000-line virtualized `git diff` viewer (`<= 60` mounted DOM rows, `< 1 ms` frame budget), `Ctrl+K` / `Cmd+K` command palette, WCAG AA contrast, full keyboard accessibility, and **zero `innerHTML`**.
  - On-demand local LLM diff explainer (with offline static risk fallback) + read-only tool summary cards.
- **LAN Team Vessel & Read-Only `vessel://` MCP / 局域网强隔离舰艇与智力中枢**
  - `bridge --profile vessel` + `vessel-intel` with Linux B-tier isolation (`ProtectHome=tmpfs`, `bridge-co.nft` outbound block, Rust SSH `git-gate` branch ACLs).
  - Project Pods (`#pod`): multi-topic group chat, `@bot` architecture review, and **`vessel-help` gold cards** with deterministic 4-check Proof-of-Work (`commit` ancestor + test exit 0 + diff scope + dual independent reviews) before fast-forward merge.
  - **Batonbox-style 3-action review** (`strike` / `comment` / `insert` + one-click strip), **SQLite `recall(id)`** overflow spill preserving prompt prefix cache stability, hybrid FTS5 + heading-tree (`PageIndex`) KB search, and **multi-step Guard + `work_id` Calls audit timeline**.
- **Explicit Host-Confirmed Local File Cleanup / 机主显式确认的本机安全清理**
  - Default-off per device; manifests signed by Vessel Ed25519 key and verified via pure-Rust BLAKE2b-512; NTFS handle-pinned / Unix `O_NOFOLLOW` atomic same-volume move into 30-day undo quarantine (rejects symlinks, hardlinks, junctions, and credential paths).
- **Zero GPL/AGPL in Main Binaries / 零 GPL 许可门禁**
  - Enforced across all 5 Cargo targets and npm packages by `desktop/scripts/release-preflight.mjs`.

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md), [desktop/HARDENING-R3.md](desktop/HARDENING-R3.md), and [tools/company/README.md](tools/company/README.md) for deep technical details.

---

## Quick Start / 快速开始

### Prerequisites

- **Server (`rust/`)**: Rust toolchain (Edition 2024, `rustc >= 1.97` nightly/stable matching `rust/Cargo.toml`)
- **Desktop (`desktop/`)**: Rust `>= 1.92`, Node.js `>= 22`, npm; Linux native packaging requires `libwebkit2gtk-4.1-dev` & `libgtk-3-dev`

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
.\scriptsuild-release.ps1 -Offline -OutputDirectory .\out-release
.\scriptsuild-release.ps1 -VerifyDirectory .\out-release
```

---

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

## Security & License

- Security boundaries & vulnerability reporting: [SECURITY.md](SECURITY.md)
- Third-party attributions & zero-GPL policy: [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)
- License: [MIT](LICENSE)
