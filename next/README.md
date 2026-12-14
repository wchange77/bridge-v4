# crush · 桌面 0.5.4

舰桥是桌面，舰艇是局域网服务。首次启动进入本机工作区，没有产品账号或云主机选项。已有工作区、已安装插件及对话库使用稳定的存储标识。系统的 SSH 授权和模型服务的第三方登录仍由原工具管理。

## 从这里开始

- 在首页选择「本机工具」进入原生 CLI，或选择网页 AI 在侧栏打开网站。选择正文，点击地址栏的书签加号，核对后保存到本机对话库。
- 新建对话默认使用随应用提供的 Pi 引擎。先在「设置 → 模型供应商」连接本机或自行选择的模型。已有的引擎选择会保留。模型权重需另行准备。智能路由的辅助模型由你明确选择。
- 「舰艇」查看授权项目、权限和在线设备。「远程连接」列出同组在线设备，可打开 SSH 终端。「共享任务」只发布确认过的标题和说明。详见[局域网协作](docs/LAN.md)。
- 「插件」按用途筛选，支持独立安装、停用、升级和卸载。「舰艇市场」读取独立 Git 仓库，可以按工具名搜索、比较权限、查看本次新增的插件。详见[市场接入](catalog/README.md)。
- 「设置 → 外观」内有银盐摄影、岩彩绘卷、丝网假日、电影概念美术四个系列，共 16 张本地壁纸，可加入轮播。

## 随附组件

| 名称 | 用途 |
|---|---|
| [crush · 舰艇](plugins/vessel/README.md) | 工作区、权限、在线状态与局域网协作 |
| [crush · 对话库](plugins/history/README.md) | 本机 SQLite 归档、去重、检索、任务与网页选文 |
| [crush · Gemini CLI](plugins/agents/README.md) | 本机 Gemini ACP 接口 |
| [crush · Antigravity CLI](plugins/agents/README.md) | 独立的 Antigravity ACP 接口 |
| [crush · DeepSeek Harness](plugins/agents/README.md) | 根据版本选择 profile 或子命令 |
| [crush · Claude 本机入口](plugins/agents/README.md) | 识别 Cage、ReClaude、Claude 和 FFSB，继续使用原生授权 |

组件不安装第三方 CLI。对话库没有网络和 Node 权限，其余随附组件使用本机 Node 工作进程。构建时固定随附包摘要。非内置组件仍由用户确认安装。

## 开发与复测

需要 Python 3.9+、Git、Git LFS、Node.js 22.13+ 和 pnpm 11.28.9。以下命令从仓库根目录运行，平台资源示例为 Linux x64。

```sh
python3 -B next/pack.py
node --test next/plugins/agents/tests/adapters.test.cjs next/plugins/history/test.cjs next/plugins/vessel/tests/*.test.cjs
node next/cindy/prepare.mjs
(
  cd next/.work/cindy
  git lfs pull --include="apps/desktop/native/sqlite-vec/linux-x64/vec0.so"
  pnpm install --frozen-lockfile
)
node next/tests/host.cjs
bash next/cindy/desktop.sh
```

`next/out/` 生成六个 `crush-*.crush` 文件，可单独从「添加插件 → 从文件安装」导入。开发启动与系统安装使用不同的本机目录。随附组件自动初始化和舰艇市场需要使用[打包版](cindy/BUILD.md)。

[上游和改动](cindy/README.md) · [交接](docs/HANDOFF.md) · [功能核对](reports/feature-check.tsv) · [本轮验证](reports/2026-12-15-lan.md)
