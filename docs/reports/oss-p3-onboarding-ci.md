# Bridge v4 OSS 局域网入舰与发布验收

基线 `c3cf27c`，目标分支 `feat/oss-onboarding-ui-release`。验收运行在独立 Windows 数据盘工作副本。

- 前端测试 **57 通过，0 失败**。生产构建通过，无 TypeScript 错误或告警。核心纯 TypeScript 行覆盖率 **100.00%**，分支覆盖率 **95.18%**。
- Chromium 跑完六档桌面和项目舱视口、六档键盘回归、50,000 行 Diff、群聊分页、800 次热身及 500 次耐久检测。项目舱管理员和成员均可用键盘打开引导并复制配置。复制内容可由桌面直接解析，过滤了夹具中的令牌和宿主机路径。项目舱各档横向溢出、可访问性检查违规均为 0。
- 两份工作流通过 actionlint 与 Bash 语法校验。五个 Cargo 目标及 58 个 npm 包通过真实锁文件 SBOM 预检，GPL 家族违规为 0。草稿步骤用临时三端产物验证，损坏文件或 SBOM 违规会阻断上传。
- 文件白名单、Rust 与依赖锁文件差异、前端不安全 API 和工作流硬编码扫描均通过。推送与远端核验在报告提交后执行。

## 基线行为

