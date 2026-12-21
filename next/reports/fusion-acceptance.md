# 八大项目融合验收表

**1.0.5 增量**　[验证记录](2026-12-22-crush-105.md) · [附件摘要](2026-12-22-crush-105-SHA256SUMS) · [接入、权限和现场待办](../docs/BACKLOG.md)

| 技术来源 | 代码与入口 | 已核对 | 后续 |
| --- | --- | --- | --- |
| Crush、Cindy | [桌面补丁](../cindy/post-105/ui.patch)与设备页 | 原有 8 个界面失败项和 20 个相邻场景通过，四机隔离升级、回退与重装通过 | 无旧配置的首次使用 |
| Kettu、Paseo | [桌面连接器](../cindy/desktop-connector.cjs)和[接入页](../cindy/post-105/access.patch) | 复用原有绑定、核对方向、预览和重新登记，三包内置插件一致 | 首次签发、多屏和跨端实测 |
| Antumi、T3 Code | [设备权限检查](../README.md#一键权限诊断) | 过期、改绑、撤权拒绝。保留原生执行端 | 一台 Windows 默认沙箱及实际客户端工具复查 |
| Orca、GUGU、Pontia | 工程协作、状态与用量 | 工作流成品隔离窗口通过，修正用量视图。仍沿用原机回执 | 真机工作流、移动端及外部渠道 |

**1.0.4 验收**　[本版验证](2026-12-21-crush-104.md) · [附件清单](2026-12-21-crush-104-SHA256SUMS)

| 来源 | 当前入口与复用 | 实测边界 |
|---|---|---|
| Crush 与 Cindy | 原会话、插件选择和数据回退，见[升级指南](../docs/runtime/UPGRADE.md) | 隔离双身份，三平台原生模块 |
| T3 Code | [原生运行服务](../docs/runtime/README.md)及 Codex 接续 | 真实 Codex 选定方向，其他 Provider 分验 |
| Kettu | [多设备与远控](../docs/runtime/CONTROL.md) | 双端合成显示、暂停、重新启用与撤权。物理多屏待验 |
| Orca | [工程工作流](../docs/runtime/WORKFLOW.md)的独立验证与回执 | 校验执行证据和中断恢复，未向外部审查服务派发任务 |
| Antumi | [审批和智能体](../docs/runtime/MANAGEMENT.md) | 保留批准、停用选择，真实额度需各账号核实 |
| Paseo | 可分开部署的运行、控制与消息组件 | 核对独立归档、按需安装和主机绑定 |
| GUGU | 既有授权身份及离线回执 | 断线查原结果，未知状态禁止自动重投 |
| Pontia | 授权项目交接和消息，见[跨端对话](../docs/runtime/MESSAGES.md) | 只查原机 Git 和交接文件是否存在。手机真实网络另验 |

**1.0.2 历史验收**　[版本报告](2026-12-19-crush-102.md)和[安装包清单](2026-12-19-crush-102-SHA256SUMS)对应同一版桌面。四端隔离测试可按方向查看[任务](2026-12-19-crush-102-matrix.tsv)、[分区](2026-12-19-crush-102-partitions.tsv)、[消息](2026-12-19-crush-102-messages.tsv)、[控制](2026-12-19-crush-102-control.tsv)、[工程](2026-12-19-crush-102-workflow.tsv)。独立服务沿用 1.0.0。

表中列出技术来源和对应实现。实机传输、模拟执行、正式配置验证分别记载。桌面源码路径相对于准备完成的 Cindy 源码树，其余相对于本目录的上级。

## 版本与能力

| 来源 | 验收项 | 目标版本 | 代码位置 | 界面或调用入口 | 运行结果与证据等级 | 测试证据 | 缺口和下一步 |
|---|---|---|---|---|---|---|---|
| Crush + Cindy | 上游兼容 | 0.6.5 → 1.0.2 | `cindy/prepare.mjs`、`tests/upstream_trial.py` | 准备源码、试合并、离线重建 | 源码固定 Cindy 0.1.184，独立发布目录重放后源码树一致 | [构建](2026-12-19-crush-102.md#构建) | 上游升级时重新检查补丁与依赖 |
| Crush + Cindy | 会话数据与升级 | 0.5.11 → 1.0.2 | `plugins/history/`、`packages/session-core/`、`tests/packaged_summary.py` | 原生对话、历史导入、升级后重新打开 | 实机隔离配置从 177 迁移到 179，恢复旧副本后再次升级 | [升级](2026-12-19-crush-102.md#升级) | 用回退前的备份恢复旧版本，保留迁移后的新数据 |
| Crush + Cindy | 分发与正式安装 | 1.0.2 | `cindy/bundle.cjs`、`cindy/verify.cjs` | 各平台桌面入口 | 三平台实机隔离启动，Ubuntu 与 Windows 已验证正式配置启动。Mac 正式配置待验 | [升级](2026-12-19-crush-102.md#升级) | 检查 Mac 钥匙串交互、签名、公证与 Windows 受限令牌 |
| T3 Code | 多实例 Provider | 0.6.0 → 1.0.2 | `packages/session-core/identity.cjs`、`plugins/agents/src/discovery.cjs` | 管理中心 → Agent → 配置，或 `adapter/inspect` | 模拟同名原生会话的不同配置，校验身份与路由 | [原生引擎](2026-12-19-crush-102.md#原生引擎) | 使用多账户实测配额和跨配置恢复 |
| T3 Code | 原生能力与恢复 | 0.6.0 → 1.0.2 | `adapters/`、`packages/agent-core/`、`services/workflow/native.cjs` | 对话选择引擎、`runtime/list`、工程协作 | 模拟原生引擎未登录、断线与恢复，保留失败原因 | [原生引擎](2026-12-19-crush-102.md#原生引擎) | 多引擎真实推理待验 |
| Kettu | 插件与设备协作 | 0.6.5 → 1.0.2 | `packages/plugin-sdk/`、`services/vessel/`、`../rust/kernel/src/vessel/runs/` | 管理中心 → 插件，设置 → 共享任务 → 协作执行 | 实机双网 24 个任务方向，模拟原生执行，核验重复投递与撤权 | [任务](2026-12-19-crush-102-matrix.tsv) | 检查连续离线时的服务端授权变化 |
| Kettu | 远程终端 | 0.8.0 → 1.0.2 | `services/control/`、桌面 `crushTerminal.ts`、`BridgeControlMedia.tsx` | 设置 → 共享任务 → 远程控制 → 终端。保留 SSH 入口 | 实机 PTY 与 ConPTY 固定回显，24 个方向 | [控制](2026-12-19-crush-102-control.tsv) | 补充交互式受限令牌、切换账户与系统锁屏 |
| Kettu | 整屏控制 | 0.8.0 → 1.0.2 | `services/control/`、桌面 `crushControlSurface.ts`、`BridgeControl.tsx` | 远程控制 → 整屏 → 显示器与画质。文件单独授权 | 实机传输，24 个方向使用合成图像与模拟输入 | [控制](2026-12-19-crush-102-control.tsv) | 逐项检查物理多屏热插拔、锁屏、隐私授权与直连 |
| Kettu | 可视化工作流 | 0.8.5 → 1.0.2 | 桌面 `CrushNativeShelf.tsx`、`WorkflowEditor.tsx`、`WorkflowGraph.tsx` | 对话 → 工程协作 → 选择验证分支 → 按依赖 → 核对执行计划 | Ubuntu 隔离桌面与模拟界面核对依赖、分支与计划 | [桌面](2026-12-19-crush-102.md#桌面) | 核对大型工程长链与无障碍操作 |
| Orca | 工程调度与任务归属 | 0.8.5 → 1.0.2 | `services/workflow/lead.cjs`、`scheduler.cjs`、`store.cjs`、`../rust/kernel/src/vessel/runs/workflow.rs` | `workflow.cjs lead`、`work` 和桌面工程协作 | 四端实机 8 组调度，核验首轮职责与会话独立性 | [工程](2026-12-19-crush-102-workflow.tsv) | 补充长时排队与换机 |
| Orca | 独立审查 | 0.8.5 → 1.0.2 | `services/workflow/plan.cjs`、`native.cjs`、`contract.cjs` | 无需另审、独立验证、跨引擎审查 | 模拟不同执行者，检查独立身份、会话、提交与依赖 | [工作流](2026-12-19-crush-102.md#工作流) | 跨引擎真实审查待验 |
| Orca | 实测回执 | 0.8.5 → 1.0.2 | `services/workflow/verification.cjs`、`reporter.mjs`、`../rust/kernel/src/vessel/runs/workflow.rs` | 工程协作 → 验证分支 → 实测明细 | 模拟原生结论，实机运行独立测试，拒绝缺失或错配的证据 | [工作流](2026-12-19-crush-102.md#工作流) | 扩大受信测试命令与故障样本 |
| Orca | 异常恢复 | 0.7.0 → 1.0.2 | `services/workflow/scheduler.cjs`、`services/vessel/worker.cjs`、`packages/session-core/ledger.cjs` | 暂停、核对原回执、显式恢复 | 实机断线后按原编号追查，未知结果停止重发 | [分区](2026-12-19-crush-102-partitions.tsv) | 继续追踪繁忙磁盘与并发写锁 |
| Orca | 可选外部执行接口 | 0.8.5 → 1.0.2 | `services/orca/adapter.cjs`、`command.cjs` | `orca.cjs inspect`、`lead` → Orca 外部审查 | 源码和模拟覆盖单独启用的外部审查接口 | [工作流](2026-12-19-crush-102.md#工作流) | 接入授权的真实外部执行端复核 |
| Antumi | 统一审批中心 | 0.9.0 → 1.0.2 | `CrushNativeShelf`、`crushNativeConsent.ts`、`packages/permissions/index.cjs` | 对话 → 管理中心 → 待处理 → 原对话 | Ubuntu 实机隔离审批与模拟，保留来源对话和权限范围 | [桌面](2026-12-19-crush-102.md#桌面) | 补充跨设备并发决定与长时间过期 |
| Antumi | 常驻智能体、技能与额度 | 0.9.0 → 1.0.2 | `Companions.tsx`、`QuotaDetails.tsx`、`packages/agent-core/` | 管理中心 → Agent、用量与配额 | 模拟伙伴暂停恢复、技能状态和配额显示 | [原生引擎](2026-12-19-crush-102.md#原生引擎) | 长时常驻与真实计费待验 |
| Paseo | 独立运行服务 | 0.6.0 → 1.0.2 | `services/local-runtime/`、`packages/plugin-sdk/` | `runtime.cjs`、本机连接 | 实机隔离服务与模拟原生程序，覆盖断线后本机完成 | [任务](2026-12-19-crush-102-matrix.tsv) | 验证升级期间的长任务与服务切换 |
| Paseo | 跨端共享同一插件实例 | 0.7.5 → 1.0.2 | `packages/plugin-sdk/shared-view.cjs`、`services/messages/gateway.cjs` | 桌面、手机网页、本人私聊 | 实机传输和模拟客户端共用会话，核验去重和限读 | [消息](2026-12-19-crush-102-messages.tsv) | 真实手机与 IM 组合待验 |
| GUGU | 持久身份 | 0.9.5 → 1.0.2 | `packages/session-core/identity.cjs`、桌面 `companion-cloud/state.ts`、`bridgePeers.ts` | 会话恢复、设备目录、伙伴连接 | 模拟并发会话，按用户、配置与原生编号区分身份 | [原生引擎](2026-12-19-crush-102.md#原生引擎) | 补充跨版本多账户重启 |
| GUGU | 离线交接 | 0.9.5 → 1.0.2 | `services/local-runtime/runtime.cjs`、`packages/session-core/index.cjs` | `handoff/save` → 查原编号 → `handoff/restore` → 本人确认 | 实机接收端隔离，心跳失效后拒绝离线提交并能按原编号追回 | [分区](2026-12-19-crush-102-partitions.tsv) | 持续检查数据库繁忙时的显式恢复 |
| GUGU | 技能去重 | 0.9.5 → 1.0.2 | `agents/shared/managed-skill-policy.ts`、`codex-global-skills.ts`、`agents/pi/bot-skill-policy.ts` | 原生技能发现和注入 | 源码与模拟核对多来源技能发现和去重 | [原生引擎](2026-12-19-crush-102.md#原生引擎) | 补充第三方技能升级与卸载回归 |
| GUGU | 资源监控 | 0.9.5 → 1.0.2 | 桌面 `main/process-monitor/`、Host `agent/runtime.ts` | 本机进程监视器、进程登记 | 模拟按进程去重，缺失指标保留未知状态 | [原生引擎](2026-12-19-crush-102.md#原生引擎) | 长时采样与多用户权限边界待验 |
| Pontia | 手机 PWA | 0.9.5 → 1.0.2 | `services/messages/mobile.cjs`、`services/messages/web/` | 自管 `/phone/` → 本人配对 → 添加到主屏幕 | 模拟手机浏览器和自管入口，验证配对与离线恢复 | [消息](2026-12-19-crush-102-messages.tsv) | 补充 iOS 与 Android 实机 |
| Pontia | 原生额度 | 0.9.0 → 1.0.2 | `quotaReading.ts`、`QuotaDetails.tsx`、`main/quota-overview/` | 管理中心 → 用量与配额 | 模拟各原生提供方的额度与缺失值 | [原生引擎](2026-12-19-crush-102.md#原生引擎) | 与真实账单逐项核对 |
| Pontia | 话题 | 0.9.5 → 1.0.2 | 桌面 `chatServerReadsCore.ts`、Host `chatServerReadsRuntime.ts`、`services/messages/` | 原有群话题列表、本人 IM 私聊 | 模拟话题读写与实机消息链路，检查归属 | [消息](2026-12-19-crush-102-messages.tsv) | 真实 IM 话题权限待验 |
| Pontia | 依赖调度 | 0.9.5 → 1.0.2 | `services/workflow/plan.cjs`、`scheduler.cjs`、`commands.cjs` | 工程协作 → 按依赖，或 `order=dependencies` | 模拟原生端、实机测试汇合与依赖阻断 | [工程](2026-12-19-crush-102-workflow.tsv) | 补充多层依赖与长期失联 |
| Pontia | 项目记忆 | 0.9.5 → 1.0.2 | `memory/documents.ts`、`botProjectMemory.ts`、`botProjectMemoryReview.ts` | 项目记忆及审阅接口 | 源码与隔离模拟核对文档范围和审阅 | [原生引擎](2026-12-19-crush-102.md#原生引擎) | 跨设备并发编辑冲突待验 |

## 真实外部环境单列

| 验收项 | 目标版本 | 代码位置 | 界面或调用入口 | 运行结果与证据等级 | 测试证据 | 缺口和下一步 |
|---|---|---|---|---|---|---|
| 真实 IM | 1.0.2 | `services/messages/inbox.cjs` | 本人私聊配对 | 模拟交互，真实账号待验 | [外部环境](2026-12-19-crush-102.md#外部环境) | 在授权测试会话中验证私聊、撤权与去重 |
| 物理手机 | 1.0.2 | `services/messages/mobile.cjs` | 自管手机网页 | 模拟安装和重连，手机实机待验 | [外部环境](2026-12-19-crush-102.md#外部环境) | 补验锁屏、切换网络和后台恢复 |
| 实际云端 | 1.0.2 | `services/messages/web/`、`services/messages/mobile.cjs` | 显式 HTTPS 入口 | 模拟反向代理，真实云端待验 | [外部环境](2026-12-19-crush-102.md#外部环境) | 单独核准入口后验证 HTTPS、配对与撤权 |
| 真实模型 | 1.0.2 | `adapters/`、`tests/native/` | 原生引擎各自入口 | 离线或模拟引擎，真实推理待验 | [外部环境](2026-12-19-crush-102.md#外部环境) | 按已授权模型和预算核对调用与额度 |
