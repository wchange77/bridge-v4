# v0.2.0 舰艇发布与部署验收

从 `d4165c1` 开发。Release 为 Linux x86_64、macOS Apple Silicon、Windows x64 构建服务端包。Draft 在合并桌面和服务端附件前核对各包的 SHA-256，再生成一份总清单。Cargo 与 npm 的清单和锁文件均无变化。

PowerShell 走 WSL 和 Linux 预编译包，沿用内核对状态目录 `0700`、配置文件 `0600` 的要求。桌面入舰填写受信任的 HTTPS 地址。Docker 首次构建在容器内编译，之后沿用挂载卷初始化的状态。

## 打包单测

```text
$ node --test tools/release/*.test.mjs
✔ names archives for the three supported release targets
✔ archives two binaries, tracked web assets, installers and notices with a valid checksum
ℹ tests 2
ℹ pass 2
ℹ fail 0
```

Windows ZIP 用测试文件验证了原生打包、解压和校验。Linux 包使用真实的 release 二进制。

```text
bridge-vessel-v0.2.0-windows-x64.zip: OK
bridge-vessel-v0.2.0-linux-x86_64.tar.gz: OK
```

## 临时目录初始化及启动

在隔离目录用 Rust 1.97 编译两个二进制，打包后解压，使用包内脚本初始化。以下输出省略了临时目录和测试端口。

```text
$ bash -n tools/install-vessel.sh
bash -n: exit 0
$ ./install-vessel.sh --state <temp> --lan-ip <loopback> --port <test port> --local-llm-url <fixture> --local-llm-model fixture
state mode=0700
config.json mode=0600
{"schema":"bridge-vessel-join-v1","vessel_url":"https://vessel.example.test","local_llm_model":"fixture","projects":[],"clean_signing_key_verified":true}
Retry kept config and join JSON byte-for-byte.
GET / HTTP 200, packaged login.html served by the extracted bridge.
PowerShell and WSL: bridge-vessel-join-v1, config.json mode=0600, retry matched
```

## OSS 隐私和桌面脚本

```text
$ cd desktop
$ node scripts/oss-privacy-check.mjs
{"schema":1,"operation":"oss-privacy-check","passed":true,"scanned_files":415,"approved_findings":501,"findings":[]}
$ node --test scripts/*.test.mjs
ℹ tests 15
ℹ pass 15
ℹ fail 0
```

## 工作流与 Compose

用 PyYAML 解析并拒绝重复键，逐项核对 Action 引用为完整 40 位提交 SHA。工作流中的 Bash 脚本均通过语法检查。

```text
.github/workflows/ci.yml: YAML valid, 7 Action references pinned to full SHA
.github/workflows/release.yml: YAML valid, 12 Action references pinned to full SHA
docker-compose.yml: YAML valid
docker compose config --quiet: exit 0
Docker Compose resolved the host IP, port, LLM settings, key mapping and named volume.
Docker entrypoint smoke: first start served HTTP 200, recreating with a new IP preserved origin, public key and mode 0600.
```

## 验证范围

Compose 解析了实际文件，启动脚本在隔离目录使用真实二进制和模拟的容器地址运行。完整镜像构建和端口映射未实跑，隔离 Docker daemon 缺少 `newuidmap`。macOS、Windows 原生 Rust 发版构建及 GitHub Draft 附件上传留给标签工作流执行。