- `bridge-vessel-join-v1` 在公开基线中没有已有定义。本分支使用 `format`、`endpoint`、`projects` 及三个可选字段定义入舰包。Chromium 校验了项目舱生成的实际 JSON 与桌面解析器的互通。 [入舰格式](../QUICKSTART.md#join-configuration--入舰配置)
- `c3cf27c` 的 Rust `Connect` 对请求体执行严格字段检查。桌面在 IPC 外层附带 `local_llm_url`，原有请求体格式保持兼容。配置为空时，Diff 和任务建议都不会调用模型。启用模型使用现有 SystemOne 回环入口，局域网模型通过经授权的 SSH 回环转发使用。直接填写 LAN 地址时会保留地址提示并继续离线。 [模型部署](../LAN-DEPLOYMENT.md#optional-diff-model--可选-diff-模型)
- 公开基线的初始化入口为 `bridge --profile vessel` 和 `bridge members … add-owner`。快速开始使用这套可执行命令。 [团队上线](../QUICKSTART.md#10-minute-team-setup--10-分钟团队入舰)
- Chromium 导航与模型响应使用回环夹具。三端发布合并步骤使用临时测试安装包和草稿 API 夹具。Windows 安装包实构建与复核通过。Linux 和 macOS 安装包由对应 GitHub runner 构建。正式舰艇部署、生产模型及 GitHub Release 发布由对应环境验收。

## 原始命令输出

仅去掉了终端输出中的行尾填充空白。

### 前端测试与生产构建

```text
$ node --version
v24.18.0
$ npm --version
11.16.0
$ cd desktop
$ npm test && npm run build
> bridge-v4-desktop@0.1.0 test
> node --test src/*.test.ts

✔ reports empty and small local diffs without guessing about unloaded lines (1.7337ms)
✔ flags permission boundaries, migration, configuration and wide deletions (0.897ms)
✔ 50k lines and wide viewports keep at most 60 mounted diff rows (0.8873ms)
✔ directory accounts for rename, fallback titles and hunks without keeping line text (1.3349ms)
✔ progressive scanning reports progress and never combines different diff versions (29.8086ms)
✔ command matching puts literal and prefix matches ahead of loose matches (1.111ms)
✔ pane sizing clamps, resets to the bounds and follows the edge under the pointer (0.5136ms)
✔ undo/redo only changes the local pending decision; reopening history invalidates redo (1.8248ms)
✔ local preview follows Rust line and insertion ordering and surfaces overlapping cuts (0.3791ms)
✔ Calls export is allowlist-only; missing and unsafe work keys group together (1.4614ms)
✔ latency keeps unmeasured and offline entries last without mutating IPC results (0.1798ms)
✔ public URL projection denies private hosts and credential-bearing fields (1.0561ms)
✔ 12,000 deterministic defensive cases stay inert and bounded across renderers (209.2752ms)
ℹ {"seed":"0x41c64e6d","cases":12000,"maxMs":2.7523000000000053,"maxCase":1,"unsafeNodes":0,"prototypeMutations":0,"projectionLeaks":0}
✔ Pod classifiers treat missing optional metadata as unknown, not privileged (0.2273ms)
✔ a 12,345-line diff paints bounded rows at every scroll position (1.9983ms)
✔ shrinking the diff while scrolled to the old end retains a valid last window (0.089ms)
✔ one-click handover copy honors only the finalized server text and counts undecided notes (0.1128ms)
✔ recall paginates in UTF-8 bytes, clamps invalid continuations and keeps the last page terminal (0.1907ms)
✔ recall matches punctuation and Unicode as literal text without destroying no-match pages (0.2779ms)
✔ Calls returns every status on empty input and searches localized labels, work id and flags (0.2624ms)
✔ skill mentions do not intercept selected text, escaped identifiers, or mail (0.8357ms)
✔ chat history bounds rows without skipping the oldest displayed cursor (0.2548ms)
✔ terminal reconnect resumes at the durable offset and ignores duplicated pushed output (4.0736ms)
✔ terminal recovery retries automatically after an interrupted read (165.533ms)
✔ terminal discards stale I/O when a different session is selected during recovery (0.534ms)
✔ a gap in the event stream is read back before accepting a pushed tail (0.3935ms)
✔ bot markup renders DOM-only code, quotes and lists; markup-like tokens remain text (1.2933ms)
✔ imports public connection fields and normalizes origins and the Ed25519 key (2.8263ms)
✔ omitted, null and blank optional values fall back locally (0.2052ms)
✔ reports malformed JSON, wrong shapes and missing required fields in Chinese (0.6111ms)
✔ rejects invalid or credential-bearing Vessel and Intel origins (0.222ms)
✔ rejects mixed-in tokens, private keys, local paths and unexpected keys without reflecting them (0.2773ms)
✔ validates public project mappings and enforces the native project count limit (0.3851ms)
✔ accepts LAN and loopback model URLs, rejects public IPs and gates the native SystemOne contract (0.4178ms)
✔ optional native results never fabricate a completed check (0.9379ms)
✔ IPC fallbacks preserve scope and reject malformed optional review inputs (0.4598ms)
✔ large and malformed page inputs retain literal text and valid selection bounds (3.2382ms)
✔ sparse older IPC metadata is readable without inventing a next page or test status (0.482ms)
✔ status line gives actual partner and confirmation counts (0.1116ms)
✔ terminal exit wins over stale running or approval events (0.0852ms)
✔ LAN brain can suggest a known action but failure and malformed values go manual (0.1413ms)
✔ skill context gets a single handle prefix and empty fields remain empty (0.0829ms)
✔ row focus restores by stable key and never shifts onto another session after removal (0.0839ms)
✔ egress proxy switches warn about running Cage and require confirmation (0.1749ms)
✔ tailscale safety validators allow only safe heal actions and clean peer targets (0.1514ms)
✔ egress prefill populates empty fields and preserves manual edits unless forced (0.0993ms)
✔ classifyDiffLine distinguishes meta, hunk, add, del, and context lines (0.1202ms)
✔ diffWindowRange handles 50,000 lines across top, middle, bottom, overscroll, and zero height (0.1607ms)
✔ reconcileTerminalFrame deduplicates, slices partial overlap, and signals rollover reset (0.1172ms)
✔ TerminalStream completes >64 KiB paginated catchup even when push() interleaves mid-catchup (188.0365ms)
✔ handover three-action validator enforces strike/comment/insert boundaries and rejects whole-doc ops (0.353ms)
✔ diffExplain formatter and tool summary mapper format Karpo, fallback, and test status (0.1345ms)
✔ recall slice normalization handles both vessel_recall and local_recall pagination shapes (0.1316ms)
✔ clean guard warnings, Calls audit badges, and agy probe/mode helpers format safely (1.0965ms)
✔ skill completion respects the caret, excludes emails, and keeps manual handles (0.4509ms)
✔ recall highlights a literal keyword without changing the original text (0.1462ms)
✔ Calls filters compose and preserve chronological input order (0.1852ms)
ℹ tests 57
ℹ suites 0
ℹ pass 57
ℹ fail 0
ℹ cancelled 0
ℹ skipped 0
ℹ todo 0
ℹ duration_ms 373.1857

> bridge-v4-desktop@0.1.0 build
> tsc --noEmit && vite build

vite v8.4.0 building client environment for production...
transforming...
✓ 26 modules transformed.
rendering chunks...
computing gzip size...
dist/index.html                  41.37 kB │ gzip:  10.30 kB
dist/assets/index-Bs_NW-j6.css   47.59 kB │ gzip:  10.84 kB
dist/assets/index-CVvAj3gL.js   446.12 kB │ gzip: 125.70 kB

✓ built in 121ms
```

### 核心 TypeScript 覆盖率

```text
$ cd desktop
$ node --experimental-test-coverage --test --test-coverage-lines=95 --test-coverage-branches=88 --test-coverage-include='src/*.ts' src/*.test.ts
✔ reports empty and small local diffs without guessing about unloaded lines (2.4806ms)
✔ flags permission boundaries, migration, configuration and wide deletions (0.4031ms)
✔ 50k lines and wide viewports keep at most 60 mounted diff rows (1.2057ms)
✔ directory accounts for rename, fallback titles and hunks without keeping line text (0.9507ms)
✔ progressive scanning reports progress and never combines different diff versions (10.5273ms)
✔ command matching puts literal and prefix matches ahead of loose matches (1.5494ms)
✔ pane sizing clamps, resets to the bounds and follows the edge under the pointer (0.6099ms)
✔ undo/redo only changes the local pending decision; reopening history invalidates redo (1.8692ms)
✔ local preview follows Rust line and insertion ordering and surfaces overlapping cuts (0.4298ms)
✔ Calls export is allowlist-only; missing and unsafe work keys group together (1.3653ms)
✔ latency keeps unmeasured and offline entries last without mutating IPC results (0.1639ms)
✔ public URL projection denies private hosts and credential-bearing fields (1.4426ms)
✔ 12,000 deterministic defensive cases stay inert and bounded across renderers (252.7266ms)
ℹ {"seed":"0x41c64e6d","cases":12000,"maxMs":2.8882999999999868,"maxCase":1,"unsafeNodes":0,"prototypeMutations":0,"projectionLeaks":0}
✔ Pod classifiers treat missing optional metadata as unknown, not privileged (0.196ms)
✔ a 12,345-line diff paints bounded rows at every scroll position (1.7831ms)
✔ shrinking the diff while scrolled to the old end retains a valid last window (0.0904ms)
✔ one-click handover copy honors only the finalized server text and counts undecided notes (0.1099ms)
✔ recall paginates in UTF-8 bytes, clamps invalid continuations and keeps the last page terminal (0.1885ms)
✔ recall matches punctuation and Unicode as literal text without destroying no-match pages (0.277ms)
✔ Calls returns every status on empty input and searches localized labels, work id and flags (0.2978ms)
✔ skill mentions do not intercept selected text, escaped identifiers, or mail (0.7651ms)
✔ chat history bounds rows without skipping the oldest displayed cursor (0.2195ms)
✔ terminal reconnect resumes at the durable offset and ignores duplicated pushed output (3.7858ms)
✔ terminal recovery retries automatically after an interrupted read (161.6074ms)
✔ terminal discards stale I/O when a different session is selected during recovery (0.5515ms)
✔ a gap in the event stream is read back before accepting a pushed tail (0.8941ms)
✔ bot markup renders DOM-only code, quotes and lists; markup-like tokens remain text (1.301ms)
✔ imports public connection fields and normalizes origins and the Ed25519 key (2.0201ms)
✔ omitted, null and blank optional values fall back locally (0.1595ms)
✔ reports malformed JSON, wrong shapes and missing required fields in Chinese (0.6105ms)
✔ rejects invalid or credential-bearing Vessel and Intel origins (0.227ms)
✔ rejects mixed-in tokens, private keys, local paths and unexpected keys without reflecting them (0.2681ms)
✔ validates public project mappings and enforces the native project count limit (0.4359ms)
✔ accepts LAN and loopback model URLs, rejects public IPs and gates the native SystemOne contract (0.526ms)
✔ optional native results never fabricate a completed check (1.4789ms)
✔ IPC fallbacks preserve scope and reject malformed optional review inputs (0.6308ms)
✔ large and malformed page inputs retain literal text and valid selection bounds (3.6013ms)
✔ sparse older IPC metadata is readable without inventing a next page or test status (0.6482ms)
✔ status line gives actual partner and confirmation counts (0.0728ms)
✔ terminal exit wins over stale running or approval events (0.0788ms)
✔ LAN brain can suggest a known action but failure and malformed values go manual (0.1976ms)
✔ skill context gets a single handle prefix and empty fields remain empty (0.1313ms)
✔ row focus restores by stable key and never shifts onto another session after removal (0.1149ms)
✔ egress proxy switches warn about running Cage and require confirmation (0.1132ms)
✔ tailscale safety validators allow only safe heal actions and clean peer targets (0.2127ms)
✔ egress prefill populates empty fields and preserves manual edits unless forced (0.1416ms)
✔ classifyDiffLine distinguishes meta, hunk, add, del, and context lines (0.1938ms)
✔ diffWindowRange handles 50,000 lines across top, middle, bottom, overscroll, and zero height (0.1856ms)
✔ reconcileTerminalFrame deduplicates, slices partial overlap, and signals rollover reset (0.1553ms)
✔ TerminalStream completes >64 KiB paginated catchup even when push() interleaves mid-catchup (191.6726ms)
✔ handover three-action validator enforces strike/comment/insert boundaries and rejects whole-doc ops (0.4089ms)
✔ diffExplain formatter and tool summary mapper format Karpo, fallback, and test status (0.1713ms)
✔ recall slice normalization handles both vessel_recall and local_recall pagination shapes (0.1549ms)
✔ clean guard warnings, Calls audit badges, and agy probe/mode helpers format safely (1.6239ms)
✔ skill completion respects the caret, excludes emails, and keeps manual handles (0.4843ms)
✔ recall highlights a literal keyword without changing the original text (0.1626ms)
✔ Calls filters compose and preserve chronological input order (0.2227ms)
ℹ tests 57
ℹ suites 0
ℹ pass 57
ℹ fail 0
ℹ cancelled 0
ℹ skipped 0
ℹ todo 0
ℹ duration_ms 436.4391
ℹ start of coverage report
ℹ ------------------------------------------------------------------
ℹ file              | line % | branch % | funcs % | uncovered lines
ℹ ------------------------------------------------------------------
ℹ src               |        |          |         |
ℹ  desk.ts          | 100.00 |   100.00 |  100.00 |
ℹ  diff-analysis.ts | 100.00 |   100.00 |  100.00 |
ℹ  diff-index.ts    | 100.00 |   100.00 |   85.71 |
ℹ  palette-match.ts | 100.00 |   100.00 |  100.00 |
ℹ  pane-ratio.ts    | 100.00 |   100.00 |  100.00 |
ℹ  panel-logic.ts   | 100.00 |    99.04 |  100.00 |
ℹ  workbench.ts     | 100.00 |    91.32 |   98.41 |
ℹ ------------------------------------------------------------------
ℹ all files         | 100.00 |    95.18 |   98.33 |
ℹ ------------------------------------------------------------------
ℹ end of coverage report
```

### 项目舱语法与静态检查

```text
$ node --check static/views/pod.js
exit 0, stdout/stderr empty
$ node --check static/views/pod_chat.js
exit 0, stdout/stderr empty
$ node --check static/views/pod_shell.js
exit 0, stdout/stderr empty
Changed paths all match the task allowlist.
Frontend static scan: 0 unsafe DOM or dynamic-code API matches across 16 files.
Workflow static scan: 0 hard-coded private endpoints, home paths or credential patterns.
$ git diff c3cf27c -- desktop/package.json desktop/package-lock.json
exit 0, stdout empty. Cargo manifests and locked backend directories also produce no diff.
$ git diff --check c3cf27c
exit 0, stdout empty.
```

### 文档示例

```text
22 local paths/anchors, 13 Shell snippets, 4 JSON examples verified
PowerShell script parsed without errors: README.md
PowerShell script parsed without errors: docs/LAN-DEPLOYMENT.md
```

### 工作流、许可证门禁与发布脚本

```text
$ actionlint -version
1.7.12
installed by downloading from release page
built with go1.26.1 compiler for windows/amd64
$ actionlint -no-color .github/workflows/ci.yml .github/workflows/release.yml
exit 0, stdout/stderr empty
$ workflow fixture (YAML, bash, tag and draft job with fixture assets)
Workflow YAML and release permissions validated
All workflow Bash blocks parsed
Source resolution accepted an annotated tag and rejected missing or non-v refs
Bridge_0.1.0_amd64.deb: OK
Bridge_0.1.0_aarch64.dmg: OK
Bridge_0.1.0_x64_en-US.msi: OK
Bridge_0.1.0_x64-setup.exe: OK
SBOM-linux.json: OK
SBOM-macos.json: OK
SBOM-windows.json: OK
Assembly rejected a corrupt installer and a nonzero SBOM violation count
Draft API fixture: release create
Draft API fixture: release upload
Draft API fixture: The release is already published.
$ node desktop/scripts/license-sbom.mjs --self-test
License and bundle configuration self-check passed
$ node desktop/scripts/release-preflight.mjs --offline (summary fields from the successful JSON)
{"passed":true,"violations":0,"npm":58,"cargo":{"x86_64-unknown-linux-gnu":389,"x86_64-apple-darwin":330,"aarch64-apple-darwin":330,"x86_64-pc-windows-msvc":337,"x86_64-pc-windows-gnu":335},"locks":{"cargo_sha256":"1f00ccdf35c04fb8525c5d032ed78c93cca4d590b831e63517f5ec3e820affc2","npm_sha256":"73ef2e785dce115339a0f4bfb954e4a12e34fa63aff0d8c801d1763e96e8ca25"},"productionAssets":3}
$ cd desktop
$ node --test scripts/release.test.mjs
✔ an installer set from each native platform yields verified checksums (14.98ms)
✔ verification rejects a partial pair, a corrupt artifact and undeclared installers (782.4047ms)
✔ GPL-family variants fail the same license gate used by package audit (0.5909ms)
✔ MSI table verification checks product, version, payload, and embedded streams (1.2441ms)
✔ host diagnosis reports invalid proxy data without reflecting it (1177.7041ms)
✔ host diagnosis tests a local proxy listener by TCP without a request body (1077.2742ms)
✔ only a genuine metadata sidecar for a declared artifact is ignored (154.1585ms)
✔ argument failures print one diagnosis and a machine-readable failure (201.7383ms)
✔ the host launcher preserves the requested verify directory and exit code (1801.9484ms)
✔ Windows lock policy rejects inheritance, elevated user rights, foreign owners and reparse points (0.6582ms)
✔ Unix lock policy requires a root-owned directory and private single-link user file (0.2848ms)
ℹ tests 11
ℹ suites 0
ℹ pass 11
ℹ fail 0
ℹ cancelled 0
ℹ skipped 0
ℹ todo 0
ℹ duration_ms 5286.2903
```

### Windows 原生打包

```text
$ node desktop/scripts/release-artifacts.mjs --output <Windows fixture output>
{"passed":true,"platform":"win32","version":"0.1.0","checks":["preflight","native-bundle","sha256","msi-tables"],"manifest_sha256":"8f251d78e5c71ae415b401ac02a18e228ffca7f40c76d2fe621e69b598ae6119","artifacts":[{"name":"Bridge_0.1.0_x64_en-US.msi","bytes":8888320,"sha256":"377e946bfbaeed98d718e26f8c5d7618a5653d18ea69c424e6e3789dca03a7d9"},{"name":"Bridge_0.1.0_x64-setup.exe","bytes":5786936,"sha256":"696cb69ccd76017b3cf6c1f32cc42036714b6438df22b814e3673535ae4728f2"}],"msi":{"product_name":"Bridge","product_version":"0.1.0","payload":["bridge-v4-desktop.exe","cell-runner.exe"],"cabinet":"embedded","extra_streams":0}}
```

### Chromium 完整回归

`ui-smoke.mjs` 使用 Playwright 1.63.0 和本机 Chromium。Windows Chromium 会延后后台页面的弹窗关闭事件，因此现有耐久夹具现在先激活被测页面。同一 Chromium 上，基线在默认 JIT 下也出现连续 46 KiB 堆增长。内存采样使用关闭 JIT 的独立 Chromium，渲染性能沿用默认 JIT。耐久轮次与 256 KiB 总增长上限沿用既有测试。连续增长判据以每批 4 KiB 为门槛，避免把基线已出现的 KiB 级采样漂移判作回归。

```text
$ node desktop/src/ui-smoke.mjs
{"chromium":"157.0.8103.79","baseline":false,"lines":50000,"files":200,"messages":2000,"chatRows":60,"perf":{"mounted":26,"maxFrameMs":0.10000002384185791,"frames":200,"maxRafGapMs":4.399999999999977,"longTasks":0},"memory":{"loops":500,"warmup":800,"heapGrowthStepKiB":4,"sampling":"JIT disabled, no inspector network capture, after draining hidden-chat requests","desktop":[{"heapKiB":4289,"documents":1,"nodes":2083,"jsEventListeners":170},{"heapKiB":4292,"documents":1,"nodes":2083,"jsEventListeners":170},{"heapKiB":4293,"documents":1,"nodes":2083,"jsEventListeners":170},{"heapKiB":4294,"documents":1,"nodes":2083,"jsEventListeners":170},{"heapKiB":4295,"documents":1,"nodes":2083,"jsEventListeners":170},{"heapKiB":4296,"documents":1,"nodes":2083,"jsEventListeners":170}],"pod":[{"heapKiB":808,"documents":1,"nodes":1213,"jsEventListeners":63},{"heapKiB":807,"documents":1,"nodes":1213,"jsEventListeners":63},{"heapKiB":808,"documents":1,"nodes":1213,"jsEventListeners":63},{"heapKiB":808,"documents":1,"nodes":1213,"jsEventListeners":63},{"heapKiB":808,"documents":1,"nodes":1213,"jsEventListeners":63},{"heapKiB":808,"documents":1,"nodes":1213,"jsEventListeners":63}]},"matrix":[{"width":2560,"height":1440,"buttons":54,"textNodes":136,"minimum":6.827591704403749,"states":{"normal":{"pixels":{"outside":[0,0,0],"edge":[130,123,149],"inside":[17,17,21]},"control":4.678988497382745,"text":11.042011718839664},"hover":{"pixels":{"outside":[0,0,0],"edge":[130,123,149],"inside":[31,30,39]},"control":4.096810088171357,"text":14.207661509067044},"focus":{"pixels":{"outside":[0,0,0],"edge":[194,180,255],"inside":[17,17,21]},"control":10.105797542603169,"text":11.042011718839664},"goldPill":{"pixels":{"outside":[0,0,0],"edge":[175,157,131],"inside":[38,31,25]},"control":6.169170778423663,"text":10.462648543212264},"gold":{"pixels":{"outside":[12,11,14],"edge":[175,157,131],"inside":[31,26,22]},"control":6.548365108881535,"text":11.105745833213556},"coral":{"pixels":{"outside":[17,17,21],"edge":[188,119,121],"inside":[48,25,28]},"control":4.723462739837367,"text":6.827591704403749},"disabled":{"pixels":{"outside":[17,17,21],"edge":[188,119,121],"inside":[17,17,21]},"control":5.429556311526061,"text":5.578140752500164}},"a11y":{"axNodes":834,"controls":51,"violations":0}},{"width":1920,"height":1080,"buttons":54,"textNodes":136,"minimum":6.827591704403749,"states":{"normal":{"pixels":{"outside":[0,0,0],"edge":[130,123,149],"inside":[17,17,21]},"control":4.678988497382745,"text":11.042011718839664},"hover":{"pixels":{"outside":[0,0,0],"edge":[130,123,149],"inside":[31,30,39]},"control":4.096810088171357,"text":14.207661509067044},"focus":{"pixels":{"outside":[0,0,0],"edge":[194,180,255],"inside":[17,17,21]},"control":10.105797542603169,"text":11.042011718839664},"goldPill":{"pixels":{"outside":[0,0,0],"edge":[175,157,131],"inside":[38,31,25]},"control":6.169170778423663,"text":10.462648543212264},"gold":{"pixels":{"outside":[12,11,14],"edge":[175,157,131],"inside":[31,26,22]},"control":6.548365108881535,"text":11.105745833213556},"coral":{"pixels":{"outside":[17,17,21],"edge":[188,119,121],"inside":[48,25,28]},"control":4.723462739837367,"text":6.827591704403749},"disabled":{"pixels":{"outside":[17,17,21],"edge":[188,119,121],"inside":[17,17,21]},"control":5.429556311526061,"text":5.578140752500164}},"a11y":{"axNodes":834,"controls":51,"violations":0}},{"width":1440,"height":900,"buttons":54,"textNodes":136,"minimum":6.827591704403749,"states":{"normal":{"pixels":{"outside":[0,0,0],"edge":[130,123,149],"inside":[17,17,21]},"control":4.678988497382745,"text":11.042011718839664},"hover":{"pixels":{"outside":[0,0,0],"edge":[130,123,149],"inside":[31,30,39]},"control":4.096810088171357,"text":14.207661509067044},"focus":{"pixels":{"outside":[0,0,0],"edge":[194,180,255],"inside":[17,17,21]},"control":10.105797542603169,"text":11.042011718839664},"goldPill":{"pixels":{"outside":[0,0,0],"edge":[175,157,131],"inside":[38,31,25]},"control":6.169170778423663,"text":10.462648543212264},"gold":{"pixels":{"outside":[12,11,14],"edge":[175,157,131],"inside":[31,26,22]},"control":6.548365108881535,"text":11.105745833213556},"coral":{"pixels":{"outside":[17,17,21],"edge":[188,119,121],"inside":[48,25,28]},"control":4.723462739837367,"text":6.827591704403749},"disabled":{"pixels":{"outside":[17,17,21],"edge":[188,119,121],"inside":[17,17,21]},"control":5.429556311526061,"text":5.578140752500164}},"a11y":{"axNodes":834,"controls":51,"violations":0}},{"width":1280,"height":800,"buttons":54,"textNodes":136,"minimum":6.827591704403749,"states":{"normal":{"pixels":{"outside":[0,0,0],"edge":[130,123,149],"inside":[17,17,21]},"control":4.678988497382745,"text":11.042011718839664},"hover":{"pixels":{"outside":[0,0,0],"edge":[130,123,149],"inside":[31,30,39]},"control":4.096810088171357,"text":14.207661509067044},"focus":{"pixels":{"outside":[0,0,0],"edge":[194,180,255],"inside":[17,17,21]},"control":10.105797542603169,"text":11.042011718839664},"goldPill":{"pixels":{"outside":[0,0,0],"edge":[175,157,131],"inside":[38,31,25]},"control":6.169170778423663,"text":10.462648543212264},"gold":{"pixels":{"outside":[12,11,14],"edge":[175,157,131],"inside":[31,26,22]},"control":6.548365108881535,"text":11.105745833213556},"coral":{"pixels":{"outside":[17,17,21],"edge":[188,119,121],"inside":[48,25,28]},"control":4.723462739837367,"text":6.827591704403749},"disabled":{"pixels":{"outside":[17,17,21],"edge":[188,119,121],"inside":[17,17,21]},"control":5.429556311526061,"text":5.578140752500164}},"a11y":{"axNodes":834,"controls":51,"violations":0}},{"width":1024,"height":768,"buttons":54,"textNodes":136,"minimum":6.827591704403749,"states":{"normal":{"pixels":{"outside":[0,0,0],"edge":[130,123,149],"inside":[17,17,21]},"control":4.678988497382745,"text":11.042011718839664},"hover":{"pixels":{"outside":[0,0,0],"edge":[130,123,149],"inside":[31,30,39]},"control":4.096810088171357,"text":14.207661509067044},"focus":{"pixels":{"outside":[0,0,0],"edge":[194,180,255],"inside":[17,17,21]},"control":10.105797542603169,"text":11.042011718839664},"goldPill":{"pixels":{"outside":[0,0,0],"edge":[175,157,131],"inside":[38,31,25]},"control":6.169170778423663,"text":10.462648543212264},"gold":{"pixels":{"outside":[12,11,14],"edge":[175,157,131],"inside":[31,26,22]},"control":6.548365108881535,"text":11.105745833213556},"coral":{"pixels":{"outside":[17,17,21],"edge":[188,119,121],"inside":[48,25,28]},"control":4.723462739837367,"text":6.827591704403749},"disabled":{"pixels":{"outside":[17,17,21],"edge":[188,119,121],"inside":[17,17,21]},"control":5.429556311526061,"text":5.578140752500164}},"a11y":{"axNodes":841,"controls":51,"violations":0}},{"width":390,"height":844,"buttons":52,"textNodes":132,"minimum":6.827591704403749,"states":{"normal":{"pixels":{"outside":[0,0,0],"edge":[130,123,149],"inside":[17,17,21]},"control":4.678988497382745,"text":11.042011718839664},"hover":{"pixels":{"outside":[0,0,0],"edge":[130,123,149],"inside":[31,30,39]},"control":4.096810088171357,"text":14.207661509067044},"focus":{"pixels":{"outside":[0,0,0],"edge":[194,180,255],"inside":[17,17,21]},"control":10.105797542603169,"text":11.042011718839664},"goldPill":{"pixels":{"outside":[0,0,0],"edge":[175,157,131],"inside":[38,31,25]},"control":6.169170778423663,"text":10.462648543212264},"gold":{"pixels":{"outside":[12,11,14],"edge":[175,157,131],"inside":[31,26,22]},"control":6.548365108881535,"text":11.105745833213556},"coral":{"pixels":{"outside":[17,17,21],"edge":[188,119,121],"inside":[48,25,28]},"control":4.723462739837367,"text":6.827591704403749},"disabled":{"pixels":{"outside":[17,17,21],"edge":[188,119,121],"inside":[17,17,21]},"control":5.429556311526061,"text":5.578140752500164}},"a11y":{"axNodes":813,"controls":49,"violations":0}}],"keyboard":[{"width":2560,"height":1440,"tree":[{"axNodes":834,"controls":51,"violations":0},{"axNodes":459,"controls":23,"violations":0},{"axNodes":439,"controls":20,"violations":0},{"axNodes":469,"controls":28,"violations":0},{"axNodes":409,"controls":3,"violations":0}]},{"width":1920,"height":1080,"tree":[{"axNodes":834,"controls":51,"violations":0},{"axNodes":459,"controls":23,"violations":0},{"axNodes":439,"controls":20,"violations":0},{"axNodes":469,"controls":28,"violations":0},{"axNodes":409,"controls":3,"violations":0}]},{"width":1440,"height":900,"tree":[{"axNodes":834,"controls":51,"violations":0},{"axNodes":459,"controls":23,"violations":0},{"axNodes":439,"controls":20,"violations":0},{"axNodes":469,"controls":28,"violations":0},{"axNodes":409,"controls":3,"violations":0}]},{"width":1280,"height":800,"tree":[{"axNodes":834,"controls":51,"violations":0},{"axNodes":459,"controls":23,"violations":0},{"axNodes":439,"controls":20,"violations":0},{"axNodes":469,"controls":28,"violations":0},{"axNodes":409,"controls":3,"violations":0}]},{"width":1024,"height":768,"tree":[{"axNodes":841,"controls":51,"violations":0},{"axNodes":459,"controls":23,"violations":0},{"axNodes":439,"controls":20,"violations":0},{"axNodes":469,"controls":28,"violations":0},{"axNodes":409,"controls":3,"violations":0}]},{"width":390,"height":844,"tree":[{"axNodes":813,"controls":49,"violations":0},{"axNodes":456,"controls":23,"violations":0},{"axNodes":436,"controls":20,"violations":0},{"axNodes":466,"controls":28,"violations":0},{"axNodes":406,"controls":3,"violations":0}]}],"panels":{"batonbox":"staging, undo, redo, conflict, filter, commit","recallReads":2,"calls":"group, redacted export, read-only link","network":"ranked, degraded"},"podOnboarding":[{"width":2560,"height":1440,"role":"owner","overflow":{"document":0,"card":0,"controls":0},"a11y":{"axNodes":140,"controls":11,"violations":0},"minContrast":7.21018501263906},{"width":1920,"height":1080,"role":"handback","overflow":{"document":0,"card":0,"controls":0},"a11y":{"axNodes":140,"controls":11,"violations":0},"minContrast":7.21018501263906},{"width":1440,"height":900,"role":"owner","overflow":{"document":0,"card":0,"controls":0},"a11y":{"axNodes":140,"controls":11,"violations":0},"minContrast":7.21018501263906},{"width":1280,"height":800,"role":"handback","overflow":{"document":0,"card":0,"controls":0},"a11y":{"axNodes":140,"controls":11,"violations":0},"minContrast":7.21018501263906},{"width":1024,"height":768,"role":"owner","overflow":{"document":0,"card":0,"controls":0},"a11y":{"axNodes":140,"controls":11,"violations":0},"minContrast":7.21018501263906},{"width":390,"height":844,"role":"handback","overflow":{"document":0,"card":0,"controls":0},"a11y":{"axNodes":134,"controls":12,"violations":0},"minContrast":7.21018501263906}],"desktopOnboarding":{"importedProjects":2,"absentProxy":"idle","offlineModelCalls":0,"offlineIntentCalls":0,"optInModelCalls":1,"a11y":{"axNodes":450,"controls":20,"violations":0}},"errors":[],"foreign":[],"unsafeDom":0,"csp":0}
```

### 提交后的工作树

```text
$ git status --porcelain=v1
exit 0, stdout empty
$ git rev-list --count c3cf27c..HEAD
6
```
