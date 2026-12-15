# crush · 2026-12-15

公开分支 `develop/bridge-vessel`。舰桥桌面及舰艇插件 0.5.4，舰艇服务 0.5.1，另五个内置插件 0.5.2。桌面与舰艇插件使用同一宿主。独立服务管理设备、项目与共享任务。

局域网和 Tailscale 使用同一套设备授权。只分享用户主动确认的文字，默认不复制历史聊天或传递执行权限。插件市场从独立 Git 仓库的已提交目录按需读取。保留用户已有的安装与停用状态，不把市场整体注入会话。

四台桌面均已上线，独立市场核对时有 19 个插件。Windows 读取市场优先选择系统登记的 Git SSH。新增插件按实际登记和提交验证，不固定总数。

新建对话默认使用 Pi，保留已选引擎。已用本机模型验证离线推理。Linux 和 Windows 的组装脚本还会配置本机词典。外部账号、硬件授权和模型质量需分别确认。当前 `feat/crush-ui-rebrand` 分支已将桌面壳、三套内置插件面板、三端托盘/Dock 图标组及悬停状态窗统一至 crush 暖亚麻/深炭黑设计体系，替换全部可见 `Cindy` 残留并升级六层动态视差头像（树哈希 `f2f55c6c`）；已在 macOS arm64 全链路实测通过 `prepare.mjs`、`pack.py`、`host.cjs`、Vitest 回归、`compile.cjs`（43 目标）、`bundle.cjs mac`、`macos.py`、`verify.cjs mac` 及原生 Swift 菜单栏助手握手，产物位于 `next/.work/build/mac-shell/舰桥.app`（待部署确认及 Win/Linux 构建机组装验证）。继续开发只读当前任务和最后三条[决策](log.tsv)。按需查看[工作区说明](LAN.md)、[接入市场](../catalog/README.md)、[验证](../reports/2026-12-15-lan.md)和[逐项核对表](../reports/feature-check.tsv)。
