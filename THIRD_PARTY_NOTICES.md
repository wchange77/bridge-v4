# Third-Party Notices & License Boundary

Bridge v4 is licensed under the **MIT License**. Its compiled server binaries (`bridge`, `vessel-intel`) and cross-platform Tauri 2 desktop application (`bridge-v4-desktop`, `cell-runner`) enforce a **zero GPL / LGPL / AGPL** dependency gate across all 5 Cargo targets and npm packages (verified by `desktop/scripts/release-preflight.mjs`).

## External Tools & Conceptual References

- **Tauri 2 / Rust / xterm.js / portable-pty**: MIT / Apache-2.0 licensed dependencies declared in `rust/Cargo.lock`, `desktop/src-tauri/Cargo.lock`, and `desktop/package-lock.json`.
- **Orca (`stablyai/orca`, MIT)**: Optional user-installed local Git worktree + terminal workflow integration.
- **Claude Cage (`Lee-xeo/Claude-Cage`)**: Never bundled in Bridge installers (`desktop/scripts/release-preflight.mjs` rejects any bundled Cage asset). The desktop UI only links to the official upstream release page for independent user installation.
- **TrendRadar Feeder (`tools/trend_radar_worker/`)**: Clean-room MIT external feeder client that posts sanitized public bulletins over HTTP (`brf_` token) without linking or bundling GPL TrendRadar code into Bridge binaries.
- **Batonbox (`ppch53/batonbox`, MIT) & Janus (`1in0511/janus-ai`, Apache-2.0)**: Conceptual references for constrained three-action review (`strike / comment / insert` + one-click strip) and SQLite `recall(id)` overflow spill while preserving prompt prefix stability.
- **Pecan Studio**: Dark obsidian three-pane multi-agent workbench UI inspiration (implemented from scratch using vanilla TypeScript, CSS, and safe DOM APIs with zero `innerHTML`).
