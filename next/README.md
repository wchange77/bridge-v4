# crush · 桌面 0.5.10

舰桥是桌面，舰艇是局域网服务。首次启动进入本机工作区，没有产品账号或云主机选项。已有工作区、已安装插件及对话库使用稳定的存储标识。系统的 SSH 授权和模型服务的第三方登录仍由原工具管理。

## 从这里开始

- **本机对话**　从输入框下方选择 Codex、Gemini、Antigravity 或 DeepSeek。发送前看清执行引擎、模型和授权来源。Codex 插件默认只读，可切换到「工作区可写」。「最近会话」可按来源预览历史，选中后导入。
- **网络巡线**　悬停顶部任务胶囊或设备图标，选择「网络巡线」。先看本机状态，再点异常项核对原因。打开巡线台可查看检查依据、配置向导和设备列表。自动取用已有配置，系统网络变更需单独确认。
- **插件工具台**　在「插件 → 工具台」按用途查找功能卡，点操作后填写表单。只有已获批准且启用的插件可以执行。插件未连接时，按提示补齐配置。进入「管理」可停用、卸载或核对权限。

- 在首页选择「本机工具」进入原生 CLI，或选择网页 AI 在侧栏打开网站。选择正文，点击地址栏的书签加号，核对后保存到本机对话库。
- 新建本机对话优先选已授权的原生引擎。Codex 提供 GPT‑6.3 Astra 且该模型可用时优先选择它。已手动选择的引擎、工作区和远程任务沿用原来配置。原生引擎失效时，检查本机登录或手动换引擎。
- [Pi 可选引擎](plugins/pi/README.md) 在「插件 → 工具台」单独安装。即使本机已有 Pi 文件，首次启动也不会因此启用。使用前明确选择 Pi。停用或卸载后保留聊天记录。
- Mac 自动识别 Gemini 桌面和 DeepSeek Harness。Gemini 网页可在侧栏内使用，原生编程对话选择 Antigravity。桌面应用、网页和命令行按实际授权分别显示。
- DeepSeek 选择器按「桌面登录」和「API」标明来源。有桌面登录选项时，新对话优先使用该组的 Flash。主动选用的其他模型会按原始通道发送。API 需要另行配置，可能按量计费。
- 「舰艇」查看授权项目、权限和在线设备。「远程连接」列出同组在线设备，可打开 SSH 终端。「共享任务」只发布确认过的标题和说明。详见[局域网协作](docs/LAN.md)。
- 「插件」按用途筛选，支持独立安装、停用、升级和卸载。「舰艇市场」读取独立 Git 仓库，可以按工具名搜索、比较权限、查看本次新增的插件。详见[市场接入](catalog/README.md)。
- 「设置 → 外观」内有银盐摄影、岩彩绘卷、丝网假日、电影概念美术四个系列，共 16 张本地壁纸，可加入轮播。

## 随附组件

| 名称 | 用途 |
|---|---|
| [crush · 舰艇](plugins/vessel/README.md) | 工作区、权限、在线状态与局域网协作 |
| [crush · 对话库](plugins/history/README.md) | 本机 SQLite 归档、去重、检索、任务与网页选文 |
| [crush · Codex](plugins/agents/README.md) | 本机登录状态、模型发现、会话恢复和工作区写权限 |
| [crush · 网络巡线](plugins/net-kit/src/README.zh-CN.md) | 内置工作站网络核心、首次配置与已授权设备 |
| [crush · Gemini](plugins/agents/README.md) | Mac 桌面识别、内嵌网页和已安装的 Gemini CLI |
| [crush · Antigravity CLI](plugins/agents/README.md) | 独立的 Antigravity ACP 接口 |
| [crush · DeepSeek Harness](plugins/agents/README.md) | 识别桌面内置启动器、命令行、分组模型和本机历史 |
| [crush · Claude 本机入口](plugins/agents/README.md) | 识别 Cage、ReClaude、Claude 和 FFSB，继续使用原生授权 |

组件不安装第三方 CLI。对话库没有网络和 Node 权限，其余随附组件使用本机 Node 工作进程。构建时固定随附包摘要。非内置组件仍由用户确认安装。

## 开发与复测

需要 Python 3.9+、Git、Git LFS、Node.js 22.13+ 和 pnpm 11.28.9。以下命令从仓库根目录运行，平台资源示例为 Linux x64。

```sh
python3 -B next/pack.py
node --test next/plugins/agents/tests/*.test.cjs next/plugins/history/test.cjs next/plugins/vessel/tests/*.test.cjs next/plugins/net-kit/*.test.mjs
node next/cindy/prepare.mjs
(
  cd next/.work/cindy
  git lfs pull --include="apps/desktop/native/sqlite-vec/linux-x64/vec0.so"
  pnpm install --frozen-lockfile
)
node next/tests/host.cjs
bash next/cindy/desktop.sh
```

`next/out/` 默认生成八个随附包。Pi 放在 `next/out/optional/`，与首启清单分开。开发启动和系统安装使用不同的本机目录。随附组件自动初始化和舰艇市场需要使用[打包版](cindy/BUILD.md)。

[上游和改动](cindy/README.md) · [交接](docs/HANDOFF.md) · [功能核对](reports/feature-check.tsv) · [本轮验证](reports/2026-12-15-crush-059.md)
