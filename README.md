# 舰桥和舰艇 · Bridge & Vessel

当前是 `develop/bridge-vessel` 开发分支。新版桌面以对话为首页，可在同一窗口打开 AI 网页。舰艇项目、对话库和本机 Agent 都可以独立安装、停用和卸载。

**[新桌面与插件的构建方法](next/README.md)** · [当前进度](next/docs/HANDOFF.md) · [验证范围](next/reports/2026-12-14.md)

下面保留 0.4.5 的发行说明和下载入口。新版尚未发布安装包。

<div align="center">

<img src="docs/assets/hero-banner.jpg" alt="Bridge v4 · 舰桥与舰艇" width="100%" />

## ⚓ Bridge v4 · 舰桥 × 舰艇

**把本机的 AI 写码工具收进自己的舰桥，顺手在局域网给小队架一艘舰艇。**

*Local-first AI coding workbench (Bridge) + self-hosted LAN team hub (Vessel).*

### 0.4.5 · 从任务回到现场

打开「伴航工作台」，按项目、工作号或标题查找任务。点「文件变更」分屏核对，点「讨论」回到同一卡的共享内容。「网页看卡」会在浏览器里打开这张卡，手机只显示当前登录成员有权查看的进度、结果和讨论。

在「舰艇项目」里可以查看全部已授权项目。本机最多同时登记 16 个项目接卡。查看、分派、拉取和本机执行分别核验，能看到项目并不代表 Git 已授权。出卡遇到断线，先按原请求找回结果。

四位同伴分别记住眼镜、耳饰、胸针和窗景。点「换同伴」试穿，点「选用」保存。按 Esc 放弃本次选择。关闭动效或设备没有可用图形后端时保留静态画面。外观仅存本机，切换同伴不会切换模型账号。点「今天」可回到原工作台。

在「小伙伴」里可以选栗子、墨点、麦麦、布丁、雪团或小满。六只猫狗都能跟任一位同伴搭配。点它打招呼，也能让它打盹或选择「不显示」。

