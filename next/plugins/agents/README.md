# crush · 本机 Agent 插件

适配 Cindy v0.1.174 的五个独立插件。只安装需要的包。每个引擎使用本机已有的命令与原生配置，安装插件不会安装第三方 CLI。

| 目录 | 入口 | 行为 |
|---|---|---|
| `bridge-codex` | `codex app-server` | 读取原生模型目录，按实际登录状态接入，逐轮限制文件写入 |
| `bridge-gemini` | `gemini --acp` | 由 Gemini CLI 处理交互 |
| `bridge-agy` | `agy acp` | 由 Antigravity CLI 处理交互 |
| `bridge-deepseek` | `dsh --profile acp` 或 `dsh acp` | 根据已安装的公开程序选择，Mac 上不查找也不启动 |
| `bridge-claude` | 插件页的「使用」 | 手动查看 Cage、ReClaude、Claude 与 FFSB 入口。FFSB 是连接条件，只显示原生命令，不启动会话 |

## 使用

从本目录运行 `python3 build.py --pack`，在「插件 → 从文件安装」选择 `out/` 下的单个 `.crush` 文件。插件使用独立 Node 进程，具有运行用户的本机权限，安装前核对来源和权限。启用后从模型选择器查看引擎。若缺失，请确认图形会话的 PATH 能发现原生程序，并在原工具中检查运行条件。

Codex 使用本机程序检查登录状态。发现模型时先读已有的公开模型元数据，缺失时查命令自带的目录，再由真实会话确认可用性。没有授予读取个人令牌的功能。启动与恢复均从只读开始，只有在用户切换权限后，后续轮次才能写入对应的工作目录。项目外写入与沙箱网络访问不因这个切换而开放。

Gemini、Antigravity 和 DeepSeek 使用独立的本机入口。支持模型列表的命令可提供候选模型，其余使用原生会话实际返回的模型。检测到命令、登录、模型可选和实际推理分别显示。对于采用 profile 的 DSH，插件会先核对 ACP 应用。其他版本需明确支持对应的 ACP 命令。不支持的入口不会回退到别的引擎。

环境变量保持白名单。原生子进程可接收 HTTP_PROXY、HTTPS_PROXY、ALL_PROXY、NO_PROXY 和对应的小写名称。先使用已有显式代理配置。未设置代理且启用了网络巡线时，只有通过验证的本机回环地址能作为自动代理来源。桥接器不代替用户进行工具审批。Windows 直接使用已识别的官方启动器和 Node 可执行程序。

Claude 面板只核对入口文件存在性。舰桥首页的「本机工具」可在内置终端新开可用的原生 CLI。使用原命令前仍须在原工具中核实授权、独占状态和网络环境。面板没有接管已有终端，也不把普通 Claude CLI 登记为 ACP。

## 验证

修改 `src/` 或 `build.py` 后重新生成插件目录。打包白名单只包含插件本身，不收集宿主文件。执行以下测试。

```sh
python3 -B build.py --pack
node --test tests/*.test.cjs
CINDY_SOURCE=/path/to/cindy node tests/host-smoke.cjs
```

前一组测试使用临时模拟命令，验证固定参数、原生字节流、权限与取消消息、额外参数拒绝和状态发布，POSIX 可执行文件用例仅在 Linux 和 macOS 运行。可指定 `CINDY_VALIDATOR` 为已构建的清单校验模块。最后一条需要已安装依赖的 Cindy 源码，在临时目录中运行官方插件管理器，不修改客户端。

[执行引擎协议](https://github.com/makecindy/cindy/blob/v0.1.174/apps/desktop/resources/system-skills/cindy-plugin-creator/references/plugin-harnesses.md) · [插件 Node 进程](https://github.com/makecindy/cindy/blob/v0.1.174/apps/desktop/resources/system-skills/cindy-plugin-creator/references/plugin-node-worker.md)
