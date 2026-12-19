# 组装 crush · 舰桥

本目录存放派生版源码和组装脚本。使用已经获得授权且经过校验的本机运行时与平台依赖，不要把平台二进制、第三方素材、签名、账号或个人目录提交到仓库。以下路径相对仓库根目录。脚本使用专用的 `next/.work`，组装时会更新其中的构建目录。

## 编译

1.0.2 沿用 `.work/cindy-100` 和 `.work/build-100` 作为构建路径。请用新的工作目录，保留先前构建和回退副本。当前派生树为 `91a1177fc9913457c10cbad678551b1a6b70ac70`。桌面 1.0.2 和独立运行组件 1.0.0 都由 [version.json](version.json) 指定。分发包另经 [release-files.cjs](release-files.cjs) 过滤依赖测试夹具。

先按[开发说明](../README.md)准备 Cindy 0.1.184、Node.js 22.22.3、pnpm 11.28.9 和 Git LFS 平台资源。源码目录为 `next/.work/cindy-100`，与 0.6.0 的 `next/.work/cindy` 分开。准备脚本校验固定提交、完整应用后的目录树与共享 SDK 字节。然后运行以下命令。

```sh
python3 -B next/pack.py
NODE_OPTIONS=--max-old-space-size=14336 node next/cindy/compile.cjs
```

桌面和五个 Agent 插件的发布版本取自 [version.json](version.json)。脚本读取宿主的 Electron Forge 目标，逐项编译 Vite 主进程、预加载和界面。它会把随附插件及舰艇连接模块的 SHA-256 摘要写入构建。更改插件后先重新打包再编译。开发启动脚本不自动安装这些组件。

网络巡线从 [workstation-net-kit](../plugins/net-kit/src/README.zh-CN.md) 的固定提交 `56dc5cb` 组装。已有完整本机仓库时可以使用 `python3 -B next/pack.py --net-kit-source /path/to/workstation-net-kit --check-market /path/to/crush-plugins`。脚本核对固定的发布摘要，并逐字节对比独立市场 Git 快照。使用现有插件包可以同时传 `--net-kit` 和 `--net-kit-sha256`，同版本有任何差异都会拒绝。仅测试其他七个插件时可指定 `--without-net-kit`。

复现从 0.6.0 到 Cindy 0.1.184 的文件冲突时，保留经过校验的旧源码工作区，执行 `python3 -B next/tests/upstream_trial.py --report /path/to/new-trial.tsv --resolution /path/to/resolution.tsv`。第二份报告按 Git 文件模式和对象标识比较冲突路径在原派生树、新上游与当前派生树中的版本，供[本次处理结果](../reports/2026-12-16-cindy-184-resolution.tsv)复核。以后在 1.0.0 上试合并其他上游提交时，传入 `--source next/.work/cindy-100 --candidate /path/to/new-cindy --candidate-revision <完整提交号>`。试验使用临时索引和对象目录，不更改两个工作区。文件自动合并后仍需独立编译和全套复测。

复核[插件宿主](../docs/runtime/PLUGINS.md)兼容性时，执行 `node next/tests/host.cjs` 和 `python3 -B next/tests/market_host.py /path/to/crush-plugins --expected <完整提交号>`。后者只从指定 Git 快照取包，在临时目录用停用状态检查各个插件，避免启动市场插件或修改安装记录。

Windows 更新时在应用资源目录内创建待替换文件，确保桌面用户拥有读取权限。不要把远程临时目录的私有访问控制列表连同应用包一起移入。macOS 的两个原生状态组件需要按本机架构重新构建，终端启动辅助程序须保留执行权限。签名后使用 `codesign --verify --deep --strict` 验证。

## 分级复测

小改先增量构建，只运行涉及的用例。失败保留原报告，修复后定向补测。功能批次再运行关联集成。候选版固定派生树和制品清单后集中跑全量桌面测试。保持授权、数据边界、审批、可信回执和故障恢复专项。发布前分别记录四机升级与回退。详见[融合方案](../docs/architecture/CRUSH-INTEGRATION.md)。

可用 `node next/tests/recovery/upgrade-matrix.cjs <旧版插件包目录> next/out` 离线核对真实包摘要对应的升级决策，覆盖停用、移除、审批、来源不明和禁止隐式降级。此步骤不安装任何组件。

历史服务回放使用 [compatibility.py](../tests/recovery/compatibility.py) 内置的 19 个旧包摘要，准备 0.6.0 至 0.9.9 的已核验标准包、0.7.5 起的消息包和 0.8.5 起的工作流包，集中在 `HISTORY_ZIPS`。当前版还需要六个服务包和四个原生网关插件。Linux 下从主仓根运行，使用固定版 Node 与 bubblewrap。

```sh
python3 -B next/tests/recovery/compatibility.py "$HISTORY_ZIPS" --only runtime-0.9.9
python3 -B next/tests/recovery/compatibility.py "$HISTORY_ZIPS"
```

单个失败时用 `--only` 定位。全量回放还逐个启动实际压缩包中的四个网关。请同时核对[桌面与账本恢复边界](../docs/runtime/UPGRADE.md)。

### 复核 1.0.2

准备并编译当前版本后，按 [README](../README.md) 运行定向测试。`python3 -B next/tests/check_matrix.py --verify-candidate "$BRIDGE"` 核对当前五份跨设备记录、服务包和实测内核。完整检查还需要当前平台的原生测试依赖。`--plan` 以 1.0.0 为增量基线。若当前对象库没有对应树，请将其独立工作副本放入 `next/.work/baselines/cindy-100`。`--plan-all` 无需历史对象。

执行 `packaged-history.sh rollback-0510` 或 `baseline` 时，若系统已升级，请将 `CRUSH_QA_PREVIOUS_0510` 指向经核验的 0.5.10 解包应用目录，脚本仍核对原始归档摘要。当前版本的[实测范围](../reports/2026-12-19-crush-102.md)另列。

### 历史 1.0.0 候选

本小节的 `acceptance.py` 和 612 项输入只适用于历史 1.0.0 的完整快照。1.0.2 源码包保留了历史测试所需的脱敏基线，不能在本版本上签发旧候选结论。

在 Git 根目录执行。离线核对需要本次候选的公开报告、项目源码和同版舰艇源码。第二条另查当前构建目录中的三平台应用、六个服务包、Linux 舰艇二进制、设置清单及 Cindy 派生树。

```sh
python3 -B next/tests/acceptance.py
CRUSH_QA_VESSEL="$BRIDGE" python3 -B next/tests/acceptance.py --with-artifacts
```