[快速看懂](#-这两个东西分别干嘛) ·
[丢给 Agent 自己配](#-懒得手动配把这段丢给你的-agent) ·
[新手上船步骤](#-手动上手从第一次打开说起) ·
[日常怎么用](#-平时怎么用) ·
[安全底线](#-写死在代码里的几条规矩) ·
[下载与构建](#-下载安装)

`MIT License` · `Windows / macOS / Linux` · `Rust + Tauri 2` · `Zero GPL`

</div>

---

## 🧭 这两个东西分别干嘛

| 名字 | 装在哪 | 管什么 |
|---|---|---|
| **舰桥（Bridge 桌面端）** | 你自己电脑（Win / Mac / Linux） | 给本机 AI 派任务、看改了什么、点通过或打回返工、管理本地 Git 工作树。**个人订阅和私钥永远留在本机，不出门。** |
| **舰艇（Vessel 服务端，可选）** | 局域网里一台机器 | 给几个人一起用：放项目代码正本、同步任务卡、自动索引仓库文档、群聊和查看每台机器的磁盘状态。 |

一个人写代码，只装 **舰桥** 就够；小队一起开发，再起一台 **舰艇** 连起来。

---

## 🤖 懒得手动配？把这段丢给你的 Agent

如果你电脑上已经有 Claude Code、Codex、Cursor、Antigravity 或其他带终端权限的 AI Agent，直接把下面这段话复制发给它，让它一步步帮你装好、配好：

````text
帮我安装并配置开源项目 Bridge v4（仓库地址：https://github.com/wchange77/bridge-v4 ）：

1. 先检查我这台电脑的系统和架构（Windows x64 / macOS Apple Silicon / Linux x64），再问我两件事：
   - 我只要装桌面端「舰桥」，还是也要在局域网搭一台服务端「舰艇」？
   - 我平时打算接入哪些本地公开 Git 仓库？

2. 去 https://github.com/wchange77/bridge-v4/releases/latest 下载对应安装包和 SHA256SUMS：
   - 必须先核对 SHA256SUMS 校验通过再安装。
   - 桌面端：Windows 选 Bridge_*_x64_en-US.msi（或 -setup.exe），macOS 选 Bridge_*_aarch64.dmg，Linux 选 Bridge_*_amd64.deb。
   - 服务端（如果我要搭舰艇）请按局域网部署文档选包。Windows 上首次建站用 WSL 2 和 Linux x86_64 包，或使用 Linux 容器。

3. 如果我要搭「舰艇」服务端：
   - 解压后先问我状态目录放在哪、局域网 IP 是多少，再跑 `./install-vessel.sh --state <目录> --lan-ip <IP>` 初始化并启动。
   - 把初始化输出里公开的 `bridge-vessel-join-v1` JSON 发给我，并提醒我打开网页进入「成员管理」创建成员、签发 `bvl_` 设备令牌（需要桌面审查/合并时再发 `bm_` 令牌）。

4. 安装桌面端「舰桥」后：
   - 检查本机有没有装 Git 和 Orca（没装的话把 Orca 官方发布页 https://github.com/stablyai/orca/releases 发给我，不要替我私自下载不明安装包）。
   - 打开舰桥并告诉我下一步：在「本机」页点「一键配好 Orca」；如果要连团队舰艇，教我把公开 JSON 粘贴进连接窗口导入，再由我自己填入管理员发的 `bvl_` 令牌。

5. 安全要求（必须遵守）：
   - 不要读取、打印、写入文件或上传我的任何登录凭证、私钥、API Key、`bvl_` 或 `bm_` 令牌。
   - 令牌填写和最终确认操作留给我自己在界面里完成。
````

---

## 🚀 手动上手：从第一次打开说起

### 第一步：开「舰艇」（团队只需要一个人做一次；单机跳过）

1. 从 [Releases](https://github.com/wchange77/bridge-v4/releases) 下载 `bridge-vessel-*`，核对 `SHA256SUMS` 后解压，跑一次初始化（也可以直接 `docker compose up -d`）：
   ```bash
   ./install-vessel.sh --state ./vessel-state --lan-ip <局域网IP>
   ```
   终端会自动建好管理员账号、状态目录和 Git 正本根目录，并打印一段公开的入舰 JSON（不含密码和令牌，可直接发给队友）。
2. 启动 `bridge --profile vessel`（默认端口 `8791`），用浏览器打开并登录管理员账号。
3. 在网页 **成员管理** 里添加成员、分配项目权限，并给每台设备单独签发一个 `bvl_` 设备令牌私发给本人（需要在桌面端审查或合并时，再给一个 `bm_` 成员令牌）。往项目正本推送代码后，舰艇会自动索引仓库里的文档和 Skill，不用手动上传。

### 第二步：第一次打开「舰桥」桌面端

装好打开，界面只有两块主页面：**今天** 和 **本机**（另外侧栏可以直接跳转网页里的 **项目舱** 和 **设备** 页）。启动时它会自动扫出你电脑上公开的 Git 仓库、默认分支、测试命令（`cargo` / `npm` / `python`）以及有没有装 Orca 和 Claude Cage。

切到 **本机** 页做完这两件事就能开工：

1. **配好 Orca**：装了 [Orca](https://github.com/stablyai/orca/releases) 的话，点一下 **一键配好**，舰桥会自动把单卡工具（`bridge`）注册进本机 AI 客户端，且只在舰桥派出去的工作树里生效。不装 Orca 也能点左下角进内置终端和 Git 差异页单机用。
2. **连上舰艇（团队用）**：打开网页项目舱的 **概览与周报**，复制「如何用桌面舰桥接入当前项目舱」里的公开 JSON；回到舰桥贴进去点 **导入并回填**，填上管理员私发的 `bvl_` 令牌，核对一下自动匹配好的本地仓库路径就行。连上后，本机默认会定期给舰艇报磁盘空间和告警（只报数字，不传本机路径和密钥），大家在网页 **设备** 页一眼能看见哪台机器快满了。

---

## 🛠️ 平时怎么用

日常基本都待在 **今天** 页里：

- **给自己派活**  
  在顶部输入框写清楚要改什么，直接发出。本机立刻通过 Orca 拉出一块干净的独立 Git 工作树交给 AI 去写；写完自动跑测试，没过就把报错退给它接着改。如果这期间 `main` 分支往前走了，舰桥会先自己试着 rebase 追平再重测，真碰到代码冲突才停下来叫你。测试和改动范围都过关后，点交回（5 秒内可撤销）就能合入主分支。

- **给队友派活**  
  输入框开头加上 `@成员`，这张卡就会发到对方「今天」页的 **等你拍板** 里，对方点接单后在对方机器上跑。对方交回后，卡会回到你这边等你审：打开右侧抽屉看改动和验证输出，点 **通过** 直接合入，或者点 **要改** 并顺手写一句具体改哪里（200 字内），退回去让对方的 AI 按你的意见返工。高风险改动可以在项目舱开严格档，要测试人和两位独立审查都通过才放行。

- **看过程和收尾**  
  点开任何一张卡，右侧抽屉会拆成四块给你看：**给了它什么 / 它取过的知识 / 它能动什么 / 它实际动了什么**。AI 拿不准主意或者想拆新卡时，会停下来进 **等你拍板** 问你；撞上模型额度上限会记下恢复时间，等恢复后再自己接着跑。交回、审查、合并落地后 5 秒内会通知卡上的人并同步进项目群聊；每天早上 09:00 有一条简短日报。用完并且已经合并的 Orca 工作树会出现在 **清理建议** 里，等你点确认后再清掉。

---

## 🛡️ 写死在代码里的几条规矩

| 边界 | 怎么做 |
|---|---|
| **个人订阅不离开本机** | 不读取、不转发第三方登录凭证，不做账号共享。本机调用 [Claude Cage](https://github.com/Lee-xeo/Claude-Cage/releases) 个人席位时，带单机互斥锁和固定出口断路器。 |
| **敏感内容本地先拦** | 进展、审查和知识检索发出前先在本机过隐私筛查，命中本机路径、密钥或私密标记直接留在本地。 |
| **内网直连 / 公网加密** | 回环、局域网与 Tailscale 允许内网 HTTP，公网或域名入口强制 HTTPS。 |
| **清理必须机主点头** | 本机文件清理默认关闭；开启后须验过舰艇签名并经你确认，先移入同盘待删除区保留 30 天。 |
| **零 GPL / AGPL 依赖** | 发布预检会扫描全部 Cargo 目标和 npm 锁定清单。 |

> Orca 桌面版与 Claude Cage 均为独立上游软件，请从各自官方发布页下载并遵循各自许可协议。

---

## 📦 下载安装

安装包和预编译服务端都在 [GitHub Releases](https://github.com/wchange77/bridge-v4/releases)，下载后对照同页 `SHA256SUMS` 校验：

| 平台 | 文件 |
|---|---|
| Windows（x64） | `Bridge_*_x64_en-US.msi` / `Bridge_*_x64-setup.exe` |
| macOS（Apple Silicon） | `Bridge_*_aarch64.dmg` |
| Linux（x64） | `Bridge_*_amd64.deb` |
| 舰艇服务端（Linux / macOS / Windows） | `bridge-vessel-*.tar.gz` / `bridge-vessel-*.zip` |
| 同伴运行素材，供源码构建使用 | `Bridge-companion-assets.zip`。桌面安装包已内置，无需重复下载 |

只使用 Windows 桌面端，下载 MSI 或 EXE 任选一个即可。在 Windows 上新建舰艇需要 Unix 文件权限。按[部署说明](docs/LAN-DEPLOYMENT.md)在 WSL 2 中解压 Linux x86_64 服务端包，或使用 Linux 容器。Windows 服务端 ZIP 同附 PowerShell 启动脚本。共享文件和周报附件上传需要 Linux 服务端。

更多文档：[桌面快速开始与 MCP](docs/QUICKSTART.md) · [局域网服务端部署](docs/LAN-DEPLOYMENT.md) · [架构说明](docs/ARCHITECTURE.md) · [安全边界](SECURITY.md) · [第三方许可](THIRD_PARTY_NOTICES.md) · [MIT 协议](LICENSE)

<details>
<summary><strong>开发者：从源码测试与离线打包（点击展开）</strong></summary>

服务端需要 Rust 1.97+，桌面端需要 Rust 1.92+ 与 Node.js 24 LTS（Linux 打包另需 `libwebkit2gtk-4.1-dev` 与 `libgtk-3-dev`）。

要复现带同伴的桌面版，从同一版本的 Release 下载 `Bridge-companion-assets.zip`，对照 `SHA256SUMS` 校验后解压到源码目录外。将环境变量 `BRIDGE_COMPANION_DIR` 设为含 `art`、`runtime` 和 `source` 三个子目录的绝对路径，再运行下面的构建命令。构建时会逐项核对 [27 个文件的摘要](desktop/scripts/companion-sha256.json)。不设置变量时仍可使用任务工作台，在「今天」页点「伴航工作台」即可。

Linux 和 macOS 可用 `export BRIDGE_COMPANION_DIR="$HOME/BridgeAssets"`。Windows PowerShell 可用 `$env:BRIDGE_COMPANION_DIR=(Resolve-Path .\BridgeAssets).Path`。

```bash
# 服务端测试与编译
cargo test --locked --manifest-path rust/Cargo.toml --workspace
cargo build --release --locked --manifest-path rust/Cargo.toml --bin bridge --bin vessel-intel

# 桌面端测试、构建与零 GPL 预检
cd desktop
npm ci && npm test && npm run build
node scripts/release-preflight.mjs --offline
cargo test --locked --manifest-path src-tauri/Cargo.toml --lib --test vessel_contract --test bridge_mcp

# 本机离线打包（Linux / macOS）
scripts/build-release.sh --offline --output ./out-release
scripts/build-release.sh --verify ./out-release
```

```powershell
# 本机离线打包（Windows PowerShell）
cd desktop
.\scripts\build-release.ps1 -Offline -OutputDirectory .\out-release
.\scripts\build-release.ps1 -VerifyDirectory .\out-release
```

</details>
