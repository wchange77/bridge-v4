# v0.2.0 项目舱体验验收

基线：`d4165c1`（v0.1.0）。交付分支：`feat/oss-v020-pod-ux-and-unslop`。仅改动约定的前端文件、额外批准的五个遗留文件和两份记录。品牌 chart、扫描配置、既有复诊和 Cargo/npm 清单、锁文件不变。

- 项目舱与桌面共用拱桥标记；概览直接呈现最近分支、提交、待接单、最近一页可见话题数（最多 50），可进入分支与群聊。不把失败显示成 0。
- 首屏复制 `bridge-vessel-join-v1`；保留 `.vs-join-guide`、分项复制和手动文本。剪贴板只取当前项目的允许字段，不带设备令牌或本机路径字段，也不带其他项目。
- 五个弹窗的右上角 `×` 为 32×32 CSS px；与底栏取消、Esc 都不提交，并把焦点还给打开者。
- 追加批准的静态清理仅涉及 `static/app.css`、`static/app.js`、`static/curate.css`、`static/live.css`、`static/spider.css`；不靠新增扫描忽略项。
## 1. TypeScript 验收（退出 0）

```sh
cd desktop
node --experimental-test-coverage --test --test-coverage-lines=95 --test-coverage-branches=88 --test-coverage-include='src/*.ts' src/*.test.ts
```

```text
ℹ tests 57
ℹ suites 0
ℹ pass 57
ℹ fail 0
ℹ cancelled 0
ℹ skipped 0
ℹ todo 0
ℹ duration_ms 691.6351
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
ℹ  panel-logic.ts   | 100.00 |    98.17 |  100.00 |
ℹ  workbench.ts     | 100.00 |    91.32 |   98.41 |
ℹ ------------------------------------------------------------------
ℹ all files         | 100.00 |    94.96 |   98.36 |
ℹ ------------------------------------------------------------------
ℹ end of coverage report
```

## 2. 构建、离线预检和隐私门禁（均退出 0）

```sh
cd desktop
npm run build && node scripts/release-preflight.mjs --offline && node scripts/oss-privacy-check.mjs
```

```text
> bridge-v4-desktop@0.1.0 build
> tsc --noEmit && vite build

vite v8.4.0 building client environment for production...
transforming...
✓ 26 modules transformed.
rendering chunks...
computing gzip size...
dist/index.html                  42.33 kB │ gzip:  10.48 kB
dist/assets/index-DUc8En2R.css   49.29 kB │ gzip:  11.19 kB
dist/assets/index-BEyec3u7.js   447.28 kB │ gzip: 126.11 kB

✓ built in 217ms
```

预检 stdout 摘要（保留实际结果字段，省略逐包清单）；随后是含两份报告的全仓隐私门禁 stdout：

```json
{
  "passed": true,
  "app": {
    "name": "bridge-v4-desktop",
    "version": "0.1.0",
    "tauri": "2.13.0"
  },
  "evidence": {
    "offline": true,
    "targets": [
      "x86_64-unknown-linux-gnu",
      "x86_64-apple-darwin",
      "aarch64-apple-darwin",
      "x86_64-pc-windows-msvc",
      "x86_64-pc-windows-gnu"
    ],
    "npm_packages": 58,
    "lockfiles": {
      "cargo_sha256": "bff0a18e0268425401a07255cee9caaf93c20706bcc664beed4b606af10ba315",
      "npm_sha256": "ea054a268c4d764d475a5b3b6cf2fb69b1d78316575318c07e461d5b4afc2b72"
    }
  },
  "violations": 0,
  "bundled_cage": []
}
```

```json
{"schema":1,"operation":"oss-privacy-check","passed":true,"scanned_files":409,"approved_findings":501,"findings":[]}
```

## 3. Chromium 实跑（退出 0）

```sh
cd desktop
node src/ui-smoke.mjs
```

使用 Chromium 和隔离的本机夹具；无真实令牌和线上请求。三种关闭方式都走了键盘或点击回归。另在 320×450 CSS px 断言舰艇地址整个输入框位于底栏之上；修复前该断言失败。

| 视口 | 工作台 a11y 违规 | 项目舱入舰 a11y 违规 | 已点验弹窗 | 入舰最低对比度 |
|---:|---:|---:|---:|---:|
| 2560×1440 | 0 | 0 | 5 | 7.21 |
| 1920×1080 | 0 | 0 | 5 | 7.21 |
| 1440×900 | 0 | 0 | 5 | 7.21 |
| 1280×800 | 0 | 0 | 5 | 7.21 |
| 1024×768 | 0 | 0 | 5 | 7.21 |
| 390×844 | 0 | 0 | 5 | 7.21 |

stdout 关键字段：

