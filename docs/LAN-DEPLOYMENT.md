# LAN deployment / 局域网部署

Start the Web Pod from a prebuilt server archive or Docker Compose on a trusted LAN. Use the B-tier Linux setup below for HTTPS and restricted Git over SSH. Replace example addresses and names with your own deployment values.

在可信局域网用预编译包或 Docker Compose 启动网页项目舱。团队需要 HTTPS 和受限的 Git SSH 入口时，见下文 Linux B 档部署。示例地址和名称请换成自己的值。

## Prebuilt server / 预编译包

Choose a [GitHub Release](https://github.com/wchange77/bridge-v4/releases) with a `bridge-vessel-<tag>-<platform>` archive. Match the archive's SHA-256 to the line for that filename in `SHA256SUMS`. Use `sha256sum` on Linux, `shasum -a 256` on macOS or `Get-FileHash -Algorithm SHA256` on Windows.

在 Release 中按下表选包。解压前算 SHA-256，与同一期 `SHA256SUMS` 中对应文件名的一行核对。

| Host / 主机 | Archive suffix / 包名后缀 |
| --- | --- |
| Linux x86_64 (glibc) | `linux-x86_64.tar.gz` |
| macOS Apple Silicon | `macos-aarch64.tar.gz` |
| Windows x64 native binaries | `windows-x64.zip` |

### Linux and macOS / Linux 与 macOS

Extract the archive and enter its directory. Replace the LAN IP with an address assigned to the server. The installer prompts for an owner ID and password. It creates the state directory with mode `0700`, writes `config.json` with mode `0600`, and prints the join JSON. Open the address shown by `bridge` to sign in to the Web Pod.

解压并进入包目录，将局域网地址换成服务端实际使用的地址。脚本会提示输入管理员 ID 和密码，创建权限为 `0700` 的状态目录与 `0600` 的配置文件，并打印入舰 JSON。启动后打开终端显示的地址登录项目舱。

```bash
export BRIDGE_LAN_IP='<server LAN IP>'
./install-vessel.sh --state "$PWD/vessel-state" --lan-ip "$BRIDGE_LAN_IP" --port 8791
./bridge --app "$PWD" --profile vessel --state "$PWD/vessel-state"
```

Desktop clients can connect directly over HTTP when `--vessel-url` uses a loopback, RFC 1918 private LAN IPv4, or Tailscale CGNAT (RFC 6598) address (the desktop displays a LAN HTTP direct notice). For public or domain access, place a trusted HTTPS reverse proxy in front of `bridge` and pass its `https://` origin via `--vessel-url` at initialization. To advertise a local model, pass `--local-llm-url` and `--local-llm-model` together. State, Git and shared data use sibling directories by default. Their parent must exist and support Unix file permissions. [HTTPS setup](#https-nftables-and-ssh--https防火墙与-ssh)

在可信局域网（RFC 1918）或 Tailscale CGNAT（RFC 6598）内，桌面端可直接通过 HTTP 连接舰艇（桌面端会显示内网/Tailscale HTTP 直连提示，无需强制自建 HTTPS 证书）。公网或域名入口必须配置受信任的 HTTPS 代理，并在初始化时通过 `--vessel-url` 指定其 `https://` 地址。可同时传入 `--local-llm-url` 和 `--local-llm-model`。状态、Git 和共享数据默认用同级目录，父目录须已存在并支持 Unix 权限。

### Windows / Windows

Use Docker Desktop in Linux container mode for the quick LAN deployment. For PowerShell initialization, extract the **Linux x86_64** archive in a WSL 2 distribution and give the script its Linux path. The Windows ZIP includes the native programs. Vessel initialization, including production of the Ed25519 signing key, requires Unix file permissions. Keep the state on the WSL Linux filesystem. For LAN access from WSL, use an IP assigned to WSL, such as one available in mirrored networking mode.

Windows 可用 Docker Desktop 的 Linux 容器模式启动。也可在 WSL 2 解压 **Linux x86_64** 预编译包，并在 PowerShell 用 Windows ZIP 同附的脚本调用它。签名密钥初始化需要 Unix 权限，状态目录放在 WSL 的 Linux 文件系统。让局域网访问 WSL 时，应使用 WSL 实际持有的地址，例如镜像网络模式下的地址。

```powershell
$env:BRIDGE_VESSEL_LINUX_BUNDLE = '<absolute WSL path to the extracted Linux archive>'
$state = '<absolute WSL path for Vessel state>'
$lanIp = '<WSL LAN IP>'
.\install-vessel.ps1 --state $state --lan-ip $lanIp --port 8791
wsl.exe --exec "$env:BRIDGE_VESSEL_LINUX_BUNDLE/bridge" --app $env:BRIDGE_VESSEL_LINUX_BUNDLE --profile vessel --state $state
```

## Docker Compose / 容器部署

From a checkout containing `docker-compose.yml`, start the Web Pod with the host's actual LAN IP and an owner password of at least ten characters. The initial image build compiles Rust inside Docker and can take a few minutes.

在含 `docker-compose.yml` 的源码目录运行。填宿主机的实际 LAN 地址和至少十个字符的管理员密码。首次构建会在容器内编译，可能需要几分钟。

```bash
export BRIDGE_LAN_IP='<host LAN IP>'
export BRIDGE_PORT=8791
export BRIDGE_VESSEL_OWNER=fleet-owner
printf 'Owner password: '
IFS= read -r -s BRIDGE_VESSEL_OWNER_PASSWORD
printf '\n'
export BRIDGE_VESSEL_OWNER_PASSWORD
docker compose up --build -d
unset BRIDGE_VESSEL_OWNER_PASSWORD
docker compose logs --no-log-prefix vessel
# Recreate without the bootstrap password so `docker inspect` no longer holds it:
docker compose up -d --force-recreate
```

On Windows, run the same setup from PowerShell with Docker Desktop. / Windows 上可用 PowerShell 配合 Docker Desktop。

```powershell
$env:BRIDGE_LAN_IP = '<host LAN IP>'
$env:BRIDGE_PORT = '8791'
$env:BRIDGE_VESSEL_OWNER = 'fleet-owner'
$env:BRIDGE_VESSEL_OWNER_PASSWORD = [Net.NetworkCredential]::new('', (Read-Host 'Owner password' -AsSecureString)).Password
docker compose up --build -d
Remove-Item Env:BRIDGE_VESSEL_OWNER_PASSWORD
docker compose logs --no-log-prefix vessel
# Recreate without the bootstrap password so `docker inspect` no longer holds it:
docker compose up -d --force-recreate
```

Open the host LAN IP and published port in your browser. Copy the join JSON from the first-start logs, then run `docker compose up -d --force-recreate` after unsetting `BRIDGE_VESSEL_OWNER_PASSWORD` (the entrypoint already unsets it before `exec ./bridge`; recreating removes it from Docker container metadata while keeping the `vessel-data` volume). On a trusted RFC 1918 LAN or Tailscale CGNAT (RFC 6598), desktop clients can connect directly to the published `http://<host-ip>:<port>` origin; for public or domain exposure, set `BRIDGE_VESSEL_URL` to your trusted HTTPS proxy origin before the first start. Set `VESSEL_LOCAL_LLM_URL` and `VESSEL_LOCAL_LLM_MODEL` together to advertise a model reachable from the clients. Compose passes `VESSEL_DEEPSEEK_API_KEY` as `DEEPSEEK_API_KEY` for an explicitly run standalone `vessel-intel` with its own access policy. The embedded Intel service runs offline by default and serves both `/v1/` and the 13-tool `/mcp` endpoint on the same origin.

浏览器打开宿主机局域网地址和映射端口。先从首次启动日志复制入舰 JSON，清掉终端里的 `BRIDGE_VESSEL_OWNER_PASSWORD` 后再执行一次 `docker compose up -d --force-recreate`（入口脚本已在 `exec ./bridge` 前清理子进程环境变量，重建容器可连同 `docker inspect` 元数据中的首启口令一并移除，且保留 `vessel-data` 卷）。在可信局域网或 Tailscale CGNAT（RFC 6598）内，桌面端可直接连 `http://<宿主机IP>:<端口>`；如需公网或域名访问，在首次启动时通过 `BRIDGE_VESSEL_URL` 填写受信任的 HTTPS 代理地址。可同时设置本地模型 URL 和模型名，模型地址须能从同事设备访问。Compose 将可选的 `VESSEL_DEEPSEEK_API_KEY` 注入为 `DEEPSEEK_API_KEY`，供另行配置访问策略后启动的独立 `vessel-intel` 使用。内嵌 Intel 默认离线，并在同源提供 `/v1/` 与 13 工具 `/mcp` 接口。

The named `vessel-data` volume persists state, Git and shared files under `/var/lib/bridge-vessel`. Keep it when recreating the container. The container runs as a non-root account and bootstraps only when the config is absent. For Git/SSH and PoW workflows, use the Linux B-tier deployment with host Git and SSH.

`vessel-data` 卷保留状态、Git 和共享文件。重建容器时保留此卷。容器以普通用户运行，配置缺失时才初始化。Git/SSH 与 PoW 工作流使用下文带宿主机 Git 和 SSH 的 B 档部署。

## B-tier Linux installation / Linux B 档专户

1. On the server, install Git, OpenSSH, nftables and a reverse proxy. Download and verify the Linux server archive, then extract it and set `bundle` to its directory. Use a source checkout for the service templates. [B-tier templates](../tools/company/README.md)

   安装 Git、OpenSSH、nftables 和 HTTPS 代理。校验并解压 Linux 预编译包，将 `bundle` 指向解压目录。部署模板从仓库源码取得。

   ```sh
   sudo apt-get install git openssh-server nftables nginx bubblewrap jq
   bundle='<absolute path to the extracted Linux archive>'
   ```

2. Create the service account with its own group and a locked password. Keep `/bin/sh` for SSH forced commands. Use a fresh installation directory for these first-install commands and keep large state on the server's data volume. Install the app as a read-only service input.

   建立专户和同名组，锁定密码，保留 `/bin/sh` 供 SSH 强制命令使用。以下命令用于首次安装。可把数据盘挂载在指定根目录，服务以只读方式访问程序目录。

   ```sh
   base=/var/lib/bridge-vessel
   getent passwd bridge-vessel >/dev/null || \
     sudo useradd --system --user-group --no-create-home --home-dir "$base" --shell /bin/sh bridge-vessel
   sudo passwd -l bridge-vessel
   sudo install -d -m 0700 -o bridge-vessel -g bridge-vessel \
     "$base" "$base/state" "$base/git" "$base/shared" "$base/.ssh"
   sudo install -d -m 0755 "$base/bridge/bin" "$base/bridge/static" /etc/bridge-co
   sudo install -m 0755 "$bundle/bridge" "$bundle/vessel-intel" "$base/bridge/bin/"
   sudo cp -R "$bundle/static/." "$base/bridge/static/"
   sudo -u bridge-vessel "$base/bridge/bin/bridge" ops init-vessel \
     --state "$base/state" --git-root "$base/git" --shared-root "$base/shared" \
     --bind 127.0.0.1:8791 --vessel-url https://vessel.example.test \
     --owner fleet-owner --project demo
   ```

3. In `config.json`, keep `profile` as `vessel`, bind to `127.0.0.1` on port `8791`, enable `members_cookie_secure` and add your LAN HTTPS origin to `vessel_intel_origins`. Keep the Git and shared paths on the dedicated account. The embedded Intelligence Hub serves `/v1/` and `/mcp` on the same origin. Provide a separate `intel_endpoint` only if your team operates a compatible standalone service with its own matching access policy.

   修改安装目录中的 `config.json`，保留 `profile: vessel`，监听回环 `127.0.0.1:8791`，开启安全 Cookie，并把团队 HTTPS 源加入 `vessel_intel_origins`。Git 和共享文件使用专户目录。智力中枢默认与舰艇同源，只有团队另行运维兼容服务时，才配置独立 Intel 地址。

   ```json
   {
     "profile": "vessel",
     "bind": "127.0.0.1",
     "port": 8791,
     "members_cookie_secure": true,
     "members_git_root": "/var/lib/bridge-vessel/git",
     "vessel_shared_root": "/var/lib/bridge-vessel/shared",
     "vessel_intel_origins": ["https://vessel.example.test"]
   }
   ```

## HTTPS, nftables and SSH / HTTPS、防火墙与 SSH

Install the provided systemd and firewall templates. Adjust the installed copies to your network. For the web service, replace the template's `IPAddressAllow` with `IPAddressAllow=localhost` for a local proxy. For `sshd-bridge-co.service`, keep `IPAddressDeny=any` and change `IPAddressAllow` to your approved client CIDR. Set `ListenAddress` in `/etc/bridge-co/sshd_config` to the server's LAN IPv4 address. Keep `2222` separate from the system SSH port. Admit inbound TCP/443 and TCP/2222 from the approved range in your existing host firewall. The `bridge_co` nftables table rejects new connections from `bridge-vessel`, while replies to established inbound connections continue to work.

安装模板后修改系统里的副本。网页服务换成 `IPAddressAllow=localhost`，由本机代理接入。SSH 服务保留 `IPAddressDeny=any`，以实际客户端网段替换允许项，并在专用配置中填写服务端 LAN IPv4。Git 门卫单独监听 2222。宿主防火墙仅对授权网段开放 443 和 2222。nftables 的 `bridge_co` 表阻断专户主动建连，已建立的入站连接可以正常回包。

```sh
sudo install -m 0644 tools/company/bridge-co.nft /etc/bridge-co/bridge-co.nft
sudo install -m 0644 tools/company/sshd_config.bridge-co /etc/bridge-co/sshd_config
sudo install -m 0644 tools/company/bridge-co.service tools/company/sshd-bridge-co.service /etc/systemd/system/
sudoedit /etc/systemd/system/bridge-co.service /etc/systemd/system/sshd-bridge-co.service /etc/bridge-co/sshd_config
sudo test -e /etc/bridge-co/ssh_host_ed25519_key || \
  sudo ssh-keygen -t ed25519 -N '' -f /etc/bridge-co/ssh_host_ed25519_key
sudo nft -c -f /etc/bridge-co/bridge-co.nft
sudo install -d -m 0755 /run/sshd
sudo /usr/sbin/sshd -t -f /etc/bridge-co/sshd_config
sudo systemctl daemon-reload
sudo systemctl enable --now bridge-co.service sshd-bridge-co.service
```

Give the HTTPS proxy the certificate and key for the LAN hostname. Stock desktop builds use the bundled WebPKI root set. Use a chain it trusts, for example a publicly trusted certificate issued through DNS validation with internal DNS pointing members to a private address. Keep the reverse proxy on the host under its own account. Forward the whole origin, including `/v1/` and the SSE and long-poll streams. For Nginx on the same host, a site block can use the following settings.

给 HTTPS 代理配置局域网域名的证书及对应私钥。原版桌面客户端使用内置 WebPKI 根证书，以它信任的链签发证书。可通过 DNS 验证取得公开信任的证书，再用内部 DNS 解析到私网。反向代理用独立账户，转发整个站点并保留事件流。

```nginx
server {
    listen 192.0.2.20:443 ssl;
    server_name vessel.example.test;
    ssl_certificate     /etc/nginx/tls/vessel-fullchain.pem;
    ssl_certificate_key /etc/nginx/tls/vessel-key.pem;
    allow 192.0.2.0/24;
    deny all;

    location / {
        proxy_pass http://127.0.0.1:8791;
        proxy_set_header Host $http_host;
        proxy_http_version 1.1;
        proxy_buffering off;
        proxy_request_buffering off;
        proxy_read_timeout 90s;
    }
}
```

Validate with `sudo nginx -t`, reload the proxy, and open the HTTPS address from a team device. On Linux, use `sudo nft list table inet bridge_co`, `sudo systemctl status bridge-co sshd-bridge-co`, and `ss -lnt` to check filtering and listeners. The packaged `perm-check.sh` expects the template's Tailscale listeners. Use its signing-key mode for a loopback-plus-proxy deployment and check your configured listener IPs separately. [Permission checks](../tools/company/README.md)

先跑 `sudo nginx -t` 并重载代理，再从同事设备打开 HTTPS 地址。用 `sudo nft list table inet bridge_co`、`sudo systemctl status bridge-co sshd-bridge-co` 和 `ss -lnt` 核对过滤规则和监听地址。模板的完整权限检查脚本按 Tailscale 监听编写，使用回环代理时可运行公钥文件的元数据检查，并单独核对监听。

```sh
sudo sh tools/company/perm-check.sh --signing-key "$base/state/clean-manifest.ed25519" bridge-vessel
sudo -u bridge-vessel "$base/bridge/bin/bridge" ops clean-public-key --state "$base/state"
```

## Projects and tokens / 项目与令牌

1. Initialize the bare repository under the Git root. In `成员管理`, add the member and their SSH public key. Distribute the SSH host fingerprint through a trusted channel.

   在 Git 根目录建立裸仓。到 **成员管理** 添加成员和 SSH 公钥。通过可信渠道提供 SSH 主机指纹。

   ```sh
   sudo -u bridge-vessel git init --bare --initial-branch=main "$base/git/demo-repo.git"
   ```

2. Issue a `bm_` for the administrator from the member page. Use it in a private terminal to register the project and grant one of `ro`, `handback` or `merge`. Create the sample `worker` before granting it access. Change the sample device name for every `bvl_` and give each participant only their own tokens through a private channel.

   在成员页为管理员签发 `bm_`，在私密终端中登记项目、给已创建的 `worker` 授权并签发设备令牌。每台设备使用独立名称，返回的 `bvl_` 仅私发给对应成员。

   ```bash
   vessel=https://vessel.example.test
   read -r -s -p 'Owner bm_ token: ' owner_bm
   printf '\n'
   owner_post() {
     printf 'Authorization: Bearer %s\n' "$owner_bm" | \
       curl --silent --show-error --fail-with-body --header @- \
         --header 'Content-Type: application/json' --header 'X-Bridge: 1' \
         --data "$2" "$vessel$1"
   }
   owner_post /api/members/project '{"name":"demo","repo":"demo-repo"}' | jq -e '.ok'
   owner_post /api/members/grant '{"member":"worker","project":"demo","level":"handback"}' | jq -e '.ok'
   owner_post /api/members/link-token '{"member":"worker","device":"workstation"}' | jq -er '.token'
   unset owner_bm
   ```

3. Generate `authorized_keys` on the server. Use `--force` on subsequent runs after adding or revoking keys. An owner can seed the protected branch once after registering an owner SSH key. Later protected updates go through PoW. Members can then clone the repository from the Git-only SSH entry.

   在服务端生成 `authorized_keys`。新增或撤销公钥后，用相同命令加 `--force` 更新生成文件。登记管理员公钥后，管理员可首次推送受保护分支，之后走 PoW。成员随后从专用的 Git SSH 入口克隆。

   ```sh
   # On the server / 服务端
   sudo -u bridge-vessel "$base/bridge/bin/bridge" git-gate keys \
     --state "$base/state" --git-root "$base/git" --out "$base/.ssh/authorized_keys"
   # From the owner's existing demo checkout after authorizing their SSH key / 管理员初始化
   git push ssh://bridge-vessel@vessel.example.test:2222/demo-repo.git HEAD:main
   # On the member's machine / 成员侧
   git clone ssh://bridge-vessel@vessel.example.test:2222/demo-repo.git
   ```

4. Put the project into the first member's desktop using the Pod's join JSON. Check the public key with `bridge ops clean-public-key` before enabling cleanup. Revoke retired devices through `POST /api/members/token/revoke` with the issuance ID and owner authorization.

   使用项目舱的入舰 JSON 为成员配置桌面。开启可选清理功能前，用 `bridge ops clean-public-key` 核对公钥。设备退役后，管理员用签发时返回的 ID 调用令牌撤销接口。

## Optional Diff model / 可选 Diff 模型

Leave the model fields blank for the default 100% offline static report. To enable team model assistance, configure any SystemOne-compatible service (loopback, RFC 1918 LAN, Tailscale CGNAT HTTP, or non-credentialed HTTPS) via:

1. **Vessel initialization**: pass `--local-llm-url` and `--local-llm-model` to `bridge ops init-vessel` (advertised automatically via `GET /api/vessel/join-info`); or
2. **Desktop join dialog**: fill in `local_llm_url` and optional `local_llm_model` directly in **连接舰艇** (persisted in `vessel-config.json` without tokens); or
3. **Host override**: set `local_llm_url` / `local_llm_model` in `desktop-config.json` or environment variables `BRIDGE_BRAIN_URL` / `BRIDGE_BRAIN_MODEL`.

The endpoint must accept `POST` and return `answers` with `risk_level`, `change_kind` and `review_focus` choice objects. All diff samples are redacted and bounded before transport, and link-local addresses (`169.254.0.0/16`, `fe80::/10`) are blocked. [SystemOne request and response](../desktop/src-tauri/src/brain.rs)

模型字段留空时完全离线运行。如需团队模型增强，可通过以下任一方式动态配置兼容 SystemOne 的局域网/回环 HTTP 或无凭证 HTTPS 端点：在 `bridge ops init-vessel` 传入 `--local-llm-url` 与 `--local-llm-model`（由 `/api/vessel/join-info` 自动通告）、在桌面 **连接舰艇** 弹窗手动填写，或在 `desktop-config.json` / `BRIDGE_BRAIN_URL` / `BRIDGE_BRAIN_MODEL` 中指定。原生传输前强制执行脱敏与长度上限，并拦截链路本地地址（`169.254.0.0/16`、`fe80::/10`）。

```sh
# Optional loopback SSH forward if the team model host is reachable only via SSH:
ssh -NT -o ExitOnForwardFailure=yes -L 127.0.0.1:8009:127.0.0.1:8009 model-user@model.example.test
```

## Optional TrendRadar feeder / 可选 TrendRadar 投递

Run TrendRadar and its Python feeder in a separate process that can access public feeds. Create a unique `brf_` token with a random body of 32–80 base64url characters. Store only its full-token SHA-256 as `vessel_radar_token_sha256` in the Vessel config. Inject the actual token into the feeder's service environment as `VESSEL_RADAR_TOKEN`. Schedule the feeder after a successful public export. Use the same approved `vessel_private_fingerprints` on both services if your deployment uses them. [Feeder format and retry behavior](../tools/trend_radar_worker/README.md)

TrendRadar 和 Python 投递器在可访问公开信源的独立进程中运行。创建专用 `brf_`，后缀为 32–80 位随机 base64url 字符。舰艇配置仅填整个令牌的 SHA-256 为 `vessel_radar_token_sha256`。投递器的服务环境用 `VESSEL_RADAR_TOKEN` 注入原值。可在成功导出后定时投递，已启用私密摘要过滤的部署在两端使用同一套批准过的指纹。

```sh
python3 tools/trend_radar_worker/feeder.py \
  --export /path/to/public-trend-brief.json \
  --inbox https://vessel.example.test/v1/radar/inbox
```

## Personal lock / 机级个人订阅锁

The administrator creates a single machine-wide `personal.lock` for the designated standard user who runs Bridge's personal slot. Confirm old sessions and their watchers have stopped before initial setup or recovery. The commands below create a lock only when no file is present. A crash marker in an existing lock belongs to the verified recovery workflow. [Recovery steps](../desktop/HARDENING-R3.md#机级个人订阅槽位)

管理员为运行个人槽位的普通账户预置一个机级锁。首次设置或恢复前，核对旧会话及其看守已停止。下列命令只在文件缺失时创建。已有文件若保留崩溃标记，走核对停机后的恢复流程。

### Linux and macOS / Linux 与 macOS

Set `slot_user` to the real account. Use the host's system drive and leave the parent directory root-owned, without group or other write permission. The lock is a single-link regular file with mode `0600`.

将 `slot_user` 改成实际账户。使用本机文件系统，父目录由 root 持有，组和其他用户不可写。锁文件为单链接普通文件，权限 `0600`。

```sh
slot_user=bridge-operator
case "$(uname -s)" in
  Linux)  lock_dir=/var/lib/BridgeDesktop; root_group=root ;;
  Darwin) lock_dir='/Library/Application Support/BridgeDesktop'; root_group=wheel ;;
esac
sudo install -d -o root -g "$root_group" -m 0755 "$lock_dir"
if sudo test ! -e "$lock_dir/personal.lock" && sudo test ! -L "$lock_dir/personal.lock"; then
  sudo install -o "$slot_user" -g "$(id -gn "$slot_user")" -m 0600 /dev/null "$lock_dir/personal.lock"
fi
node desktop/scripts/verify-personal-lock.mjs --path "$lock_dir/personal.lock" --principal "$(id -u "$slot_user")"
```

### Windows / Windows

Run in elevated PowerShell on first setup. Give the operator read/traverse on the directory and read/write on the file. Keep `SYSTEM` and Administrators in control. The operator must be a standard user so the ACL keeps the file from being replaced or deleted by that account.

首次设置在管理员 PowerShell 中运行。控制账户只获得目录读取与通过、文件读写权限。系统和管理员组保留完全控制。控制账户须为普通用户。

```powershell
$account = Read-Host 'Standard user (COMPUTER\name or DOMAIN\name)'
$sid = ([System.Security.Principal.NTAccount]::new($account)).Translate([System.Security.Principal.SecurityIdentifier]).Value
$admins = '*S-1-5-32-544'
$dir = Join-Path ([Environment]::GetFolderPath('CommonApplicationData')) 'BridgeDesktop'
if (Test-Path -LiteralPath $dir) { throw 'BridgeDesktop already exists. Verify its ACL and recovery state first.' }
New-Item -ItemType Directory -Path $dir | Out-Null
icacls $dir /inheritance:r /grant:r '*S-1-5-18:(OI)(CI)F' "${admins}:(OI)(CI)F" "*${sid}:RX"
if ($LASTEXITCODE) { throw 'Could not set the BridgeDesktop directory ACL.' }
icacls $dir /setowner $admins
if ($LASTEXITCODE) { throw 'Could not set the BridgeDesktop directory owner.' }
$lock = Join-Path $dir 'personal.lock'
[IO.File]::Open($lock, [IO.FileMode]::CreateNew).Dispose()
icacls $lock /inheritance:r /grant:r '*S-1-5-18:F' "${admins}:F" "*${sid}:(GR,GW)"
if ($LASTEXITCODE) { throw 'Could not set the personal.lock ACL.' }
icacls $lock /setowner $admins
if ($LASTEXITCODE) { throw 'Could not set the personal.lock owner.' }
node desktop/scripts/verify-personal-lock.mjs --path $lock --principal $sid
```
