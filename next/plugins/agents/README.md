# crush · 本机 Agent 插件

适配 Cindy v0.1.174 的四个独立插件。只安装需要的包。每个引擎使用本机已有的命令与原生配置，安装插件不会安装第三方 CLI。

| 目录 | 入口 | 行为 |
|---|---|---|
| `bridge-gemini` | `gemini --acp` | 由 Gemini CLI 处理交互 |
| `bridge-agy` | `agy acp` | 由 Antigravity CLI 处理交互 |
| `bridge-deepseek` | `dsh --profile acp` 或 `dsh acp` | 根据已安装的公开程序选择，Mac 上不查找也不启动 |
| `bridge-claude` | 插件页的「使用」 | 手动查看 Cage、ReClaude、Claude 与 FFSB 入口。FFSB 是连接条件，只显示原生命令，不启动会话 |

## 使用

从本目录运行 `python3 build.py --pack`，在「插件 → 从文件安装」选择 `out/` 下的单个 `.crush` 文件。插件使用独立 Node 进程，具有运行用户的本机权限，安装前核对来源和权限。启用后从模型选择器查看引擎。若缺失，请确认图形会话的 PATH 能发现原生程序，并在原工具中检查运行条件。

引擎按需检查命令帮助。对于使用 profile 的 DSH，插件会核对公开安装包内的 ACP 应用，确认后以 `--profile acp` 启动。其他版本需在帮助中明确声明 `acp` 子命令。入口不公布任何模型、登录状态、权限档位、额度或远程能力。实际登录、模型可用性及恢复由原生工具决定。检测成功仅表示找到支持该协议的命令。没有安装或确认协议失败时禁止回落到其他工具。

只接受本机默认环境。远程、访客、宿主工具限定、切换账号等附加参数均拒绝启动。只使用宿主提供的基础系统变量，不要求继承整个环境。ACP 消息原样转发，不代答权限、不追加提示词。需要额外网络设置或特殊启动环境的入口须在原应用中单独核验。Windows 的 Gemini 与 DSH 支持官方 npm 启动器和独立的 Node 可执行文件，不调用 cmd 脚本。

Claude 面板只核对入口文件存在性。舰桥 0.5.0 首页的「本机工具」可在内置终端新开可用的原生 CLI。使用原命令前仍须在原工具中核实授权、独占状态和网络环境。面板没有接管已有终端，也不把普通 Claude CLI 登记为 ACP。

## 验证

修改 `src/` 或 `build.py` 后重新生成插件目录。打包白名单只包含插件本身，不收集宿主文件。执行以下测试。

```sh
python3 -B build.py --pack
node --test tests/adapters.test.cjs
CINDY_SOURCE=/path/to/cindy node tests/host-smoke.cjs
```

前一组测试使用临时模拟命令，验证固定参数、原生字节流、权限与取消消息、额外参数拒绝和状态发布，POSIX 可执行文件用例仅在 Linux 和 macOS 运行。可指定 `CINDY_VALIDATOR` 为已构建的清单校验模块。最后一条需要已安装依赖的 Cindy 源码，在临时目录中运行官方插件管理器，不修改客户端。

[执行引擎协议](https://github.com/makecindy/cindy/blob/v0.1.174/apps/desktop/resources/system-skills/cindy-plugin-creator/references/plugin-harnesses.md) · [插件 Node 进程](https://github.com/makecindy/cindy/blob/v0.1.174/apps/desktop/resources/system-skills/cindy-plugin-creator/references/plugin-node-worker.md)
