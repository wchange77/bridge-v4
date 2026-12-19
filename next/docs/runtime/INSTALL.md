# 安装 Crush 1.0.2

[下载页面](https://github.com/wchange77/bridge-v4/releases/tag/v1.0.2)提供应用、独立运行包和校验清单。已有工作区请先按[升级与回退](UPGRADE.md)保留原程序、原用户数据和插件选择。正式配置和测试副本分开保存。

## 选择桌面包

| 系统 | 下载文件 | 使用方式 |
|---|---|---|
| Ubuntu x86-64 | `bridge_1.0.2_amd64.deb` | 退出应用，用系统软件安装器打开 deb，完成本机授权后从应用菜单打开舰桥。 |
| macOS Apple 芯片 | `crush-1.0.2-macos-arm64-unsigned.tar.gz` | 解压到独立目录，应用名为 `舰桥.app`。归档未签名、未公证。由使用方按本机要求签名、验证和安装。 |
| Windows x64 | `crush-1.0.2-windows-x64-unsigned.zip` | 保留原安装目录，在独立短路径解压完整目录，核对后运行 `crush-bridge.exe`。归档未签名。 |

请保留同目录的资源和授权声明。若系统策略拒绝启动，先核实来源和签名。不要关闭系统保护。macOS 若出现钥匙串确认，请先核对请求的应用和用途，再由当前用户在本机决定。

在下载目录核对 `SHA256SUMS` 中对应的完整文件名和 64 位十六进制摘要。也可与[此版本源码中的校验清单](../../reports/2026-12-19-crush-102-SHA256SUMS)交叉核对。校验清单用于检查文件一致性，仍需独立确认来源。每个平台只需执行对应的一行。

```sh
sha256sum bridge_1.0.2_amd64.deb
shasum -a 256 crush-1.0.2-macos-arm64-unsigned.tar.gz
```

```powershell
Get-FileHash -Algorithm SHA256 .\crush-1.0.2-windows-x64-unsigned.zip
```

首次启动后先核对应用版本、已有会话、插件状态和当前原生引擎。桌面可以本机使用。需要多机协作时再接入已授权的舰艇，核对成员、设备身份、项目和方向授权。查看历史不会授权新执行。

## 按需安装组件

| 需求 | 对应文件 |
|---|---|
| 自管 Linux x86-64 舰艇 | `bridge-vessel-v1.0.2-linux-x86_64.tar.gz`，包含 `bridge` 内核 1.0.0 和配套工具。 |
| 恢复桌面随附插件 | `crush-plugins-1.0.2.zip`，解压后按需选择 `.crush` 包。首启已有同版插件时无需重复安装。 |
| 可选 Pi | `crush-pi-1.0.0.crush`，单独安装、批准和启用，默认使用原生引擎。 |
| 本机运行服务 | [runtime](README.md) |
| 舰艇任务、消息或远程控制 | [vessel](VESSEL.md)、[messages](MESSAGES.md)、[control](CONTROL.md) |
| 工程协作或外部审查 | [workflow](WORKFLOW.md)、[orca](ORCA.md) |

六种独立服务的文件名为 `crush-组件名-1.0.0.zip`。本次验证的远控组合为两端桌面均为 1.0.2，配套控制服务为 1.0.0。服务包内说明保留初版桌面版本号。各包包含运行所需的共用模块，按用途选用，在独立目录解压。避免让两个接收器处理同一任务。停用独立服务时保留用户账本和初始化标记。

新建舰艇请先阅读[局域网协作](../LAN.md)。在专用环境解压服务包，运行 `./install-vessel.sh --help` 核对初始化参数。已有舰艇应先备份服务配置、数据库、权限记录和原程序，独立验证恢复，再安排切换。不要在已有状态目录上使用强制初始化。

## 验证范围

[版本报告](../../reports/2026-12-19-crush-102.md)和[融合验收表](../../reports/fusion-acceptance.md)区分源码检查、模拟、实机及部署。平台包相互独立。可选服务的版本与当前桌面分别核对。
