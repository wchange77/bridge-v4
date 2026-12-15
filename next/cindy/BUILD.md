# 组装 crush · 舰桥

本目录存放派生版源码和组装脚本。使用已经获得授权且经过校验的本机运行时与平台依赖，不要把平台二进制、第三方素材、签名、账号或个人目录提交到仓库。以下路径相对仓库根目录。脚本使用专用的 `next/.work`，组装时会更新其中的构建目录。

## 编译

先按[开发说明](../README.md)固定 Cindy 版本、准备依赖和 Git LFS 平台资源，然后运行以下命令。

```sh
python3 -B next/pack.py
NODE_OPTIONS=--max-old-space-size=14336 node next/cindy/compile.cjs
```

脚本读取宿主的 Electron Forge 目标，逐项编译 Vite 主进程、预加载和界面。它会把随附插件及舰艇连接模块的 SHA-256 摘要写入构建。更改插件后先重新打包再编译。开发启动脚本不自动安装这些组件。

网络巡线从 [workstation-net-kit](../plugins/net-kit/src/README.zh-CN.md) 的固定提交 `56dc5cb` 组装。已有完整本机仓库时可以使用 `python3 -B next/pack.py --net-kit-source /path/to/workstation-net-kit`，只读取该提交中的文件。已有相同版本的插件包时，可以同时传 `--net-kit` 和 `--net-kit-sha256`。仅测试其他七个插件时可指定 `--without-net-kit`。

Windows 更新时在应用资源目录内创建待替换文件，确保桌面用户拥有读取权限。不要把远程临时目录的私有访问控制列表连同应用包一起移入。macOS 的两个原生状态组件需要按本机架构重新构建，终端启动辅助程序须保留执行权限。签名后使用 `codesign --verify --deep --strict` 验证。

## 准备本地依赖

在 `next/.work/build/` 下按平台准备以下输入。版本为 Electron 42.11.16 与 Cindy 0.1.174。原生插件须与平台、CPU 和 Electron ABI 匹配。

| 目录 | 内容 |
|---|---|
| `linux-deps/` | 经过校验的 Linux 发行版 resources 目录，含公共资源、原生模块、平台工具及第三方声明 |
| `win-deps/`、`mac-deps/` | 对应平台的 app.asar、app.asar.unpacked、tools |
| `linux-shell/` | 全新 Linux Electron 发行包，将主文件改名为 bridge-vessel |
| `win-shell/` | 全新 Windows Electron 发行包，将主文件改名为 crush-bridge.exe |
| `mac-shell/舰桥.app/` | 全新 macOS Electron.app 改名后的目录 |
| `pi-archives/` | 固定版本的 Pi 官方压缩包和 `Pi-LICENSE`，保留原包文件名 |

Pi 的官方来源和摘要取自固定源码中的 `tools/pi/latest.json`。本轮使用 Pi 1.9.0 的 `pi-linux-x64.tar.gz`、`pi-windows-x64.zip` 或 `pi-darwin-arm64.tar.gz`。把同一版本根目录的 `LICENSE` 原样保存为 `Pi-LICENSE`。安装包保留离线资源。单独打包的 `crush-pi` 经过用户确认安装、校验摘要和启用后，宿主才准备运行文件。已验证的本地版本可复用。默认启动不解包 Pi，模型权重需另行准备。

macOS 组装使用全新的 arm64 Electron 外壳，在本机签名前为主程序分配独立的构建 UUID。更新已有安装的资源时保留原主程序。请从图形桌面验证「本地网络」权限及舰艇心跳。终端启动的检查无法覆盖图形程序的网络授权。

使用全新的构建目录。脚本提取依赖后丢弃原应用的编译代码，使用个人版编译结果生成 app.asar。固定配置随 app.asar 分发。Linux 和 Windows 在创建浏览器会话时将拼写词典来源限定为本机目录，缺少词典时不自动下载。macOS 继续使用系统词典。更换平台依赖版本时请在新的构建目录重新组装。

```sh
node next/cindy/bundle.cjs linux
node next/cindy/verify.cjs linux
bash next/cindy/linux.sh
node next/cindy/bundle.cjs win
node next/cindy/verify.cjs win
node next/cindy/bundle.cjs mac
python3 next/cindy/macos.py
node next/cindy/verify.cjs mac
```

Linux 输出在 `next/.work/ship/`。Windows 产物是完整的 win-shell 目录，保留 resources 与可执行文件的相对位置。Mac 构建目录仍使用舰桥.app，部署前改名为 `crush · 舰桥.app` 并在本机完成代码签名和验证。上述步骤不会部署或重启在线服务。

`verify.cjs` 只读检查组装结果，包括内置端点、连接组件、默认八个插件、Pi 压缩包与许可、头像和 16 张壁纸。它不启动应用，也不访问用户配置。桌面更新后，另行核对实际运行进程、界面就绪状态、启用组件及同一进程的舰艇心跳。系统钥匙串可能会要求本机用户确认新签名。未完成系统授权时，保留原凭据及加密方式，避免把上次运行记录当成当前上线状态。

## 舰艇

```sh
cd rust
cargo test --locked -p bridge-kernel --bin bridge
cargo build --locked --release -p bridge-kernel
```

服务端独立使用现有的舰艇配置、设备授权与数据库。新接口为 `/api/vessel/workspace`，只向通过认证的设备返回其所属成员能够访问的工作区。不要在构建产物中放入服务地址或账号配置。
