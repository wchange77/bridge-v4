# crush · 舰桥和舰艇

<img src="next/assets/crush.png" width="96" alt="crush 小海豹" />

**一个桌面工作区，一台常驻的局域网服务器。** 从对话开始，在同一个窗口打开网页、终端、插件和项目。设备通过已有授权互认，不需要注册 crush 账号。

- **舰桥** 管理本机对话、模型、内嵌网页、终端、任务和独立插件。
- **舰艇** 提供项目、权限、在线设备、共享任务和 Git 插件市场。可通过局域网或受信任的 Tailscale 网络连接。
- **插件** 在「工具台」直接使用，在「管理」核对权限，在「舰艇市场」按用途挑选。未登记的草稿不自动分发。

[开始使用和构建](next/README.md) · [局域网协作](next/docs/LAN.md) · [插件市场](next/catalog/README.md) · [功能核对表](next/reports/feature-check.tsv) · [验证结果](next/reports/2026-12-15-lan.md)

## 下载 1.0.4

[发布页与校验文件](https://github.com/wchange77/bridge-v4/releases/tag/v1.0.4) · [升级与回退](next/docs/runtime/UPGRADE.md) · [测试范围](next/reports/2026-12-21-crush-104.md) · [八大项目融合验收](next/reports/fusion-acceptance.md)

Ubuntu x86-64 使用 deb。macOS Apple 芯片和 Windows x64 提供未签名归档。升级前退出舰桥，保留原应用和原用户的数据快照。桌面 1.0.4、独立服务 1.0.1 和插件各自编号。自管舰艇可单独部署，保留局域网和可选 Tailscale 接入。

## 在另一台设备接续

先为公开项目设置方向和成员权限。接收端启用[跨端对话及项目摘要](next/docs/runtime/MESSAGES.md)后，在「设置 → 共享任务 → 跨端对话」选择 Codex 和可发送的房间，点「查询原机项目状态」。核对草稿再发送。回复包含原机分支、提交、变更数量以及交接文件是否存在。继续在同一会话发消息，任务留在原工作目录。断线先查原回执。

公开安装包不含看板娘角色素材。已获批的本机插件保留原选择。桌面包没有受信任的发行签名，macOS 归档尚未公证。

## 来源

crush 桌面和舰艇插件基于 [Cindy v0.1.184](next/cindy/README.md) 二次开发（Based on Cindy）。项目由本仓库独立维护，与上游没有官方隶属关系，未使用原作者背书。保留上游 [Apache 2.0 许可](next/cindy/LICENSE)、[NOTICE](next/cindy/NOTICE) 和适用的第三方声明。

当前开发入口是 `next/` 和 `rust/kernel/`。早期桌面代码只作工程参考，不参与当前产品运行。旧发行记录见[历史分支](https://github.com/wchange77/bridge-v4/tree/release/bridge-v0.4.5)。