```json
{
  "chromium": "153.0.8010.12",
  "lines": 50000,
  "files": 200,
  "messages": 2000,
  "chatRows": 60,
  "perf": {
    "mounted": 26,
    "maxFrameMs": 0.20000004768371582,
    "frames": 200,
    "maxRafGapMs": 13.5,
    "longTasks": 0
  },
  "desktopOnboarding": {
    "importedProjects": 2,
    "absentProxy": "idle",
    "offlineModelCalls": 0,
    "offlineIntentCalls": 0,
    "optInModelCalls": 1,
    "a11y": {
      "axNodes": 469,
      "controls": 22,
      "violations": 0
    }
  },
  "podStates": {
    "loading": true,
    "empty": true,
    "offlineRetry": true,
    "apiRetry": true,
    "partialRetry": true,
    "publishedBundle": true,
    "a11y": {
      "axNodes": 134,
      "controls": 16,
      "violations": 0
    }
  },
  "errors": [],
  "foreign": [],
  "unsafeDom": 0,
  "csp": 0
}
```

500 轮耐力测试通过脚本的泄漏判据（不是声称堆内存逐字节恒定）。预热后每 100 轮的原始快照：

```text
{"loops":500,"warmup":800,"heapGrowthStepKiB":4}
desktop: [{"heapKiB":4290,"documents":1,"nodes":2111,"jsEventListeners":165},{"heapKiB":4296,"documents":1,"nodes":2118,"jsEventListeners":165},{"heapKiB":4292,"documents":1,"nodes":2111,"jsEventListeners":165},{"heapKiB":4293,"documents":1,"nodes":2111,"jsEventListeners":165},{"heapKiB":4295,"documents":1,"nodes":2111,"jsEventListeners":165},{"heapKiB":4296,"documents":1,"nodes":2111,"jsEventListeners":165}]
pod: [{"heapKiB":841,"documents":1,"nodes":1382,"jsEventListeners":67},{"heapKiB":842,"documents":1,"nodes":1382,"jsEventListeners":67},{"heapKiB":841,"documents":1,"nodes":1382,"jsEventListeners":67},{"heapKiB":841,"documents":1,"nodes":1382,"jsEventListeners":67},{"heapKiB":841,"documents":1,"nodes":1382,"jsEventListeners":67},{"heapKiB":841,"documents":1,"nodes":1382,"jsEventListeners":67}]
```

额外运行 `node tools/test_core.mjs`，退出 0：

```text
前端新结构：html 转义、组件、26 个页面模块都对；M8 搬过来的页都画得出来
```

## 4. unslop-anything 全量回扫（两项退出 0）

版本 `3.4.1`，固定提交 `3f34aa62182b95a10b159a290d43c0446d472a64`；`$UNSLOP_SCRIPTS` 指该版本的脚本目录。

```sh
node "$UNSLOP_SCRIPTS/detect.js" static desktop/index.html desktop/src --platform web --json
```

```json
{
  "version": 1,
  "filesScanned": 76,
  "unreadable": [],
  "skipped": [],
  "findings": []
}
```

Playwright 加载同版本 `dom-probe.js`，每个实际渲染表面运行 `window.unslopProbe({ minTarget:24 })`。640px 使用 Chromium 的页面缩放 200%，浏览器返回 320×450 CSS px。以下为真实返回值的按宽度汇总：

```json
{
  "browser": "153.0.8010.12",
  "scope": [
    "calls-dialog",
    "handover-dialog",
    "net-dialog",
    "pod",
    "pod-join-guide",
    "preferences",
    "vessel-config",
    "workbench"
  ],
  "summary": [
    {
      "width": 375,
      "zoom": 1,
      "viewport": [
        375,
        812
      ],
      "scopedSamples": 8,
      "pageOverflow": 0,
      "clipped": 0,
      "contrastFailTotal": 0,
      "contrastUnchecked": 0,
      "smallText": 0,
      "noName": 0
    },
    {
      "width": 640,
      "zoom": 2,
      "viewport": [
        320,
        450
      ],
      "scopedSamples": 8,
      "pageOverflow": 0,
      "clipped": 0,
      "contrastFailTotal": 0,
      "contrastUnchecked": 0,
      "smallText": 0,
      "noName": 0
    },
    {
      "width": 768,
      "zoom": 1,
      "viewport": [
        768,
        900
      ],
      "scopedSamples": 8,
      "pageOverflow": 0,
      "clipped": 0,
      "contrastFailTotal": 0,
      "contrastUnchecked": 0,
      "smallText": 0,
      "noName": 0
    },
    {
      "width": 1280,
      "zoom": 1,
      "viewport": [
        1280,
        900
      ],
      "scopedSamples": 8,
      "pageOverflow": 0,
      "clipped": 0,
      "contrastFailTotal": 0,
      "contrastUnchecked": 0,
      "smallText": 0,
      "noName": 0
    },
    {
      "width": 1920,
      "zoom": 1,
      "viewport": [
        1920,
        900
      ],
      "scopedSamples": 8,
      "pageOverflow": 0,
      "clipped": 0,
      "contrastFailTotal": 0,
      "contrastUnchecked": 0,
      "smallText": 0,
      "noName": 0
    }
  ]
}
```

独立视觉盲审与边界见[复诊记录](../../.unslop-anything/visits/2026-12-03-1558-desktop-and-pod.md)。
