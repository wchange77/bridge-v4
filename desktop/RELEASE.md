# 桌面舰桥发布预检

在 `desktop/` 运行 `node scripts/release-preflight.mjs`，标准输出是 JSON。加 `--offline` 只用现有 Cargo 缓存。预检读取实际锁定的五个 Cargo 目标依赖图、npm 锁、Tauri CSP、外链和打包配置。任一项失败时返回非零，不需要构造安装包。`dist/` 存在时也会检查其中的资源。

原生打包需要 Node 22、npm、匹配宿主的 Rust 工具链和 `npm ci` 安装的锁定依赖。Linux x64 需要 GTK 3、WebKitGTK 4.1 和 Debian 打包工具。macOS Intel 或 Apple Silicon 需要 Xcode 命令行工具。Windows x64 使用 MSVC 构建工具和系统 WebView2。GNU 目标用于交叉检查。

从 `desktop/` 运行下列命令。构建缓存由 `CARGO_TARGET_DIR` 指定，输出目录须为空。Windows 的仓库和缓存放在同一数据盘，制包脚本用相对目录让 Tauri 嵌入页面。安装后还要在没有制包目录的另一台机器上打开首页和「舰艇项目」。

```sh
scripts/build-release.sh --output /path/to/release
scripts/build-release.sh --verify /path/to/release
```

```powershell
.\scripts\build-release.ps1 -OutputDirectory 'D:\release'
.\scripts\build-release.ps1 -VerifyDirectory 'D:\release'
```

脚本按宿主收集新构建的 `.deb`、`.dmg` 或 Windows 安装器，同时写出 `release-preflight.json` 和 `SHA256SUMS`。校验模式检查每个安装器字节和清单是否一致，也拒绝未列出的安装器。平台签名与公证由发行账号在各宿主上完成，脚本的 SHA-256 负责比对文件完整性。
