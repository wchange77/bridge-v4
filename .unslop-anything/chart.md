# Chart

Stack: Tauri 2 + vanilla TypeScript/Vite desktop webview (`desktop/`) + vanilla JS/CSS Vessel Pod web UI (`static/vessel.html`, `static/views/pod*.js`, `static/pod.css`)
Platforms: Desktop (Linux, macOS, Windows; 375–1920 responsive webview, dark-only) + LAN Web browser (`vessel.html`, 375–1920, dark-only)
Visits: on

## Top tasks
1. Launch and supervise local coding agents (Orca worktrees, single-slot Claude Cage, `agy`), review Git diffs and Proof-of-Work checks, and act on pending gold approval cards on the Desktop workbench (`desktop/index.html`).
2. Join a self-hosted LAN Vessel team via `bridge-vessel-join-v1` JSON or manual fields (`#vessel-config` dialog), optionally configuring a LAN local LLM endpoint.
3. Browse shared project pods, copy the `bridge-vessel-join-v1` join bundle, and handle handovers/chats in the Vessel Pod web shell (`static/vessel.html`).

## Users and context
Developers and small teams running Bridge across LAN machines at a desk all day, switching frequently between keyboard navigation, native PTY terminals, diff inspection, and explicit approval dialogs.

## Brand
- Color: Obsidian `#09090b` / `#000` canvas, elevated card `#111115`, violet/indigo `#8b5cf6` / `#6366f1` / lavender `#c2b4ff` brand accent, champagne gold `#d9cebe` for human-approval gold cards, sage `#a7c2ac` for running/verified states, coral `#f28a85` for stop/error states.
- Type: System CJK + Geist UI stack (`"Geist", "PingFang SC", "Microsoft YaHei UI", "Noto Sans CJK SC", system-ui, sans-serif`) and platform monospace for logs, diffs, and tabular counters.
- Keep: Violet/indigo topbar hairline and subtle workbench ambient wash are the product's intentional obsidian-violet brand identity (user confirmed 2026-12-03). Decorative context-wire dot grids and static permission cards were removed in favor of an auto-discovered context bar and Hallmark App-Screen Floor 0 FAIL layout. Dark-only theme on Desktop and Vessel Pod is intentional.
- Style: none

## Accepted
- `slop-gradient`: Obsidian-violet brand hairlines (`desktop/src/style.css`, `static/pod.css`) and subtle workbench ambient wash are Bridge's intentional brand color system; user confirmed 2026-12-03.
- `status-dot`: Kept only on live status indicators paired with visible Chinese status text and aria semantics (topbar connection/state pill, seat lights, vessel/net button states, live spinners); pure decorative dots (such as `.toast::before`) are removed.
- `decorative-pulse`: Kept only on active `running` / `checking` live session states and disabled under `prefers-reduced-motion: reduce`.
- Dark-only palette: Desktop (`color-scheme: dark`) and Vessel Pod (`data-theme="dark"`) ship dark-only by design; user confirmed 2026-12-03.

## Off limits
- Business logic, Tauri IPC command contracts, Proof-of-Work checks, and security confirmation dialogs (`#approval`, `#help-dialog`, `#cleanup-config`).
- Adding npm or Cargo dependencies (`Cargo.toml`, `package.json`, and lockfiles stay unchanged).