当前 [公开输入清单](../reports/2026-12-18-crush-100-inputs.sha256) 中的相对路径从 Git 根目录算起。核对 612 个输入文件需要同版项目及舰艇源码，解开归档时分别放到 `next/` 和仓库根目录。构建核对会额外验证 15 个包和完整的 502 个输出文件。只读取本版清单内的路径，其他版本的本地归档可以共存。

首次记录使用 `--record`，会强制核对本地制品并拒绝覆盖已有记录。保留五分片和 Electron 全测的实际源码树。工程检查要求移除三行普通注释时，按固定位置在内存恢复这三行并重算 Git 树，同时核对定向用例与三平台空目录重编结果。此规则仅适用于本次已核对的两个源码摘要。

Host 的 SSH 目录写入保护会检查从目标目录到根目录的挂载链。Linux 隔离夹具应使用独立的 `bwrap --tmpfs /` 根挂载，并在其下仅挂入所需的只读依赖与临时目录。保留原始失败记录，按测试名比对定向重跑结果，重复项只计一次。

[验收表](../reports/fusion-acceptance.md)列出各项的证据范围。候选核对不授予部署权限。真实账号、实体手机、物理显示器及四机图形升级回退仍需单独验收。

## 独立运行核心

`pack.py` 使用同一份原生适配器清单和刚生成的五个插件包，校验桌面和独立运行时使用的文件，另加入独立的 ZCode 适配器和 Pi 的可选声明。运行包只需要 Node.js，实际调用时另需所选的原生程序。使用方法见[本机运行核心](../docs/runtime/README.md)。

```sh
python3 -B next/services/local-runtime/build.py
node next/out/runtime-1.0.0/runtime.cjs --help
node --test --test-concurrency=4 next/tests/contracts/*.test.cjs next/tests/native/*.test.cjs next/tests/recovery/*.test.cjs next/tests/performance/*.test.cjs
```

这些用例使用临时目录和模拟命令。另可运行 `node next/tests/performance/idle.cjs`，以 24 个独立进程和临时主目录统计首次列出适配器、480 次状态查询、480 次插件声明读取和 Linux 进程常驻内存。运行时不调用模型，结果用于同环境对照。涉及工作树的测试提取桌面源码，先运行 `node next/cindy/prepare.mjs`。更改插件、适配器清单或桌面共用核心后，先重新运行 `pack.py`。单独重建运行包时，桌面依赖与已发布插件不一致会报错。

## 跨端消息

除标准版和舰艇接收程序外，`pack.py` 还生成可独立选用的 `crush-messages-1.0.0.zip`。消息包包含舰艇客户端及其运行核心、消息服务、手机网页、服务说明和校验清单。桌面首次启动不运行消息服务。按[跨端对话](../docs/runtime/MESSAGES.md)单独启用需要的入口。

在下节构建 Linux 舰艇并创建临时目录 `$run` 之后，用以下命令检查隔离服务、浏览器和已组装的桌面。浏览器测试需要本机安装 Chrome、OpenSSL 和锁定的 Playwright Core。HTTPS 用例在隔离网络中使用一次性证书和测试域名。最后一个命令只运行两个本地临时客户端，不计入四机验收。

```sh
CRUSH_QA_SUITE=messages bash next/tests/cross-device/vessel.sh "$bridge"
CRUSH_QA_SUITE=mobile bash next/tests/cross-device/vessel.sh "$bridge"
CRUSH_QA_VESSEL="$bridge" bash next/tests/packaged-history.sh messages
messages=next/out/crush-messages-1.0.0.zip
python3 -B next/tests/cross-device/message_matrix.py --loopback --vessel "$bridge" \
  --package "$messages" --sha256 "$EXPECTED_MESSAGES_SHA256" --output "$run/loop.tsv"
```

桌面页面另有[独立检查](../tests/cross-device/messages-page.mjs)。按下文准备 Cindy 源码及锁定依赖后，在临时用户和隔离网络中运行。夹具使用真实共享任务、跨端对话组件和合成的只读接口，等待首次状态读取完成，再检查正文可见性、输入框、按钮和横向溢出。每个组合记录开始和结束时的画面，往返导航另存对话页面。测试不会提交草稿。Ubuntu、macOS、Windows 表示浏览器模拟的平台样式。

```sh
node next/tests/cross-device/messages-page.mjs --browser /opt/google/chrome/chrome --output "$run/messages-ui"
```

默认检查两种尺寸、明暗两种主题和三种平台样式。七种授权和回执状态，加上从共享任务进入对话、填写草稿后返回列表的路径，共 96 个组合。对照 `summary.json` 的结果与 `overview.png` 系列总览。打包程序中的系统确认框、插件停用及权限变化由 `packaged-history.sh messages` 另验。

Cindy 注册的「迁移助理」和「设置搜索」也引用了共享任务页面。在 Ubuntu 准备相同的依赖、Chrome 和 bubblewrap，再运行[设置页面回归](../tests/cross-device/settings-pages.sh)。两条命令分别核对 20 和 80 个组合，保留原始页面、交互断言和超时值。每次使用独立网络、空用户目录和只读的 Cindy 检出。截图、总览和结果存入 `next/.work/qa/` 下的新目录。

```sh
bash next/tests/cross-device/settings-pages.sh setup-migration
bash next/tests/cross-device/settings-pages.sh settings-search
```

测试时临时替换两份测试工具脚本。浏览器通过隔离网络的回环地址读取超过 24 MiB 的内存资源，避开浏览器调试连接的单次传输限制。使用页面打包器原有的内容、响应类型及内容安全策略。独立构建页面时，将两个未配置的服务清单地址显式定义为 `undefined`，让程序采用原有默认值。检查完成后关闭服务。未绑定主机端口，也不写入正式应用设置。

### Electron 关联页面

Ubuntu 上从 Git 根目录运行，使用与构建一致的 Node、Cindy 依赖、Electron 42.11.16 Linux x64、bubblewrap、Xvfb、xauth、xdpyinfo 和 D-Bus。包含区域截图的批次还需要 xdotool。核对截图需要 Python 3.11 以上和 Pillow。保留已核验的 0.8.5 和 1.0.0 派生树，将 `ELECTRON_OVERRIDE_DIST_PATH` 指向已校验且含 `electron` 文件的发行目录。

```sh
bash next/tests/cross-device/electron-pages.sh --plan
bash next/tests/cross-device/electron-pages.sh crush-native teammate-inbox-archive
bash next/tests/cross-device/electron-pages.sh --plan-all
bash next/tests/cross-device/electron-pages.sh --batch "$PLAN_DIR/results/plan.json" 1/36
```

