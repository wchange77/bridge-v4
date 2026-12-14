# Third-Party Notices & License Boundary

Bridge v4 is licensed under the **MIT License**. Its compiled server binaries (`bridge`, `vessel-intel`) and cross-platform Tauri 2 desktop application (`bridge-v4-desktop`, `cell-runner`) enforce a **zero GPL / LGPL / AGPL** dependency gate across all 5 Cargo targets and npm packages (verified by `desktop/scripts/release-preflight.mjs`).

## External Tools & Conceptual References

- **Tauri 2 / Rust / xterm.js / portable-pty**: MIT / Apache-2.0 licensed dependencies declared in `rust/Cargo.lock`, `desktop/src-tauri/Cargo.lock`, and `desktop/package-lock.json`.
- **Orca (`stablyai/orca`, MIT)**: Optional user-installed local Git worktree + terminal workflow integration.
- **Claude Cage (`Lee-xeo/Claude-Cage`)**: Never bundled in Bridge installers (`desktop/scripts/release-preflight.mjs` rejects any bundled Cage asset). The desktop UI only links to the official upstream release page for independent user installation.
- **TrendRadar Feeder (`tools/trend_radar_worker/`)**: Clean-room MIT external feeder client that posts sanitized public bulletins over HTTP (`brf_` token) without linking or bundling GPL TrendRadar code into Bridge binaries.
- **Batonbox (`ppch53/batonbox`, MIT) & Janus (`1in0511/janus-ai`, Apache-2.0)**: Conceptual references for constrained three-action review (`strike / comment / insert` + one-click strip) and SQLite `recall(id)` overflow spill while preserving prompt prefix stability.
- **Pecan Studio**: Dark obsidian three-pane multi-agent workbench UI inspiration (implemented from scratch using vanilla TypeScript, CSS, and safe DOM APIs with zero `innerHTML`).

## Companion playback

The desktop runtime pack includes modules from live2d-forge by Peng Xiao at revision `9eb9e81e11edf652daaf96eea818f60cf5421a24`. Bridge adds a WebGL 2 fallback and projects glasses, earrings and pins through the same pose as the character. The distribution contains K2D models, WebP images and browser runtime modules. The source artwork and layered editing projects are not required to play the models.

MIT License

Copyright (c) 2026 Peng Xiao

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
