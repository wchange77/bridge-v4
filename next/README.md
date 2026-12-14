# 舰桥和舰艇 · 0.5.0

打开舰桥就可以从对话开始。选择本机模型，或者点击 Gemini、ChatGPT、Claude 网页按钮在同一个窗口打开侧栏。网页和本机 CLI 各自使用自己的账号与服务，额度由服务方决定。选中网页正文，点地址栏右侧的书签加号，预览后确认保存到本机对话库。

舰桥桌面和舰艇面板都基于 Cindy v0.1.174 的公共源码，无需 Cindy 账号。「舰艇」直接打开授权工作区。「本机工具」按可用性展示终端入口，Claude Cage、ReClaude 与 Claude Code 各自保留原有登录环境。Orca 可在内置终端查询状态。系统识别到 Codex Desktop 时，可单独打开该原生应用。

## 安装独立插件

在仓库根目录执行以下命令，需要 Python 3.9+。

```sh
python3 -B next/pack.py
```

在舰桥开发版或兼容的 Cindy v0.1.174 上选择「插件 → 添加插件 → 从文件安装」，从 `next/out/` 挑选所需的 `.cindy` 包。除对话库外，其余包使用本机 Node 进程，请在安装对话框核对来源和权限。可以分别停用或卸载。

| 插件 | 现在可以做什么 |
|---|---|
| [舰艇](plugins/vessel/README.md) | 使用已有设备绑定直接查询项目、权限与在线设备，Mac 仅返回摘要 |
| [对话库](plugins/history/README.md) | 选择网页正文或任务选文，确认保存、检索、去重 |
| [Gemini CLI](plugins/agents/README.md) | 按需检测并转接本机 `gemini --acp` |
| [Antigravity CLI](plugins/agents/README.md) | 独立转接 `agy acp` |
| [DeepSeek Harness](plugins/agents/README.md) | 按本机版本使用 `dsh --profile acp` 或已声明的 `dsh acp` 子命令 |
| [Claude 本机入口](plugins/agents/README.md) | 检查 Cage、ReClaude、Claude、FFSB 的安装入口，提供原生命令提示。还不能接管已有会话 |

引擎插件不安装第三方工具。原有 Codex 与 Claude 能力仍由宿主提供。插件清单不向模型添加通用工具。对话库的三个操作只向插件页面开放。没有启用整页采集、自动上传或跨设备同步。

## 在 Ubuntu 准备个人版源码

准备 Git、Git LFS、Node.js 22.13+ 和 pnpm 11.28.9。在仓库根目录执行以下命令。首次需要下载公共源码、依赖和平台资源。

```sh
node next/cindy/prepare.mjs
(
  cd next/.work/cindy
  git lfs pull --include="apps/desktop/native/sqlite-vec/linux-x64/vec0.so"
  pnpm install --frozen-lockfile
)
bash next/cindy/desktop.sh
```

示例使用 Linux x64。其他平台需要对应的原生依赖，当前尚未在这些平台完成集成测试。准备脚本校验上游提交和应用补丁后的 Git 树，禁止向上游推送。二次运行会核对已有文件，遇到本地编辑会停止，不会重置工作区。开发时直接执行启动脚本即可。

启动脚本打开独立的 BridgePersonal 数据目录。它并不隔离网络或本机工具。模型和网页服务仍需各自授权。现有客户端不会被该脚本替换。

## 复测

```sh
python3 -B next/pack.py
node --test next/plugins/agents/tests/adapters.test.cjs next/plugins/history/test.cjs next/plugins/vessel/tests/*.test.cjs
node next/tests/host.cjs
```

最后一项需要已安装依赖的 Cindy 源码。浏览器夹具需要 Playwright，可用 `CHROMIUM_PATH` 指定现有 Chromium。详情见[本轮验证记录](reports/2026-12-15.md)和[打包说明](cindy/BUILD.md)。

## 来源与边界

[上游和改动说明](cindy/README.md) · [上游授权](cindy/LICENSE) · [版权声明](cindy/NOTICE) · [项目交接](docs/HANDOFF.md)
