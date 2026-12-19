# Third-Party Notices & License Boundary

The root [MIT license](LICENSE) covers the original Bridge code. Dependencies and redistributed components retain their own licenses.

## Crush desktop 1.0.2

The Electron desktop is an independently maintained derivative of [Cindy v0.1.184](https://github.com/makecindy/cindy/tree/v0.1.184). See [the Apache License 2.0](next/cindy/LICENSE), [upstream NOTICE](next/cindy/NOTICE), [changes and pinned source](next/cindy/README.md) and [build instructions](next/cindy/BUILD.md). Keep the license files and third-party notices supplied with each platform archive, including the Electron and Chromium notices. The historical Tauri desktop checks apply only to their own build inputs.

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


# Further acknowledgements and permission notices

## 1. 1molchuan / Trizano

- **Upstream Project**: `1molchuan/Trizano`
- **Upstream License**: GNU Affero General Public License v3.0 (AGPL-3.0)
- **Integration & Permission Notice**: Adapted components integrated into Bridge v4 (including Git safety guardrails / zero-pollution `untrackedDiff` patterns, macOS 103-byte Unix socket short-path fallback `sockpath`, and subsequent review/protocol designs) are incorporated **with explicit permission from the original author (`1molchuan`)** allowing combined development and integration into Bridge v4 with attribution preserved. No GPL/AGPL external package dependency is added to the Bridge v4 build graph.

---

## 2. wgytcdx / agent-console-oss

- **Upstream Project**: `wgytcdx/agent-console-oss`
- **License**: MIT License
- **Copyright**: Copyright (c) 2026 wgytcdx
- **Adapted Ideas**: Worktree protection & baseline sync patterns, uninspected-source review report detection, SHA-256 review packet digest binding, single-action deterministic guide state machine (`computeGuide`), and frontend review direction guardrails / forked confirmation modal locks.

---

## 3. juvnox / codex-worker-mcp

- **Upstream Project**: `juvnox/codex-worker-mcp`
- **License**: MIT License
- **Copyright**: Copyright (c) 2026 juvnox
- **Adapted Ideas**: Read-only reviewer call-chain self-falsification prompt discipline (`reviewer.toml`) and multi-turn `codex app-server` isolation patterns.

---

## 4. mindfn / hostlet

- **Upstream Project**: `mindfn/hostlet`
- **License**: MIT License
- **Copyright**: Copyright (c) 2026 mindfn
- **Adapted Ideas**: Cross-chunk streaming secret redaction with sliding tail prefix buffering (raw + `%XX` URL-encoded forms and error-chain redaction), POSIX fd-3 process-group watchdog & Windows `.cmd` argument guards, and approval CAS/TOCTOU invariants.

---

## 5. sandogeek / cursor-byok-next

- **Upstream Project**: `sandogeek/cursor-byok-next`
- **License**: MIT License
- **Copyright**: Copyright (c) 2026 sandogeek
- **Adapted Ideas**: Non-blocking telemetry ledger patterns, bounded replay stream hub (`OutputHub`), 5-level 365-day token heatmap & cache-reuse presentation, and prompt-prefix stability discipline (strictly applied to Bridge's own legal calls; zero BYOK/MITM/proxy code adopted).

---

## 6. luo0629 / agent-history-skills & agent-history-mcp

- **Upstream Project**: `luo0629/agent-history-skills` & `luo0629/agent-history-mcp`
- **License**: MIT License
- **Copyright**: Copyright (c) 2026 Neflibata (luo0629)
- **Adapted Ideas**: Head+Tail budgeted handover packing with exact `omitted_middle` recall hints, self-tool recursion filtering, cross-platform/worktree (`commondir`) canonical project key & deterministic unmatched project ID fallback, and mixed code/CJK tokenization algorithms (strictly applied to Bridge's own legal data; zero scanning of external agent private storage).

---

## MIT License Text (Applies to Projects 2–6 Above)

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
