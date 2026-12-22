# Crush · 舰桥与舰艇

**舰桥**装在电脑上，用来和 AI 对话、查看代码、打开终端。**舰艇**是自己管理的协作服务，负责确认设备身份、项目权限和任务进度。只在一台电脑上工作，装舰桥就够了。

[下载 1.0.5](https://github.com/wchange77/bridge-v4/releases/tag/v1.0.5) · [安装与升级](next/README.md#安装与升级) · [新电脑接入](next/README.md#新电脑接入) · [一键权限诊断](next/README.md#一键权限诊断)

| 电脑 | 下载哪个文件 |
| --- | --- |
| Windows x64 | [ZIP 压缩包](https://github.com/wchange77/bridge-v4/releases/download/v1.0.5/crush-1.0.5-windows-x64-unsigned.zip) |
| Apple 芯片 Mac | [macOS 压缩包](https://github.com/wchange77/bridge-v4/releases/download/v1.0.5/crush-1.0.5-macos-arm64-unsigned.tar.gz) |
| Ubuntu x86-64 | [DEB 安装包](https://github.com/wchange77/bridge-v4/releases/download/v1.0.5/bridge_1.0.5_amd64.deb) |

Windows 包未签名，Mac 包尚未使用 Developer ID 签名或公证。下载后请核对 [SHA-256 清单](https://github.com/wchange77/bridge-v4/releases/download/v1.0.5/SHA256SUMS)，遵循系统安全提示。

## 第一次使用

**只用本机**　打开舰桥，在输入框下方选择已登录的引擎，发一条消息。如果没有可用引擎，先在本机安装并登录所选工具。舰桥不会替你开通模型服务。

**加入已有舰艇**　连上局域网或已信任的 Tailscale 网络。请管理员为这台电脑单独绑定设备，只开放要用的公开项目。在侧栏点「本机设备与插件 → 设备 → 加入舰艇与权限检查」，再点「检查权限」。看到项目后，核对执行端和可用操作。Mac 在这里仅显示项目数量。不要复制其他电脑的绑定文件。

检查发现在线登记失效时，可选中「重新登记本机」并确认修复。系统权限、项目授权和模型登录仍需分别处理。

## 1.0.5 已完成

- 已绑定的电脑可检查舰艇连接、项目权限和对话方向。在线登记失效时，可以先预览再确认修复。
- 四台日用电脑已升级并通过心跳检查。Ubuntu 系统包与用户版一致。两台 Windows 的受管技能在一次自动采集后保持更新。
- Mac 舰桥与舰艇通过原局域网双向收发。头像文字裁切、用量窗口滚动和详情布局已修复。

## 仍待验证

- **Agent 接入**　Codex 和 Gemini 在隔离环境通过只读查询、重启和撤权测试。正式环境已验证的 MCP 工具调用为 **0 次**。Windows 技能还需观察完整七日同步。
- **设备和远控**　Mac 内置网页未能读取 HTTP 状态。一台 Windows 的 Codex 默认沙箱提示 `updateRequired`。新设备首次接入、物理多屏、输入和高负载仍需实测。
- **其他场景**　真实 IM、手机、云端、更多模型和多席工程协作仍待验收。Windows 发行签名和 Mac Developer ID 签名、公证待办。

[查看全部待办和验收条件](next/docs/BACKLOG.md) · [查看本版发布说明](https://github.com/wchange77/bridge-v4/releases/tag/v1.0.5)

## 在 Ubuntu 上接着看台式机的代码

假设你在 Windows 台式机改了一个文件，又新增了一个还没交给 Git 跟踪的文件。现在想从 Ubuntu 接着问原来的 Codex。

1. 台式机保持在线，按[跨端对话说明](next/docs/runtime/MESSAGES.md)开放该公开项目，允许 Ubuntu 发送消息，并允许分享回复和项目状态。
2. 在 Ubuntu 打开「设置 → 共享任务 → 跨端对话」。核对项目、执行端和「Codex 只读模式」。点「查询原机项目状态」会先填入草稿。点「核对并发送」并确认后，才会使用一次台式机的 Codex。
3. 回复里可以核对分支、提交、已改文件数 1 和未跟踪文件数 1。看到「继续原会话」后，可在同一页追问。断线时点「查询原回执」，避免重复执行。

工作目录和原会话仍在台式机，Ubuntu 可以查看已授权的消息和回复。Ubuntu 无需安装同一个模型，也无需开启整屏控制。终端、整屏、手机和 IM 都要另行配置和授权。

[更多使用场景](next/README.md#常用入口) · [架构](next/docs/runtime/ARCHITECTURE.md) · [验收记录](next/reports/fusion-acceptance.md) · [开发计划](next/docs/BACKLOG.md)

Crush 基于 [Cindy v0.1.184](next/cindy/README.md) 二次开发，由本仓库独立维护。保留 [Apache 2.0 许可](next/cindy/LICENSE)、[NOTICE](next/cindy/NOTICE) 和第三方声明。
