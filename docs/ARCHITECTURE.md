# Bridge v4 Architecture

Bridge v4 separates **personal local AI execution** from **LAN team collaboration** into two cleanly isolated layers:

```text
+---------------------------------------------------------------+
|  Personal Desktop Bridge (Windows / macOS / Linux · Tauri 2)  |
|  - Dark Pecan 3-pane UI + xterm.js PTY + Cmd+K palette        |
|  - Free-Runner Track: local Orca worktrees + `agy acp` shell  |
|  - Single-Slot Isolated Track: machine `personal.lock`        |
|    + fixed-egress IP/ASN circuit breaker + `cell-runner`      |
|  - Local Brain: optional local LLM diff explainer + fallback  |
|  - Batonbox 3-action review & SQLite `recall(id)`             |
|  - Host-confirmed, BLAKE2b + Ed25519 local file cleanup       |
+------------------------------+--------------------------------+
                               | Outbound-only `vessel_link`
                               | (HTTP long-poll + SSE, `bvl_`/`bm_`)
                               v
+---------------------------------------------------------------+
|  LAN Team Vessel (`bridge --profile vessel` + `vessel-intel`) |
|  - Dedicated Linux B-tier isolation (ProtectHome + nftables)  |
|  - Git bare repos + Rust SSH `git-gate` branch ACLs           |
|  - Project Pod (`#pod`): threads, `@bot`, `vessel-help` cards |
|  - Deterministic Proof-of-Work (`pow.rs`) 4-check merge gate  |
|  - Read-only `vessel://` MCP (FTS5 + PageIndex + Skills +     |
|    TrendRadar public inbox) + Multi-step Guard Calls timeline |
+---------------------------------------------------------------+
```

## Key Components

| Path | Role |
| :--- | :--- |
| `rust/kernel/` | Core HTTP server (`bridge`), B-tier `--profile vessel`, SSH `git-gate`, PoW merge verification, Ed25519 cleanup authority (`clean_auth`), fleet telemetry |
| `rust/vessel-intel/` | Read-only `vessel://` MCP server, SQLite FTS5 + heading-tree (`PageIndex`) KB, `recall(id)` overflow spill + GC, Batonbox 3-action review, multi-step `guard.rs` Calls audit, group chat & `@bot` |
| `desktop/src-tauri/` | Cross-platform Tauri 2 Rust backend: ConPTY/Unix PTY micro-batcher, Windows Job Object / Unix process-tree cleanup, machine `personal.lock`, fixed-egress breaker, `cell-runner`, NTFS/Unix handle-pinned cleanup |
| `desktop/src/` | Zero-framework TypeScript Pecan Studio UI (50k-line virtual diff, `xterm.js`, Batonbox/Recall/Calls panels, `Ctrl+K` palette, WCAG AA contrast, zero `innerHTML`) |
| `static/views/pod*.js` | Vessel Web Project Pod (`#pod`) UI with pure-DOM safe Markdown rendering and gold-card workflows |
| `tools/company/` | Linux B-tier systemd, `sshd_config.bridge-co`, `bridge-co.nft`, `perm-check.sh`, and `bwrap` deployment dry-run |
| `tools/trend_radar_worker/` | Separate-process external public bulletin feeder (`brf_` token, fail-closed privacy filter) |
