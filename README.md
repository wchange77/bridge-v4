# Bridge v4（舰桥 × 舰艇）

> **English summary:** Bridge is a local-first desktop workbench (Windows / macOS / Linux) for running AI coding agents safely in isolated Git worktrees, paired with **Vessel**, an optional self-hosted LAN hub for team tasks, code review, shared docs, and machine health. Your personal AI subscriptions and keys never leave your computer. See [Quickstart](docs/QUICKSTART.md) · [LAN Deployment](docs/LAN-DEPLOYMENT.md) · [Architecture](docs/ARCHITECTURE.md).

一句话说清这两个东西：

- **舰桥（Bridge 桌面端）**：装在你自己电脑上（Windows / macOS / Linux）。你在这里派任务、看进展、点同意或要求修改，管本机干活的 AI。**个人订阅和私钥永远留在本机，不出门。**
- **舰艇（Vessel 服务端）**：装在团队局域网里一台电脑上的中枢（可选）。大家连上同一艘舰艇后，共享项目仓库、任务卡、知识库、群聊和设备健康告警。

只用单机干活，装「舰桥」就行；团队一起用，再开一台「舰艇」。

---

## 下载安装包

去 [GitHub Releases](https://github.com/wchange77/bridge-v4/releases) 下载对应系统的包，装之前建议用同页的 `SHA256SUMS` 核对一下：

- **Windows**：`Bridge_*_x64_en-US.msi` 或 `Bridge_*_x64-setup.exe`
- **macOS（Apple Silicon）**：`Bridge_*_aarch64.dmg`
- **Linux（x64）**：`Bridge_*_amd64.deb`
- **团队舰艇服务端**：`bridge-vessel-*.tar.gz` / `.zip`（内置服务端程序、网页和初始化脚本），或直接用 `docker compose up -d`

---

## 新用户上手流程

### 1. 团队先开「舰艇」（只做一次，单机使用可跳过）

1. **初始化**：解压 `bridge-vessel-*`，跑一次初始化脚本：
   ```bash
   ./install-vessel.sh --state ./vessel-state --lan-ip <局域网IP>
   ```
   脚本会建好管理员账号、项目和 Git 正本目录，并在终端印出一段公开的入舰配置 JSON（里面没有密码和令牌，可以发给团队成员）。
2. **启动并登录网页**：启动 `bridge --profile vessel`（默认端口 `8791`），用浏览器打开并用管理员账号登录。
3. **加成员、发令牌**：在网页的 **成员管理** 里添加成员、勾上他能进的项目，再给他的每台电脑单独签发一个设备令牌（`bvl_` 开头）私发给他；如果他需要在桌面端提交审查或合并，再发一个成员令牌（`bm_` 开头）。把项目代码推入正本仓库后，舰艇会自动把仓库里的文档和 Skill 索引进知识库。

### 2. 第一次打开「舰桥」桌面端

打开后界面很干净，左侧只有 **今天 / 本机**、**项目舱 / 设备** 和左下角的 **Orca / Claude Cage / 旧版工作台**。启动时会自动扫描你电脑上公开的 Git 仓库、默认分支、测试命令（`cargo` / `npm` / `python`）以及本机装了哪些工具。

在 **本机** 页做完这两步就能开工：

1. **一键配好 Orca**：如果本机装了 [Orca](https://github.com/stablyai/orca/releases)，点 **一键配好**，舰桥会把单卡工具（`bridge`）自动注册进本机 AI 客户端（只在派卡的工作树里生效）。没装 Orca 也能点左下角 **旧版工作台**，直接用内置终端和 Git 差异页单机干活。
2. **连上舰艇（团队用）**：在浏览器打开舰艇项目舱的 **概览与周报**，复制「如何用桌面舰桥接入当前项目舱」里的公开 JSON；回到舰桥贴进去点 **导入并回填**，填入管理员发你的 `bvl_` 令牌，核对自动配好的本机仓库路径后连接。连上后，本机默认会定期上报磁盘空间和健康告警（只报数字，不传路径和私钥），全队在网页 **设备** 页能看到每台机器的状态。

### 3. 日常怎么用：一张卡从发出到合入

所有日常操作都在 **今天** 页完成：

1. **一句话出卡**：在顶部输入框写一句目标，点 **出卡**：
   - **不写 `@谁`（给自己出卡 · 轻档）**：本机立刻在 Orca 开一个干净的独立 Git 工作树，让本机 AI 开始干活。
   - **开头写 `@成员`（给别人出卡 · 标准档）**：卡发到对方「今天」页的 **等你拍板**，对方点接单后在对方电脑跑。
   - **高风险改动（严格档）**：可在项目舱登记正式任务，要求测试人与两位独立审查者都通过。
2. **干活与中途拍板**：
   - 点开任意一张卡，右侧抽屉分成四块：**给了它什么 / 它取过的知识 / 它能动什么 / 它实际动了什么**。
   - AI 拿不准问题或想拆新卡时，会停下来把请求送到 **等你拍板**，等你点同意或答复再继续；撞上模型额度上限会自动记下恢复时间，等恢复后再续跑。
3. **自动测试与并发追平**：
   - AI 交稿后，舰桥自动跑测试命令，没过就把报错退回给它继续改。
   - 如果这期间主分支 `main` 更新了，舰桥会自动尝试追平并重跑测试；遇到真实冲突就停下来交给人处理，不硬覆盖。
4. **交回、审查、合并（出本机操作 5 秒内可撤销）**：
   - **自己办的卡（轻档）**：测试和改动范围通过后点交回，舰艇核对提交历史、测试和范围 3 项即可合入。
   - **出给别人的卡（标准档）**：对方交回后，卡会立刻推到出卡人的 **等你拍板 · 等你审查**。出卡人点 **通过** 直接合入，点 **要改** 可补一句不超过 200 字的修改意见置顶退回返工。
   - **严格档**：需提交历史、测试、改动范围和两份独立审查全部通过才允许合并。
5. **通知与自动收尾**：
   - 交回、审查、合并落地后 5 秒内会通知卡上的人并同步进项目群聊；每天早上 09:00 发一次简短日报；「今天」页底部可看项目相关 **风向** 简报。
   - 用完且已合并的 Orca 工作树会出现在 **清理建议** 里，经你确认后安全清理，不会误删正在干活或有未决问题的目录。

---

## 默认守住的几条底线

- **个人订阅留在本机**：不提取第三方登录凭证、不做账号共享或远程代理。本机使用 [Claude Cage](https://github.com/Lee-xeo/Claude-Cage/releases) 个人席位时，受单机互斥锁和固定出口断路器保护。
- **敏感内容不出门**：进展、审查和知识查询在离开本机前先过隐私检查，命中本机路径、密钥或私密标记时直接拦在本机。
- **网络边界清晰**：本机回环、局域网与 Tailscale 允许内网 HTTP 直连，公网或域名入口强制 HTTPS。
- **清理必须机主点头**：本机文件清理默认关闭；开启后也必须验过舰艇签名并经你确认，先移入同盘待删除区保留 30 天恢复期。
- **零 GPL/AGPL 依赖**：发布预检会检查全部 Cargo 目标和 npm 锁定清单。

Orca 桌面版与 Claude Cage 均为独立上游项目，按各自发布页与协议安装和更新。

---

## 详细文档

- 桌面快速开始与 MCP 接入：[docs/QUICKSTART.md](docs/QUICKSTART.md)
- 局域网服务端部署（预编译包 / Docker / 强隔离模板）：[docs/LAN-DEPLOYMENT.md](docs/LAN-DEPLOYMENT.md)
- 架构与安全边界：[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) · [SECURITY.md](SECURITY.md)
- 第三方许可声明与 MIT 协议：[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) · [LICENSE](LICENSE)

---

## 源码构建（开发者）

服务端需要 Rust 1.97+，桌面端需要 Rust 1.92+ 与 Node.js 24 LTS（Linux 打包还需 `libwebkit2gtk-4.1-dev` 与 `libgtk-3-dev`）。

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
```

```powershell
# 本机离线打包（Windows PowerShell）
cd desktop
.\scripts\build-release.ps1 -Offline -OutputDirectory .\out-release
.\scripts\build-release.ps1 -VerifyDirectory .\out-release
```
