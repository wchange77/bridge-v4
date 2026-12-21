# crush · 舰桥与舰艇 1.0.4

舰桥是桌面，舰艇是局域网服务。首次启动进入本机工作区，没有产品账号或云主机选项。已有工作区、已安装插件及对话库使用稳定的存储标识。系统的 SSH 授权和模型服务的第三方登录仍由原工具管理。

[下载 1.0.4](https://github.com/wchange77/bridge-v4/releases/tag/v1.0.4) · [安装与校验](docs/runtime/INSTALL.md) · [升级与回退](docs/runtime/UPGRADE.md) · [测试报告](reports/2026-12-21-crush-104.md)

从 0.5.10 升级前请保留独立的恢复点。新版桌面首次打开数据库时会迁移结构，回退时必须恢复旧版专用的用户数据副本。

## 从这里开始

- **本机对话**　从输入框下方选择 Codex、Gemini、Antigravity 或 DeepSeek。发送前看清执行引擎、模型和授权来源。Codex 插件默认只读，可切换到「工作区可写」。「最近会话」先只读预览。只有原设备、配置、会话标识和恢复方法通过检查时才显示「用原引擎继续」。其余记录可以存为只读归档。
- **管理中心**　从对话打开[待处理、插件、Agent、用量与配额](docs/runtime/MANAGEMENT.md)。回到原对话核对请求，按类别查插件，检查常驻伙伴的技能和运行状态。关闭面板可继续编辑草稿。
- **中断后继续**　若显示「上次执行的结果尚未确认」，先检查原生会话和工作区。核对完成后再确认恢复输入。核对不会重发原指令。
- **工程协作**　在对话输入框旁打开「工程协作」，另填公开需求。不必先建任务卡。选择执行者、并行或串行验证、人工关卡和独立审查，核对系统确认框后再启动。可查看每一步的执行者、提交和回执。需要实测时，选择原生验证分支并在执行端[固定测试套件](docs/runtime/WORKFLOW.md#给验证分支配置测试)。仅有模型的通过结论无法完成验证。纯分析可不选验证分支。按需启动[工作流服务](docs/runtime/WORKFLOW.md)。[Orca 外部审查](docs/runtime/ORCA.md)单独选用。
- **协作执行**　从「设置 → 共享任务 → 协作执行」选择已获授权的公开项目和在线接收端，填写本次任务并核对系统确认框。通过编号查询回执。回复保留在执行端，断线时不会自动重发。使用前请看[部署与恢复说明](docs/runtime/VESSEL.md)。
- **跨端对话**　在「设置 → 共享任务 → 跨端对话」继续公开项目对话。通过[可选消息服务](docs/runtime/MESSAGES.md)单独开放桌面、已认证私聊或手机。每轮确认后使用目标设备上的原生引擎，只有双方同意才同步回复。
- **远程控制**　在「设置 → 共享任务 → 远程控制」向同一成员的另一台设备提供独立终端或一个完整显示器。只在专用公开用户和桌面上启用[独立远控服务](docs/runtime/CONTROL.md)。两端核对短码后，查看方还须点击“启用输入”。主机可从顶部浮层直接断开。
- **网络巡线**　悬停顶部任务胶囊或设备图标，选择「网络巡线」。先看本机状态，再点异常项核对原因。打开巡线台可查看检查依据、配置向导和设备列表。自动取用已有配置，系统网络变更需单独确认。
- **插件工具台**　在「插件 → 工具台」按用途查找功能卡，点操作后填写表单。只有已获批准且启用的插件可以执行。插件未连接时，按提示补齐配置。进入「管理」可停用、卸载或核对权限。

- 在首页选择「本机工具」进入原生 CLI，或选择网页 AI 在侧栏打开网站。选择正文，点击地址栏的书签加号，核对后保存到本机对话库。
- 新建本机对话优先选已授权的原生引擎。Codex 提供 GPT‑6.3 Astra 且该模型可用时优先选择它。已手动选择的引擎、工作区和远程任务沿用原来配置。原生引擎失效时，检查本机登录或手动换引擎。
- [Pi 可选引擎](plugins/pi/README.md) 在「插件 → 工具台」单独安装。即使本机已有 Pi 文件，首次启动也不会因此启用。使用前明确选择 Pi。停用或卸载后保留聊天记录。
- Mac 自动识别 Gemini 桌面和 DeepSeek Harness。Gemini 网页可在侧栏内使用，原生编程对话选择 Antigravity。桌面应用、网页和命令行按实际授权分别显示。
- Mac 的 DeepSeek 历史仅在原私有环境查看，不进入通用导入、跨端搜索或恢复入口。使用独立系统用户或独立桌面处理私有课题，避免把私有窗口放到正在共享的屏幕。
- 「外部 Orca」只运行本机 `orca status`。内置 Lead / Worker 用于团队任务。独立审查由 `orca-review` 流程发起，查看状态不会派卡或创建审查任务。
- DeepSeek 选择器按「桌面登录」和「API」标明来源。有桌面登录选项时，新对话优先使用该组的 Flash。主动选用的其他模型会按原始通道发送。API 需要另行配置，可能按量计费。
- 「舰艇」查看授权项目、权限和在线设备。「远程连接」列出同组在线设备，可打开 SSH 终端。「共享任务」只发布确认过的标题和说明。详见[局域网协作](docs/LAN.md)。
- 「插件」按用途筛选，支持独立安装、停用、升级和卸载。「舰艇市场」读取独立 Git 仓库，可以按工具名搜索、比较权限、查看本次新增的插件。详见[市场接入](catalog/README.md)。
- 「设置 → 外观」内有银盐摄影、岩彩绘卷、丝网假日、电影概念美术四个系列，共 16 张本地壁纸，可加入轮播。

## 本版变化

工程协作可为验证分支设置多项前置条件，管理中心显示当前会话已有的原生额度信息。手机浏览器可从自管站点的 `/phone/` 进入共享对话。独立运行服务新增待确认的离线交接接口。原生身份、项目记忆和本机数据继续由原组件管理。具体范围见[融合验收表](reports/fusion-acceptance.md)。

## 独立运行

[本机运行核心](docs/runtime/README.md)可以直接使用 Codex、Claude Code、Gemini CLI、Antigravity、DeepSeek Harness 或 ZCode。每个适配器独立按需启动，启动清单之外的引擎不能通过请求启用。服务默认不运行，使用本机标准输入输出。Linux 和 macOS 另支持单用户本地连接。无须启动桌面或舰艇。具体模块和恢复流程见[运行架构](docs/runtime/ARCHITECTURE.md)。

桌面的四个原生对话入口与独立服务共享本机占用和执行记录。原生标识、账户配置或工作区不匹配时，先回到原环境核对。工作树正在使用或执行结果不明时，自动清理会暂停。桌面上的 Claude SDK、CLI 入口和已安装插件仍可独立使用。

[舰艇协作](docs/runtime/VESSEL.md)默认关闭。舰艇管理员授权设备方向、项目、仓库和引擎后，执行端用户还要在公开工作区主动启动接收程序。普通共享任务不会触发执行。独立接收端可以在桌面退出后继续工作，使用本机运行核心执行 Codex 只读任务或 Claude 纯文本任务。本机运行核心的控制端口不对外开放。

[远控服务](docs/runtime/CONTROL.md)默认关闭。可选择经自管舰艇加密转发，或通过明确指定的局域网、Tailscale 私网地址直连。两种方式都需要舰艇持续核验设备与项目。独立终端具有主机系统用户权限。Linux 整屏要求 X11，主机需能核实当前会话处于本机、活动、未锁定状态。Mac 私有环境请继续使用原用户，另用隔离的公开用户进行协作。

### 在两台设备间建立远控

以[授权示例](docs/runtime/CONTROL.md#舰艇与方向)为例，`from` 是发起操作的笔记本，`to` 是提供终端或屏幕的工作站。先在两端用独立公开用户启动服务。工作站先点「提供连接」，笔记本刷新后选择「等待配对」并点「申请连接」。通过独立渠道逐位核对短码，两端分别确认。短码不一致时，直接结束连接。

| 界面状态 | 下一步 |
|---|---|
| 尚无已授权方向 | 分别核对设备绑定、公开项目、仓库及终端或整屏授权。已有对话、任务权限不能启动远控 |
| 已连接，输入暂停 | 等实际画面或终端内容出现，确认设备与内容后再点「启用输入」。按 Esc 可再次暂停 |
| 画面未更新，输入已暂停 | 停止操作，等新画面出现。必要时由主机调低画质。无法核实画面时由主机从顶部浮层断开 |
| 连接已断开 | 如果显示「重新配对」，由主机先操作。原终端最多保留 90 秒。双方重新核对短码，先查看原操作结果，避免重复执行 |

## 插件运行状态

在「插件 → 管理 → 运行状态」按用途查看插件。展开可核对本机进程、按需加载或常驻、空闲释放和声明的权限。刷新状态不会启动插件。若升级遇到在途任务，先完成当前操作，再点「重试更新」。停用和卸载会跨启动保留。未识别的包、权限变更和不明确的安装状态需单独核对。

独立运行核心通过 `runtime/plugins` 提供相同结构的只读声明。桌面插件与独立适配器各自在原宿主内运行。参见[插件宿主和升级](docs/runtime/PLUGINS.md)。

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

需要 Python 3.9+、Git、Git LFS 和 pnpm 11.28.9。独立服务需要 Node.js 22.13+，桌面构建与复测使用源码锁定的 Node.js 22.22.3。以下命令从仓库根目录运行，平台资源示例为 Linux x64。

```sh
python3 -B next/pack.py
node --test next/plugins/agents/tests/*.test.cjs next/plugins/history/test.cjs next/plugins/vessel/tests/*.test.cjs next/plugins/net-kit/*.test.mjs
node next/cindy/prepare.mjs
(
  cd next/.work/cindy-100
  git lfs pull --include="apps/desktop/native/sqlite-vec/linux-x64/vec0.so"
  pnpm install --frozen-lockfile
)
node next/tests/host.cjs
node --test next/tests/*.test.cjs next/tests/contracts/*.test.cjs next/tests/native/*.test.cjs next/tests/recovery/*.test.cjs next/tests/performance/*.test.cjs next/tests/control/*.test.cjs next/tests/workflow/*.test.cjs
python3 -B -m unittest discover -s next/catalog
python3 -B -m unittest discover -s next/tests -p 'test_*.py'
python3 -B next/tests/check_matrix.py
bash next/cindy/desktop.sh
```

`next/out/` 默认生成八个随附包、独立的 `crush-runtime-1.0.1.zip` 和含协作接收程序的 `crush-vessel-1.0.1.zip`。跨端对话和远程控制分别选用 `crush-messages-1.0.1.zip` 和 `crush-control-1.0.1.zip`。工程协作用 `crush-workflow-1.0.1.zip`，需要外部审查时可选已包含工作流的 `crush-orca-1.0.1.zip`。Pi 放在 `next/out/optional/`，与首启清单分开。开发启动和系统安装使用不同的本机目录。随附组件自动初始化和舰艇市场需要使用[打包版](cindy/BUILD.md)。

[插件宿主](docs/runtime/PLUGINS.md) · [上游和改动](cindy/README.md) · [交接](docs/HANDOFF.md) · [功能核对](reports/feature-check.tsv) · [跨设备验收表](reports/device-matrix.tsv) · [1.0.4 验证](reports/2026-12-21-crush-104.md) · [八大项目融合验收](reports/fusion-acceptance.md)