日常使用 `--plan` 比较 1.0.0 和当前索引树。只改后端时，空计划表示这次未选中页面，不能作为页面通过的证据。第二条可选页复测。候选回归使用第三条 `--plan-all`，按 Cindy 注册表、依赖和各页默认视口枚举简体中文、明暗两套主题。每次执行均输出独立目录。把全量计划所在的夹具目录赋给 `PLAN_DIR`，第四条命令运行第 1 批，依次到 `36/36`。每批按整页分配，覆盖全部组合。保留每批的 `results/check/*/summary.json`、同目录的 `source-tree.txt` 和截图。汇总会拒绝源码树不同、缺页或重复的结果。将全部通过的各批目录集中到 `BATCH_ROOT` 后执行下列命令。

```sh
python3 -B next/tests/electron_summary.py "$PLAN_DIR/results/plan.json" \
  "$BATCH_ROOT"/*/results/check/*/summary.json
```

区域截图夹具用画面坐标 (150, 180) 检查首个元素。启动带 `region-capture` 的批次时，仅在新建的 Xvfb 里把系统指针停到左上角，防止窗口居中后产生迟到的移动事件。保留初始吸附、相邻元素、层级切换和选择断言。测试超时维持原值。

`BATCH_ROOT` 仅包含此次通过的完整批次，复测失败页时保留旧证据并重跑相关整批。汇总核对版本、页与用例集合、每个视口、实际截图、概览和清理结果。重复、遗漏、未声明图片、错误或跨版本拼接均会失败。检查器仅输出计数和摘要，宿主 API 未提供项及告警单列。它们不证明真实外部系统的运行情况。

脚本在私有网络和虚拟桌面中使用回环源，保留内容安全策略，窗口可见并按设备分辨率截图。两处未配置的服务清单地址采用默认值。测试用户、显示凭据和运行器调整仅存在于隔离环境或本轮夹具目录中。

同版重复检查可复用[已核对的增量计划](../reports/2026-12-18-crush-100-plan.json)。例子只运行该计划的原生对话页，共 6 个组合。先核对当前树，换树后重建计划。完整候选继续使用 `--plan-all`。

```sh
bash next/tests/cross-device/electron-pages.sh --batch next/reports/2026-12-18-crush-100-plan.json 25/35
```

### Provider 共享申请

用同一份 Cindy 测试依赖运行[共享申请界面检查](../tests/cross-device/provider-page.mjs)。当前测试页面在 Chromium 中使用中文按钮和模拟回执，不实际发送邀请。准备空白隔离目录 `run` 后执行下列命令。

```sh
node next/tests/cross-device/provider-page.mjs --browser /opt/google/chrome/chrome --output "$run/provider-ui"
```

6 个场景各跑 3 种平台外观、明暗主题与 2 种窗口尺寸。核对批准、拒绝、过期、无关决定、关闭后释放监听器和出错后的手动重试。另用桌面 Vitest 跑 `ProviderShareApplyDialog.test.tsx` 与 `ProviderShareGlobalHost.test.tsx`，确保相反顺序送达的决定回到对应的请求。主进程的 `providerShareGuestPolling.test.ts` 单独核对服务端状态查询。

## 独立远控与页面

`pack.py` 生成 `crush-control-1.0.0.zip`，终端、整屏和文件许可相互独立。服务需用户显式启动。先按下一节构建隔离舰艇并设置 `bridge`，用固定 Node.js 版本执行以下命令。

```sh
node next/out/control-1.0.0/control.cjs describe
node --test next/tests/control/*.test.cjs
CRUSH_QA_SUITE=control bash next/tests/cross-device/vessel.sh "$bridge"
CRUSH_QA_VESSEL="$bridge" bash next/tests/packaged-history.sh control
CRUSH_QA_VESSEL="$bridge" bash next/tests/packaged-history.sh control-pair
CRUSH_QA_VESSEL="$bridge" bash next/tests/packaged-history.sh control-direct
node next/tests/cross-device/control-page.mjs --browser /opt/google/chrome/chrome --output "$run/control-ui"
```

先设置 `run` 为新的输出目录。成品用例另需 Linux X11 工具、Xvfb、xev 和 xdotool。测试只在单独的进程、文件和网络空间里运行，生成临时登录状态并模拟锁屏。使用实际终端、隔离显示器、窗口和原生输入。界面测试采用 14 个合成状态、3 个平台样式、明暗主题和 2 个窗口尺寸。用例包括键盘焦点、授权撤销、逐份接收文件和进入共享任务后返回。

双桌面用例分别走舰艇中继（`control-pair`）和隔离回环直连（`control-direct`）。两个成品进程各有临时主目录、Xvfb 和远控服务，使用同一隔离环境内的合成身份。两端分别确认后，检查终端写入的回执、主机上两次变色能否在控制端显示，以及按住键时停掉控制端服务能否释放按键。最后撤销主机授权，核对不能重新配对。该测试无需登录真实用户，不验证物理桌面或跨机直连。

## 工程协作与外部审查

`pack.py` 将 [工作流](../docs/runtime/WORKFLOW.md) 和 [Orca](../docs/runtime/ORCA.md) 打成两个独立包。后者包含完整工作流。执行以下命令前，先按下一节设置隔离的 `bridge`。用例使用本机临时 Git 仓库、模拟原生 CLI 和模拟外部审查，不访问真实模型或现有 Orca 终端。

```sh
node next/out/workflow-1.0.0/workflow.cjs describe
node next/out/orca-1.0.0/orca.cjs describe
node --test next/tests/workflow/*.test.cjs
CRUSH_QA_SUITE=workflow bash next/tests/cross-device/vessel.sh "$bridge"
CRUSH_QA_VESSEL="$bridge" bash next/tests/packaged-history.sh workflow
```

应用测试从尚未发出的普通草稿进入工程面板，先拒绝再确认同一计划。它核对原生执行次数、人工放行、原始回执、重新打开、停用和草稿内容。另用 `tests/cross-device/workflow-page.mjs` 检查宽度、主题和平台样式。弹窗不依赖正式用户。

[实测节点](../docs/runtime/WORKFLOW.md)要求在每个执行端固定工程外的测试套件。仅使用经本机操作者审核的文件和依赖。隔离集成会分别调用通过、失败、未配置三种执行端，核对回执归属与披露范围。单端验证不需要在线模型。

