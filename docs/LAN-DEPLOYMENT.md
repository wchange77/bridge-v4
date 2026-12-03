# LAN deployment / 局域网部署

Run the Vessel on a dedicated Ubuntu/Linux account. Serve HTTPS and Git to a trusted LAN or tailnet, with separate directories for the app, the member registry, team repositories and shared files. In the examples, replace `vessel.example.test`, `192.0.2.20` and `192.0.2.0/24` with your team DNS name, LAN address and approved client range. The public repository never needs your real values or credentials.

用 Ubuntu/Linux 专户运行舰艇。只向可信局域网或 tailnet 开放 HTTPS 和 Git。程序、成员登记、团队仓库和共享文件分别放置。示例主机名、地址和网段都要换成自己的部署值。

## B-tier Linux installation / Linux B 档专户

1. On the server, install Git, OpenSSH, nftables and the reverse proxy you use. A source build also needs the Rust toolchain from `rust/Cargo.toml`. Run the build from the public checkout. [B-tier templates](../tools/company/README.md)

   安装 Git、OpenSSH、nftables 和 HTTPS 反向代理。源码构建需 `rust/Cargo.toml` 要求的 Rust 版本。从公开源码目录执行。

   ```sh
   sudo apt-get install git openssh-server nftables nginx bubblewrap jq
   cargo build --locked --release --manifest-path rust/Cargo.toml --bin bridge --bin vessel-intel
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
   sudo install -m 0755 rust/target/release/bridge "$base/bridge/bin/bridge"
   sudo cp -R static/. "$base/bridge/static/"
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
