# 可选 Orca 工程审查

`crush-orca-1.0.1.zip` 独立包含 [工作流](WORKFLOW.md) 和外部 Orca 接口。未启用时直接用 `workflow.cjs`，普通对话和 Cindy 团队不会启动 Orca。外部 Orca 本身需另外安装。命令只接受本机操作者传入的绝对路径，不接受网页、设备任务或模型指定的程序。先核对安装来源和包内校验表，再检查本机版本支持的命令。

```sh
node orca.cjs inspect --orca-bin /absolute/orca
node orca.cjs lead --orca-bin /absolute/orca --orca-run RUN --orca-from COORDINATOR --orca-to REVIEWER --public --workspace /absolute/public/demo --project demo --repo demo --allow codex
```

若本机入口是 Electron 可执行文件，另传 `--orca-entry /absolute/resources/app.asar.unpacked/out/cli/index.js`，使用安装目录内配套的 CLI。Windows 选择原生可执行文件。不要传带有登录、隧道或代理配置的包装脚本。

仅在独立公开系统用户下使用。准备专用公开 Run、协调端和一个不同的只读审查终端。审查端需要在 Orca 端自行读取派发并独立核对当前工程，按任务说明提交结果。操作者负责确认终端归属、权限及模型费用。连接器不能检查终端内部的会话和沙箱。若没有可用的独立接收端，请改用工作流内的原生审查。

选择验证分支中的「Orca 外部审查」并确认后，会核实版本命令集、运行实例、Run 代数和工作树，在指定 Run 新建一个提交审查任务，先试派，再派给固定接收端。传递运行、任务与尝试编号、提交号和固定审查格式。不会发送用户的原始需求、会话内容、执行者报告或代码正文。不会向终端注入键盘输入、读取终端正文、释放工作树或调用退役的自动协调命令。

Orca 的外部审查只产生待人工复核的意见。需要实际测试时，另选[原生验证分支](WORKFLOW.md#给验证分支配置测试)。原生验证分支不能改派给 Orca 来跳过实测。

执行记录保存在本机工作流。网络中断、外部程序切换、任务归属变化或结果不明确时，只能查询原编号。创建任务即视为有外部效果，不能自动再建。已派给外部终端的工作需在 Orca 端自行管理。结论绑定原提交和外部派发编号，显示摘要后须由人复核，不能替代独立原生会话审查。停用时先停止服务，重新用基础工作流包启动。保留已有执行记录和未确认事项。