正式复核工作流时，另准备 JRE 与已校验的 tla2tools 1.7.4。将 `TLA_HOME` 指向含 `jre/bin/java` 和 `tla2tools.jar` 的目录，也可分别设置 `JAVA` 和 `TLA2TOOLS`。在主仓根执行 `python3 -B next/tests/workflow/checks/verify.py`，同时保留相邻的 Rust 源码。四个模型覆盖 23 个故障注入。其中 7 项检查回执和重连，5 项检查[分支汇合、撤权与唯一派发](../tests/workflow/checks/WorkflowDependencies.tla)，7 项检查[账本恢复和重复执行](../tests/workflow/checks/LedgerRecovery.tla)，4 项检查[首次并发打开](../tests/workflow/checks/LedgerFirstOpen.tla)。逐项核对反例，分别运行恢复可达性见证与正常模型全量检查。源码指纹不符时，逐项复核[模型](../tests/workflow/checks/WorkflowGate.tla)与实现的对应关系，完成复查再加 `--refresh` 更新清单。

## 舰艇任务协作

`pack.py` 还会生成独立的 `crush-vessel-1.0.0.zip`。包内的运行核心与标准版相同，另有 5 个文件，提供经核对的舰艇连接组件、接收程序、命令行和操作说明。服务端是独立的 Rust 可执行文件。运行方式和边界见[舰艇任务协作](../docs/runtime/VESSEL.md)。

以下命令在已准备好锁定依赖的 Linux 上运行。使用 Rust 1.97、Node.js 22.22.3、bubblewrap 和临时目录。成品演练还需要已组装的 Linux 包、Xvfb、D-Bus、Playwright Core 和 xdotool。

```sh
cargo build --manifest-path rust/Cargo.toml --locked --offline -p bridge-kernel --bin bridge --release
bridge=$(realpath "${CARGO_TARGET_DIR:-rust/target}/release/bridge")
bash next/tests/cross-device/vessel.sh "$bridge"
CRUSH_QA_VESSEL="$bridge" bash next/tests/packaged-history.sh vessel
```

第一组使用全新的合成成员、两个本机用户目录和独立舰艇。第二组通过独立显示器操作打包后的桌面，先取消、再确认。两组都使用合成 CLI，不会把真实登录或对话挂入测试环境。

四机验证仅适用于已经授权的私网和主机，需 Python 3.11 以上。先提供三个现有 SSH 别名及各机允许放临时夹具的数据目录。测试核实已有主机密钥、实际到达地址和临时包的 SHA-256。由 Ubuntu 临时舰艇中转，不涉及安装或生产服务。每个方向检查一次正常任务和一次中断恢复。另排队一条公开测试任务，收回权限后必须拒绝领取。第二个脚本只切断接收端测试通道，发起端持续查询，等满 45 秒验证旧心跳失效。两个脚本各使用新的输出文件。

```bash
set -e
client=next/out/crush-vessel-1.0.0.zip
mkdir -p next/.work/validation
run=$(mktemp -d next/.work/validation/flows.XXXXXXXX)
peers=(--mac "$MAC_ALIAS" --mac-scratch "$MAC_TEMP"
  --desktop "$DESKTOP_ALIAS" --desktop-scratch "$DESKTOP_TEMP"
  --laptop "$LAPTOP_ALIAS" --laptop-scratch "$LAPTOP_TEMP")
args=(--vessel "$bridge" --package "$client" --sha256 "$EXPECTED_CLIENT_SHA256" "${peers[@]}")
python3 -B next/tests/cross-device/task_matrix.py "${args[@]}" --output "$run/tasks.tsv"
python3 -B next/tests/cross-device/vessel_partition.py "${args[@]}" --output "$run/partitions.tsv"
messages=next/out/crush-messages-1.0.0.zip
python3 -B next/tests/cross-device/message_matrix.py --vessel "$bridge" --package "$messages" \
  --sha256 "$EXPECTED_MESSAGES_SHA256" "${peers[@]}" --output "$run/messages.tsv"
control=next/out/crush-control-1.0.0.zip
python3 -B next/tests/cross-device/control_matrix.py --vessel "$bridge" --package "$control" \
  --sha256 "$EXPECTED_CONTROL_SHA256" "${peers[@]}" --output "$run/control.tsv"
workflow=next/out/crush-workflow-1.0.0.zip
python3 -B next/tests/cross-device/workflow_matrix.py --vessel "$bridge" --package "$workflow" \
  --sha256 "$EXPECTED_WORKFLOW_SHA256" "${peers[@]}" --output "$run/workflow.tsv"
python3 -B next/tests/check_matrix.py --check-workflows "$run/workflow.tsv" \
  --task-client "$workflow" --task-vessel "$bridge"
```

`EXPECTED_CLIENT_SHA256` 来自已经核对的候选清单。消息补测使用同样的主机与临时目录，`EXPECTED_MESSAGES_SHA256` 取自独立消息包的发行摘要。数据行只记录平台、运行时版本、网络类别、结果、耗时和构建摘要。以下命令对照当前包和服务端检查断线记录，确认每个方向都等满 45 秒、离线提交返回 403、原编号可追回并去重。只核验证据时使用 `--check-partitions`，首次归档可将其换成 `--record-partitions`。补测不增加通过的矩阵项。

```sh
python3 -B next/tests/check_matrix.py --check-partitions "$run/partitions.tsv" \
  --task-client "$client" --task-vessel "$bridge"
python3 -B next/tests/check_matrix.py --check-messages "$run/messages.tsv" \
  --task-client "$messages" --task-vessel "$bridge"
python3 -B next/tests/check_matrix.py --check-control "$run/control.tsv" \
  --task-client "$control" --task-vessel "$bridge"
```

长时间的任务若因测试进程退出而中断，可以按网络分别运行断线补测。每次均创建新的隔离服务和对端。只重跑未完成的整条网络。失败时输出各端最后五次请求的固定操作名、状态码及用时，状态码 0 表示没有读到完整响应。记录不含请求正文、设备绑定和回复内容。

```bash
for net in LAN Tailscale; do
  python3 -B next/tests/cross-device/vessel_partition.py "${args[@]}" \
    --path "$net" --output "$run/partitions-$net.tsv"
done
python3 -B next/tests/check_matrix.py \
  --check-partitions "$run/partitions-LAN.tsv" "$run/partitions-Tailscale.tsv" \
  --task-client "$client" --task-vessel "$bridge"
```

两份文件各需包含同一网络的 12 个方向。校验程序保留原始数据行，按 LAN、Tailscale 顺序拼接，再检查全部 24 个方向的结果和摘要。`--record-partitions` 也接受两份文件。只传单份时须为完整的双网结果。

消息补测涵盖手机 HTTP 协议、桌面连接器和模拟私聊适配器。正常路径和断线补测使用同一个舰艇包。消息补测改用同版的独立消息包。验收脚本分别核对两份客户端、舰艇二进制和夹具摘要。用 `--record-messages` 归档完整 24 个方向，单机回环结果不计入实机证据。

