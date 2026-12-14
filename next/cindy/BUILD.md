# 组装 crush · 舰桥

本目录存放派生版源码和组装脚本。使用已经获得授权且经过校验的本机运行时与平台依赖，不要把平台二进制、第三方素材、签名、账号或个人目录提交到仓库。以下路径相对仓库根目录。脚本使用专用的 `next/.work`，组装时会更新其中的构建目录。

## 编译

先按[开发说明](../README.md)固定 Cindy 版本、准备依赖和 Git LFS 平台资源，然后运行以下命令。

```sh
python3 -B next/pack.py
NODE_OPTIONS=--max-old-space-size=14336 node next/cindy/compile.cjs
```

脚本读取宿主的 Electron Forge 目标，逐项编译 Vite 主进程、预加载和界面。它会把随附插件及舰艇连接模块的 SHA-256 摘要写入构建。更改插件后先重新打包再编译。开发启动脚本不自动安装这些组件。

## 准备本地依赖

在 `next/.work/build/` 下按平台准备以下输入。版本为 Electron 42.11.16 与 Cindy 0.1.174。原生插件须与平台、CPU 和 Electron ABI 匹配。

| 目录 | 内容 |
|---|---|
| `linux-deps/` | 经过校验的 Linux 发行版 resources 目录，含公共资源、原生模块、平台工具及第三方声明 |
| `win-deps/`、`mac-deps/` | 对应平台的 app.asar、app.asar.unpacked、tools |
| `linux-shell/` | 全新 Linux Electron 发行包，将主文件改名为 bridge-vessel |
| `win-shell/` | 全新 Windows Electron 发行包，将主文件改名为 crush-bridge.exe |
| `mac-shell/舰桥.app/` | 全新 macOS Electron.app 改名后的目录 |

使用全新的构建目录。脚本提取依赖后丢弃原应用的编译代码，使用个人版编译结果生成 app.asar。更换平台依赖版本时请在新的构建目录重新组装。

```sh
node next/cindy/bundle.cjs linux
bash next/cindy/linux.sh
node next/cindy/bundle.cjs win
node next/cindy/bundle.cjs mac
python3 next/cindy/macos.py
```

Linux 输出在 `next/.work/ship/`。Windows 产物是完整的 win-shell 目录，保留 resources 与可执行文件的相对位置。Mac 构建目录仍使用舰桥.app，部署前改名为 `crush · 舰桥.app` 并在本机完成代码签名和验证。上述步骤不会部署或重启在线服务。

## 舰艇

```sh
cd rust
cargo test --locked -p bridge-kernel --bin bridge
cargo build --locked --release -p bridge-kernel
```

服务端独立使用现有的舰艇配置、设备授权与数据库。新接口为 `/api/vessel/workspace`，只向通过认证的设备返回其所属成员能够访问的工作区。不要在构建产物中放入服务地址或账号配置。
