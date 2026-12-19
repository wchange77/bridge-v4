# crush · 本机 Agent 插件

0.6.5 包含适配 Cindy v0.1.184 的五个独立插件。只安装需要的包。每个引擎使用本机已有的命令与原生配置，安装插件不会安装第三方 CLI。

| 目录 | 入口 | 行为 |
|---|---|---|
| `bridge-codex` | `codex app-server` | 读取原生模型目录，按实际登录状态接入，逐轮限制文件写入 |
| `bridge-gemini` | `gemini --acp`、Gemini 桌面应用或网页 | 分开识别 CLI 和 Mac 应用。网页在舰桥侧栏中打开 |
| `bridge-agy` | `agy acp` | 优先使用已安装的 Antigravity 命令。Mac 也支持经签名验证的 Gemini 内置助手 |
| `bridge-deepseek` | `dsh --profile acp` 或 `dsh acp` | 支持命令行和 Mac 上签名有效的 DeepSeek Harness 内置启动器 |
| `bridge-claude` | 插件页的「使用」 | 手动查看 Cage、ReClaude、Claude 与 FFSB 入口。FFSB 是连接条件，只显示原生命令，不启动会话 |

## 使用

安装版首页的原生引擎选择直接作用于输入框。对话中会显示实际执行引擎、模型及授权渠道。Codex 插件使用本机 `app-server`，由适配器转换 ACP 消息。其他三个原生插件将请求交给对应的 ACP 程序。已选择的本机引擎不可用时会提示检查登录，Pi 需单独启用并明确选择。Claude 的终端入口和内置 Claude Code SDK 分别保留。

从本目录运行 `python3 build.py --pack`，在「插件 → 从文件安装」选择 `out/` 下的单个 `.crush` 文件。插件使用独立 Node 进程，具有运行用户的本机权限，安装前核对来源和权限。启用后从模型选择器查看引擎。若缺失，请确认图形会话的 PATH 能发现原生程序，并在原工具中检查运行条件。

Codex 使用本机程序检查登录状态。发现模型时先读已有的公开模型元数据，缺失时查命令自带的目录，再由真实会话确认可用性。没有授予读取个人令牌的功能。启动与恢复均从只读开始，只有在用户切换权限后，后续轮次才能写入对应的工作目录。项目外写入与沙箱网络访问不因这个切换而开放。

Gemini 入口区分三种情况。安装 CLI 的设备可从其内置目录读取模型候选。只有 Mac 桌面版时可选择「在此窗口使用 Gemini 网页」或「使用 Antigravity」。外部桌面应用只在主动点击带箭头的按钮后启动。各入口独立验证，程序存在不能证明已经登录或拥有额度。

Antigravity 先通过本机协议检查状态，已授权时使用 `agy models` 的实际目录。若显示「待登录」，点「登录 Antigravity」启动官方流程，完成后重新检测。登录由用户在本机完成。

DeepSeek 先在隔离目录核对当前命令是否支持重定向会话记录。验证通过且本机网络就绪后，使用临时目录取得当前登录可见的分组。探测不发送聊天内容。旧版命令无法安全获取分组时只显示能核实的能力。

模型名称后面的「桌面登录」和「API」代表两种不同的授权。前者优先选择 Flash，后者需要另行配置且可能按量计费。显式选择优先于默认值。宿主保留完整的服务商和模型标识，并在发送前向原生程序确认选择。Mac 上的 DeepSeek 历史保留在原私有环境，通用会话列表和远端导入都不展示。

## 桌面和独立服务

桌面原生对话通过每个插件自己的 ACP 入口接入[本机运行核心](../../docs/runtime/README.md)。主进程从当前用户的会话行推导绑定。界面只能提交本机对话标识和核对过的修订号，无法指定底层线程或配置目录。能力栏展示已获批准的原生程序、配置类型和恢复方法，打开能力栏不会发送指令。

同一会话正在执行时，独立服务和桌面不能重复接管。如果进程中断或回复无法确认，先核对原记录和文件变更。再点「我已核对结果」和「确认已核对，恢复输入」。等待期间禁止后台续跑，核对本身不会再次投递消息。

独立服务按启动参数加载同一批原生驱动，另含受限的 ZCode 文本适配器。Claude 在该服务内使用原生 CLI。ZCode 本轮没有增加桌面随附包。Pi 保持独立可选，原生对话失败时不会转交给它。

## 配置与恢复

| 原生程序 | 独立目录 | 恢复证据 |
|---|---|---|
| Codex | `CODEX_HOME` | 本机登录、离线协议中声明 `thread/resume` 和 `threadId`，恢复时核对返回的线程 ID |
| Gemini CLI | `GEMINI_CLI_HOME` | 只使用原生 ACP 声明的 `session/resume` 或 `session/load` |
| Antigravity | `ANTIGRAVITY_HOME` | 只采用原配置协商的 ACP 能力 |
| DeepSeek | `DSH_HOME` | 核对原生 ID、ACP 能力及桌面授权分组 |
| Claude | `CLAUDE_CONFIG_DIR` | 使用原终端入口，通用导入只作本机归档 |

宿主按插件版本摘要、授权和启用状态核对本机入口。一个引擎只能继承自己的配置目录。路径必须是本机已有的绝对目录。显式目录失效时不再尝试另一份默认登录。终端中的 Cage、ReClaude 等入口继续遵循原生环境。

「最近会话」预览不启动模型。导入按设备、引擎、配置和原生 ID 区分同名记录。插件已停用、配置已变更、登录失效或恢复能力未确认时，先在原设备修复并重新检测。归档可以查阅，不能直接启动模型。未经明确选择，不会把历史内容交给另一引擎。

环境变量保持白名单。原生子进程可接收 HTTP_PROXY、HTTPS_PROXY、ALL_PROXY、NO_PROXY 和对应的小写名称。先使用已有显式代理配置。未设置代理且启用了网络巡线时，只有通过验证的本机回环地址能作为自动代理来源。桥接器不代替用户进行工具审批。Windows 直接使用已识别的官方启动器和 Node 可执行程序。

Claude 面板只核对入口文件存在性。舰桥首页的「本机工具」可在内置终端新开可用的原生 CLI。使用原命令前仍须在原工具中核实授权、独占状态和网络环境。面板没有接管已有终端，也不把普通 Claude CLI 登记为 ACP。

## 验证

修改 `src/`、`build.py`、`package_layout.py` 或共用的 `../../packages/` 和 `../../adapters/` 后重新生成插件目录。打包白名单只包含插件本身，不收集宿主文件。执行以下测试。

```sh
python3 -B build.py --pack
node --test tests/*.test.cjs
CINDY_SOURCE=/path/to/cindy node tests/host-smoke.cjs
```

前一组测试使用临时模拟命令，验证固定参数、原生字节流、权限与取消消息、额外参数拒绝和状态发布，POSIX 可执行文件用例仅在 Linux 和 macOS 运行。可指定 `CINDY_VALIDATOR` 为已构建的清单校验模块。最后一条需要已安装依赖的 Cindy 源码，在临时目录中运行官方插件管理器，不修改客户端。

[执行引擎协议](https://github.com/makecindy/cindy/blob/v0.1.184/apps/desktop/resources/system-skills/cindy-plugin-creator/references/plugin-harnesses.md) · [插件 Node 进程](https://github.com/makecindy/cindy/blob/v0.1.184/apps/desktop/resources/system-skills/cindy-plugin-creator/references/plugin-node-worker.md)