工作流矩阵需要四机都有本机 Git。使用已核对的 `EXPECTED_WORKFLOW_SHA256`，每次轮换一台调度设备，其余设备分别执行和验证。每条路径应有两次只读调用，首个执行端应有一条实测回执，另两端各两条。每组分别检查首轮汇合、并行中断、原号恢复与排队撤权。用 `--loopback` 替换设备参数可做单机模拟。四机报告经核对后可将 `--check-workflows` 改为 `--record-workflows` 独立留存，单机结果不能用于此命令。

远控矩阵使用刚生成的独立远控包摘要 `EXPECTED_CONTROL_SHA256` 和三端匹配的原生 PTY 文件。两种网络各跑 12 个方向，每个方向分别核实终端和整屏的正常、断线、重连与撤权。终端只运行固定回显程序。整屏路径使用合成图像和键鼠事件，禁止接触当前用户的实际桌面。仅回环演练时传 `--loopback` 并省略远端参数，不能写入实机表。首次归档用 `--record-control`。物理显示器、真实键鼠和文件系统对话框需要按平台另验。

任务矩阵首次归档先用同一命令，将 `--check-partitions "$run/partitions.tsv"` 换成 `--record-tasks "$run/tasks.tsv"`。更新任务矩阵前先保留完整副本，使用 `--previous-task-run` 指向该副本。若已有断线记录，两个报告必须对应相同的客户端和服务端。验证脚本拒绝方向缺失、混用构建和覆盖不一致的记录，保留远程终端与整屏原来的验收结果。

## 隔离复测

按[分级测试范围](../docs/architecture/CRUSH-INTEGRATION.md#分阶段验证)增量验证。修改单个桌面入口后，可以给 `node next/cindy/compile.cjs` 传入一个或多个入口名或路径片段，只重建匹配目标。共享模块和打包配置改动须覆盖所有引用者。修改授权、身份或执行回执时同时跑相应安全反例。功能批次复测集成，失败用例单独重现。候选再核对完整分片、隔离安装与平台资源。

`management` 走对话中的管理中心，验证分类、草稿和跳转。`catalog` 从本地固定市场构建完整目录并核对重启后的装卸状态，不运行目录中声明的工具。

完整成品回归可用 [汇总脚本](../tests/packaged_summary.py)。在 Git 根目录准备好三平台构建所用的同一版 Linux 外壳、DEB、六个服务 ZIP 及各自展开目录，保留旧版外壳供升级测试使用。先将 `CRUSH_QA_VESSEL` 设为本次隔离测试的 Rust 可执行文件，`CRUSH_QA_PREVIOUS_0511` 设为下文提取的 0.5.11 应用目录，`CRUSH_QA_CATALOG` 设为本机已核验的插件市场副本。三个变量都需要导出。

```sh
mkdir -p next/.work/qa
receipts=$(mktemp -d next/.work/qa/receipts.XXXXXXXX)
python3 -B next/tests/packaged_summary.py "$receipts" --run \
  baseline upgrade-0511 upgrade upgrade-065 upgrade-070 upgrade-075 upgrade-080 upgrade-085 upgrade-090 upgrade-095 upgrade-099 rollback-095 rollback-099 rollback-0510 upgrade-active pending \
  native pi archive changed no-schema mismatch logout switch review draft restart busy features \
  resident plugins management catalog settings settings-context settings-plugins vessel messages workflow \
  control control-pair control-direct idle
python3 -B next/tests/packaged_summary.py "$receipts"
```

脚本在每项测试前后核对构建及脚本摘要，逐文件比对 ZIP 和展开目录。每项成功后单独创建一份本地记录，失败时保留原始夹具和日志。可对同一构建仅用 `--run` 重测未完成的场景。整理结果时拒绝缺项、重复场景和混合构建，输出只含测试分类、摘要与空闲采样。更换构建或测试代码后请另建目录。只运行单个检查仍可使用原来的命令。

在已组装 Linux 候选包的 Ubuntu 环境执行以下命令。测试需要 bubblewrap、Xvfb、D-Bus、Playwright Core 与 Node.js 22.13 以上。脚本为每次运行单独建立离线环境、进程空间和临时用户目录，使用合成的 Codex 工具及历史记录。正式桌面、现有配置与登录状态均不参与。截图和结果保存在忽略的 `next/.work/qa/`。

```sh
for caseName in plugins native pending pi idle archive changed no-schema logout mismatch switch features review draft restart busy settings settings-context settings-plugins
do
  bash next/tests/packaged-history.sh "$caseName" || exit 1
done
python3 -B next/tests/check_matrix.py
```

用例 `plugins` 在真实成品界面检查分类、状态、停用、重新启用和卸载后重启。用例 `pi` 先取消安装，再明确安装、停用、启用、卸载并重启，最后用模拟 Codex 接续原线程。用例 `idle` 持续读取状态 130 秒，观察按需工作进程回收，并统计隔离应用进程树的采样数据。另有九条升级用例仅在持有对应旧版成品时运行。`baseline` 只读挂载本机已经过摘要核对的 0.5.10 安装目录，`upgrade` 和 `upgrade-active` 读取 `next/.work/build/linux-shell` 下的 0.6.0。执行 `bash next/tests/packaged-history.sh baseline` 或将参数设为另两个用例名。`upgrade-065` 使用独立保留的 `next/.work/build-065/linux-shell`，升级前核对 0.6.5 的应用摘要。`upgrade-070` 与 `upgrade-075` 分别读取独立保留的 `build-070/linux-shell` 与 `build-075/linux-shell`，均先核对旧包摘要。`upgrade-080` 以同样的方式检查 `build-080/linux-shell` 并从 0.8.0 升级。`upgrade-085` 从同级 `build-085/linux-shell` 升级，先核对其应用摘要。`upgrade-0511` 从已校验的 0.5.11 直接升级，使用下列命令把原包解到新目录，不安装软件。所有用例仅在隔离目录建立合成旧数据，旧程序与新程序共享这份临时数据，测试结束不写入正式配置。

```sh
(
set -e
mkdir -p next/.work/qa
previous=$(mktemp -d next/.work/qa/previous.XXXXXXXX)
deb=next/.work/validation/release-0.5.11/bridge_0.5.11_amd64.deb
echo "f4e22208b5ceab56451d38a473a5138b6e5b9640eb163e6de900e80854172ec5  $deb" | sha256sum --check
dpkg-deb --extract "$deb" "$previous"
CRUSH_QA_PREVIOUS_0511="$(realpath "$previous/usr/lib/bridge-vessel")" bash next/tests/packaged-history.sh upgrade-0511
)
```

0.5.11、0.6.0、0.6.5、0.7.0、0.7.5、0.8.0、0.8.5、0.9.0、0.9.5 和 0.9.9 用例还要确认停用和卸载决定保持有效。重新启用旧插件后，读取状态只显示有更新，明确请求更新后核对目标版本和原会话绑定。`upgrade-active` 额外持有 Claude 面板的独占使用权，验证更新连续两次延后、其他组件正常更新、释放后可再更新。旧版 Codex 缺少当前恢复授权时必须阻止发送，更新后由用户手动重试一次。

三个回退用例逐次核对四次启动的版本、应用摘要、会话绑定和调用记录。`rollback-095` 和 `rollback-099` 使用同一份合成数据，`rollback-0510` 使用原版本的独立目录与本次自动备份。不能在真实用户目录执行测试夹具。参见[升级与回退](../docs/runtime/UPGRADE.md)。

用例 `pending` 让模拟引擎暂缓返回恢复能力，确认正文已显示、操作按钮仍禁用，再放行检测，核对首次选择。主动传入相反的操作以验证拒绝路径。观察原生恢复、只读归档、选中后记录变化、缺少恢复协议、登录失效、返回错误线程和重开时配置切换。`features` 检查能力展示不会触发会话创建。`review` 和 `draft` 分别在导入和新建会话发出首条指令后模拟原生进程中断，检查未决状态、旧修订号拒绝、用户核对及同一原生线程的下一条指令。`restart` 在核对前重启应用，验证未决结果跨启动保留。`busy` 用独立运行包连接同一原生线程，先验证执行中的桌面会话拒绝接管，再验证退出后可以恢复。`settings` 在空白配置下逐项搜索。`settings-context` 另行检查关于页日志按钮、模型高级设置、宽屏内容宽度和内置壁纸定时切换。等待自动换图并重启应用约需 90 秒。

用例 `settings-plugins` 在临时目录生成一个离线 IM 插件。通过桌面的安装确认后，在设置中打开实际详情，核对停用、重新启用和卸载。另让桌面和临时的 Claude 配置指向同一个回环地址。依次从界面选择只保留桌面、只保留 Claude、同时保留，每次重置后检查原生配置未变。删除临时桌面连接后，重复提示应消失。该场景不启动 IM 或外部 MCP 服务。

可另行执行 [常驻插件场景](../tests/resident-plugins.cjs)。测试只从本地 Git 对象生成下面五个固定包，核对包摘要及宿主返回的身份后，在隔离桌面逐一确认安装。Git 仓库、用户目录和现用配置均不挂载到测试桌面。测试过程会运行这五个插件的启动逻辑，不执行工具调用，临时桌面随测试退出。不要将安装确认脚本用于正式环境。

```sh
CRUSH_QA_CATALOG=/path/to/crush-plugins bash next/tests/packaged-history.sh resident
```

该测试使用市场提交 `dec27fa5e491c75b3fe51eb8880ee7bcc7b13c9e` 的 `crush-artifact`、`crush-auto-pin`、`crush-github`、`crush-hooks` 和 `crush-open-in`。记录宿主的加载状态和整棵进程树的资源采样。逐个停用、启用和卸载，重启后只保留原来的八个随附组件。加载状态不区分页面或工作进程，测试不会据此推断各自的资源用量。

将三个设置用例输出的临时目录分别代入以下命令。一起核对默认搜索和[补充实测](../reports/2026-12-19-settings-102.tsv)，再写入本版证据列。三份结果的版本和 `app.asar` 摘要必须一致。记录不完整时保留既有清单。条件页面独立核对，默认搜索和历史版本列不受影响。不传 `--record-local` 时只核对结果。

```sh
python3 -B next/tests/check_matrix.py --record-local "$SETTINGS_DIR/results/settings.json" \
  --check-context "$CONTEXT_DIR/results/settings-context.json" \
  --check-plugins "$PLUGINS_DIR/results/settings-plugins.json"
```

候选归档前需先录入本次完整的四机任务、分区、消息、工程和远控结果，再执行下列命令。将 `CRUSH_QA_VESSEL` 指向本轮实测的舰艇可执行文件。检查会比对五份报告、当前服务 ZIP、夹具与舰艇的摘要。仅运行设置用例不足以通过此项。

```sh
python3 -B next/tests/check_matrix.py --verify-candidate "$CRUSH_QA_VESSEL"
```

安装外部命令前可在 Linux 上对已核实来源的官方程序做断网验证。将示例中的文件名替换为本地副本。ZCode 仅使用同一份 4.0.0 发布包附带的 CLI 0.18.0 脚本和内置服务商定义，不能传入个人配置。脚本为每个程序新建空主目录，不挂载现有登录环境。

```sh
bash next/tests/native/offline-cli.sh codex /path/to/codex
bash next/tests/native/offline-cli.sh claude /path/to/claude
bash next/tests/native/offline-cli.sh zcode /path/to/glm/zcode.cjs /path/to/config/provider/zcode-builtin.json
```

四机公开夹具从编译机的仓库根目录生成。`RUNTIME_099` 指向已核验的 0.9.9 标准包展开目录，内含 `runtime.cjs` 和 `SHA256SUMS`。旧清单及逐个文件都要匹配，临时用户分别生成原生探针和升级回退探针的独立回执。要复现本版报告附带的摘要，使用 `next/.work/cindy-100/` 下的固定源码和依赖，避免用指向其他目录的链接替代源码树。生成器已固定打包工作目录，从开发目录和 Git 根目录运行的结果一致。记录三份文件的摘要，只在已获授权的测试环境中使用这些公开文件和 [本地运行脚本](../tests/cross-device/run-isolated.py)。目标机使用本机 Node，按编译机给出的摘要检查每个脚本。

```sh
node next/tests/cross-device/runtime-probe.cjs > next/.work/runtime-probe.cjs
node next/tests/cross-device/runtime-probe.cjs --previous "$RUNTIME_099" > next/.work/upgrade-probe.cjs
node next/tests/native-history-probe.cjs > next/.work/history-probe.cjs
node next/tests/cross-device/approval-probe.cjs > next/.work/approval-probe.cjs
sha256sum next/.work/runtime-probe.cjs next/.work/history-probe.cjs next/.work/approval-probe.cjs next/.work/upgrade-probe.cjs
python3 -B next/tests/cross-device/run-isolated.py next/.work/runtime-probe.cjs RUNTIME_SHA256
python3 -B next/tests/cross-device/run-isolated.py next/.work/upgrade-probe.cjs UPGRADE_SHA256
python3 -B next/tests/cross-device/run-isolated.py next/.work/history-probe.cjs HISTORY_SHA256
python3 -B next/tests/cross-device/run-isolated.py next/.work/approval-probe.cjs APPROVAL_SHA256
```

运行脚本为每次检查提供空的临时用户目录，仅传入系统必需变量及 Node 路径。运行核心夹具先确认生成的启动器可执行，再核对所有测试命令来自临时目录。若出现 `fixture-not-executable`，改用允许执行程序的系统临时目录，保留原磁盘的权限设置。工作树操作仅执行计数回调。审批夹具从本版桌面源码打包，在不同写法的路径上分别检查同进程和跨进程占用、嵌套操作及释放。按操作标识和目录名核对锁库文件的 SHA-256 文件名。Mac 仅忽略与实际锁库配对的 `._` 元数据，孤立条目、缺少锁库或额外锁库都会失败。输出同时标明测试盘是否区分大小写，以及是否存在可测的临时目录别名。这些检查覆盖本机绑定、模拟协议、导入限制和占用保护，不代表跨端业务已经验收。

全量桌面测试使用同一源码、环境和配置文件。使用 `.nvmrc` 固定的 Node.js 和桌面配套的 `apps/ripgrep-bin/linux-x64`、`apps/pi-bin/linux-x64`、SQLite 原生模块和向量扩展。隔离本机主目录，避免加载个人 CLI 资料。使用与测试中示例路径无重叠的工作目录，例如 `/checkout/apps/desktop`。先在隔离的桌面工程目录通过 `vitest list --filesOnly --json=/results/targets.json` 导出文件清单，再用 `vitest run --shard=1/5 --reporter=default --reporter=json --outputFile.json=/results/part1.json` 的形式分片，依次替换分片编号和输出文件。各分片使用独立的临时目录和用户目录。汇总时运行 `python3 -B next/tests/desktop_summary.py /results/targets.json /results/part*.json`。脚本检查文件集合、重复、断言计数和失败状态，输出只包含数字及清单摘要。可选程序的专项测试另报。

可选用例使用同一版源码和测试清单，隔离外网，使用空用户目录及本机合成响应。对每份通过的专项报告，在汇总命令后追加一次 `--supplement /results/optional.json`。脚本按桌面工程内的相对路径及完整用例名匹配。多次通过只计一次，默认已经通过的单列。文件或用例无法匹配、名称有歧义、用例状态与计数冲突时停止汇总。专项数据保留默认结果中的原始跳过数。追加 `--list-skipped` 时，`skippedByFile` 给出补测去重后仍跳过的用例数，只列桌面工程内的相对文件名，不列测试名称、绝对路径或日志。`todo` 单列。

下列[离线专项脚本](../tests/native/desktop-probe.sh)用于 Linux x64。准备下文的 Linux 发行资源、指定 Node.js 版本、匹配的 Electron 目录和已核实来源的公开命令。脚本分别创建隔离的进程空间、回环网络、空用户目录和缓存，仅在 `next/.work/qa/` 保存测试报告。CLI 路径指向独立的测试发行文件。Codex 的目录应包含 `bin/codex` 及配套资源，SVN 的目录应包含 `bin/svn`、`bin/svnadmin` 和对应运行库。各行均可单独执行。

```sh
export ELECTRON_OVERRIDE_DIST_PATH=/path/to/electron-linux-x64
bash next/tests/native/desktop-probe.sh codex /path/to/codex-package
bash next/tests/native/desktop-probe.sh claude /path/to/claude /path/to/codex-package
bash next/tests/native/desktop-probe.sh binding /path/to/claude /path/to/codex-package
bash next/tests/native/desktop-probe.sh mcp /path/to/claude
bash next/tests/native/desktop-probe.sh svn /path/to/svn/usr
bash next/tests/native/desktop-probe.sh aliases
bash next/tests/native/desktop-probe.sh revoke
bash next/tests/native/desktop-probe.sh long
```

`revoke` 在隔离回环服务上运行 9 个模拟账号切换用例和 3 个传输中断回归，核对撤权拒绝、受理未知及不重发。此组已包含在启用回环的桌面全量测试中，单独复跑不累加。

脚本串行执行文件，核对每组通过数。取打印的临时目录中的 `result.json` 作为一份专项报告。`mcp` 测试还要观察五轮连接建立与释放，并用公开的插件 SDK 复算工作区指纹。`aliases` 在挂载空间内创建两个指向同一目录的路径，确认它们使用同一把审批锁。`long` 打开原有的五万条消息压力测试。耗时对整机负载敏感，请在其他重任务结束后测量。

## 准备本地依赖

在 `next/.work/build-100/` 下按平台准备以下输入。版本为 Electron 42.11.16 与 Cindy 0.1.184。原生插件须与平台、CPU 和 Electron ABI 匹配。

| 目录 | 内容 |
|---|---|
| `linux-deps/` | 经过校验的 Linux 发行版 resources 目录，含公共资源、原生模块、平台工具及第三方声明 |
| `win-deps/`、`mac-deps/` | 对应发行版完整的 `resources/` 或 `.app/Contents/Resources/`，包含该平台专用的网络模块、远程服务、文件服务、原生组件和许可声明 |
| `linux-shell/` | 全新 Linux Electron 发行包，将主文件改名为 bridge-vessel |
| `win-shell/` | 全新 Windows Electron 发行包，将主文件改名为 crush-bridge.exe |
| `mac-shell/舰桥.app/` | 全新 macOS Electron.app 改名后的目录 |
| `pi-archives/` | 固定版本的 Pi 官方压缩包和 `Pi-LICENSE`，保留原包文件名 |

Pi 的官方来源和摘要取自固定源码中的 `tools/pi/latest.json`。本轮使用 Pi 1.10.0 的 `pi-linux-x64.tar.gz`、`pi-windows-x64.zip` 或 `pi-darwin-arm64.tar.gz`。把同一版本根目录的 `LICENSE` 原样保存为 `Pi-LICENSE`。安装包保留离线资源。单独打包的 `crush-pi` 经过用户确认安装、校验摘要和启用后，宿主才准备运行文件。已验证的本地版本可复用。默认启动不解包 Pi，模型权重需另行准备。

macOS 组装使用全新的 arm64 Electron 外壳，在本机签名前为主程序分配独立的构建 UUID。保留语音、录屏、文件夹、通讯录和本地网络的权限用途说明。说明文字不会授予权限。更新已有安装的资源时保留原主程序。请从图形桌面验证「本地网络」权限及舰艇心跳。终端启动的检查无法覆盖图形程序的网络授权。

每个系统单独准备发行文件，保留原生组件的执行位。组装取件范围见[平台资源校验](platform-runtime.cjs)。脚本在临时目录重新解开固定版本的 app.asar，再用个人版编译结果生成新的 app.asar。组装前和成品生成后都核对网络模块、数据库、终端、向量扩展和桌面辅助程序的文件格式与 CPU 架构。远程服务用同版上游校验器核对版本、系统、架构、文件清单及整个发布目录的 SHA-256。缺件时停止组装。成品校验不启动服务。请在签名前运行这些检查，签名之后还须核对系统签名及服务发布摘要。

固定配置随 app.asar 分发。Linux 和 Windows 在创建浏览器会话时将拼写词典来源限定为本机目录，缺少词典时不自动下载。macOS 继续使用系统词典。更换平台依赖版本时请在新的构建目录重新组装。

使用 macOS arm64 直接组装时，脚本在暂存区编译菜单栏和灵动岛。跨系统组装时，先在可信的 arm64 Mac 编译这两个程序。只需下列脚本及同一派生树的 `native/menubar/Info.plist`、`native/menubar/macos-menubar-helper.swift`、`native/agent-island/macos-agent-island-helper.swift`。以全新目录接收产物。

```sh
node next/cindy/mac-helpers.cjs next/.work/cindy-100/apps/desktop/native ./mac-helpers
```

核对传输摘要后，将输出目录完整放入组装机的 `next/.work/build-100/mac-helpers/`，保留执行位。组装前后检查源码、程序和嵌入的菜单栏配置。`crush-macos-helpers.json` 只用于签名前比对，来源可信性和分发签名仍需单独验证。

以下命令使用子 Shell 固定新建文件的权限掩码，避免不同主机的组写入默认值混入 QA 包。

```sh
(
set -e
umask 022
node next/cindy/bundle.cjs linux
node next/cindy/verify.cjs linux
bash next/cindy/linux.sh
python3 -B next/tests/verify_linux_package.py
node next/cindy/bundle.cjs win
node next/cindy/verify.cjs win
node next/cindy/bundle.cjs mac
python3 -B next/cindy/macos.py
node next/cindy/verify.cjs mac
)
```

生成供隔离测试的 Windows ZIP 和 macOS tar.gz 时，先排除上游包内两组仅供构建使用的 npm 启动入口。成品校验要求所有符号链接都在应用目录内有效。还会核对主程序以及 `.node`、`.so`、`.dylib`、`.dll`、`.exe` 文件的处理器架构。Windows 仅允许固定目录下已逐一校验 SHA-256 的 32 位 ADB 和两个配套 DLL，其余程序和库要求 x64。以下脚本会再次核对目标程序，并在生成压缩包后逐项复读文件、目录和链接，macOS 另核权限位。加上 `--check` 可单独复验已有压缩包。

```sh
python3 -B next/cindy/archive_shell.py win
python3 -B next/cindy/archive_shell.py mac
```

Windows 组装在临时目录中调整 ExcelJS 依赖的层级，保留两个版本的 `archiver-utils` 和 `readable-stream`。四组依赖按完整子目录摘要和 Node 实际解析结果校验。ZIP 路径预算为 180 个 UTF-16 单元，预留本机解压目录的长度。归档工具会拒绝系统保留名、大小写冲突、Unicode 规范化后重名和越界链接。

在组装机生成[路径与表格测试夹具](../tests/cross-device/windows-archive.py)。脚本先复验正式候选 ZIP，再保留全部路径。只带入 ExcelJS、JSZip 和测试程序，其他文件均为空。第二条命令在已授权的 Windows 测试环境运行，摘要取自第一条命令输出。脚本使用 Windows PowerShell 自带的 ZIP 读取器解压到临时中文目录，逐项读回，再用 Node 工作线程验证中文、数字与公式。测试不执行应用主程序。

```sh
python3 -B next/tests/cross-device/windows-archive.py --prepare next/.work/windows-fixture.zip
python -X utf8 -B windows-archive.py --check windows-fixture.zip --sha256 FIXTURE_SHA256
```

Linux 输出在 `next/.work/ship/`。Windows 产物是完整的 win-shell 目录，保留 resources 与可执行文件的相对位置。Mac 构建目录仍使用舰桥.app，部署前改名为 `crush · 舰桥.app` 并在本机完成代码签名和验证。两个带 `unsigned` 标记的包也保存在 `next/.work/ship/`，仅供验证，未经实机签名或系统安装测试。上述步骤不会部署或重启在线服务。

测试舰艇内核时，隔离环境须同步只读挂载同一提交的 `rust/` 和 `static/`，并保留仓库相对路径。页面注册表和 Web 测试依赖前端公开资源。

`verify.cjs` 只读检查组装结果，包括内置端点、连接组件、默认八个插件、Pi 压缩包与许可、头像和 16 张壁纸。它不启动应用，也不访问用户配置。`verify_linux_package.py` 逐项核对 deb 与已测 Linux 目录中的文件、权限位及符号链接，不安装软件。桌面更新后，另行核对实际运行进程、界面就绪状态、启用组件及同一进程的舰艇心跳。系统钥匙串可能会要求本机用户确认新签名。未完成系统授权时，保留原凭据及加密方式，避免把上次运行记录当成当前上线状态。

### 用空目录重编译复核三端资源

Vite 编译多个入口时会保留已有分块。不要通过清理日常开发目录来排查打包差异。另用隔离工作副本，或在临时挂载空间中为 `apps/desktop/.vite` 指定一个新的空目录。保持同一份补丁、依赖、内置插件和构建参数，运行完整的 `node next/cindy/compile.cjs`。将 `FRESH_VITE` 指向这次生成的 `.vite` 目录，里面应有 `build` 和 `renderer`。

```sh
node next/tests/verify_vite_output.cjs "$FRESH_VITE" \
  next/.work/build-100/linux-shell/resources/app.asar \
  next/.work/build-100/win-shell/resources/app.asar \
  next/.work/build-100/mac-shell/舰桥.app/Contents/Resources/app.asar
```

[核对工具](../tests/verify_vite_output.cjs)从独立构建结果生成文件清单，逐项核对每个应用包内的文件名和 SHA-256。缺少入口、漏包、多余分块、重复路径、链接、移动到包外或内容变化都会使检查失败。总摘要按相对路径排序，每项依次输入 UTF-8 路径、一个零字节及文件 SHA-256 的 32 个原始字节。平台原生程序仍由各自的组装检查负责。

## 舰艇

```sh
cd rust
cargo test --locked -p bridge-kernel --bin bridge
cargo build --locked --release -p bridge-kernel
```

服务端独立使用现有的舰艇配置、设备授权与数据库。新接口为 `/api/vessel/workspace`，只向通过认证的设备返回其所属成员能够访问的工作区。不要在构建产物中放入服务地址或账号配置。
