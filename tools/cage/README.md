# 项目笼：员工电脑上 agent 的隔离（模板）

为什么、拿了什么、没拿什么：见 `docs/decisions/2026-11-16-成员与项目隔离.md` 的「项目笼」一节。
这里只是模板和说明：**没有在任何机器上真的建过虚拟机 / 容器、没有实跑过**。第一次用要在一台公司测试机上按下面「验收」走一遍。

## 一个项目一个笼
- agent 跑在容器里，容器只挂**这一个项目目录**（`/workspace`）；笼自己的定义、公司策略、公司规矩、git 主机指纹都只读挂进去。
- 主机的登录、浏览器配置、`~/.ssh`、`~/.claude`、`~/.gitconfig`、docker.sock 都不挂。笼里的 Claude 登录、笼钥匙放在笼自己的卷（`cage-home`）里，每个项目一份，互不相通。
- agent 在 `internal` 网络里，没有到外面的路由；唯一的出口是 `egress`（squid），只按白名单放行：模型 API 和登录（HTTPS 443）、公司 git（门卫专用 sshd，ubuntu 的 Tailscale 地址 2222）。其余一律拒。
- 公司 git 按用户 11-16 定的部署：公司舰桥和 git 门卫在 ubuntu 上（账户 `bridge-co`，见 `tools/company/`），只走 Tailscale。员工电脑先用带 `tag:staff` 的 auth key 入网，笼的出口经员工电脑的 Tailscale 到 `100.x.y.z:2222`（容器经主机的 Tailscale 出去，在 Docker Desktop / Linux 上都没实测过）。
- 出口挂了或者配置有错（构建时 `squid -k parse` 不过）：agent 没有网，**不会退回直连**。
- 开机检查 `cage-check`：直连能通、白名单外能通、主机的 ssh-agent / 钥匙 / 云账号 / git 凭证助手被带进来了、公司策略能改——任何一条成立就退出，不起 agent。

## 文件
| 文件 | 干什么 |
|---|---|
| `compose.yaml` | 笼的定义：agent + egress，两张网，挂载 |
| `Dockerfile` | agent 镜像：git、ssh、nc、curl、指定版本的 Claude Code；非 root 用户 `agent` |
| `cage-check.sh` | 开机检查（只看不改） |
| `ssh_config` | 笼里的 ssh：只连公司 git、经出口、只用笼钥匙、不用 agent |
| `known_hosts` | 公司 git 的主机指纹（要填） |
| `egress/` | 出口：`squid.conf`、`allowlist.txt`（HTTPS 白名单）、`git_ssh.txt`（ssh 白名单） |
| `managed-settings.json` | Claude Code 的公司策略样例（下面细说） |
| `rules/CLAUDE.md` | 笼里的公司规矩（只读） |
| `devcontainer.json` | 想用 VS Code 打开笼时用（见「VS Code」） |
| `offboarding.md` | 离职回收清单 |

## 怎么用（每个项目做一次）
1. 把整个 `tools/cage/` 拷到项目根目录，改名 `.devcontainer/`。
2. 改占位：`100.x.y.z`（ubuntu 的 Tailscale 地址：`ssh_config`、`egress/git_ssh.txt`）、`known_hosts`（`[100.x.y.z]:2222` 那一行）、`managed-settings.json` 里的 `git.company.example`（官方沙箱的网络白名单按域名写，认不认 IP 没核实；认不了就用 ubuntu 的 MagicDNS 名字）、`forceLoginOrgUUID`、`mcp.company.example`。
3. 起笼：在项目根目录
   `CLAUDE_CODE_VERSION=<公司验过的版本> docker compose -f .devcontainer/compose.yaml run --rm agent`
   （Windows PowerShell：先 `$env:CLAUDE_CODE_VERSION="<版本>"` 再跑 `docker compose ...`）
4. 第一次进笼：用公司的 Team / Enterprise 账户登录 Claude（`forceLoginMethod` / `forceLoginOrgUUID` 只认公司组织）。登录留在这个笼的 `cage-home` 卷里。

## 笼钥匙（git）
笼里用的 git 钥匙在笼里生成、私钥不出笼，经公司舰桥的 git 门卫（`tools/git_gate.py`）只能拉 / 推这一个项目的仓：
1. 笼里：`ssh-keygen -t ed25519 -N "" -f ~/.cage/git_key -C "<账号>-cage-<项目>"`，再 `cat ~/.cage/git_key.pub`。
2. 管理员在公司舰桥「成员」页 →「git 钥匙」：选这个人、在「钥匙能用在哪些项目」里选「只给 <项目>（笼钥匙）」、贴公钥。（这个人要先有这个项目的授权。）
3. 管理员在 ubuntu 上重新生成 bridge-co 的 authorized_keys（`tools/company/README.md` 第 9 步）：
   `sudo -u bridge-vessel /var/lib/bridge-vessel/bridge/bin/bridge git-gate keys --state /var/lib/bridge-vessel/state --git-root /srv/git-co --out /var/lib/bridge-vessel/.ssh/authorized_keys --python /usr/bin/python3`
   每行都是 `command="… git_gate.py serve --member <账号> --key <钥匙id> …",no-port-forwarding,no-X11-forwarding,no-agent-forwarding,no-pty`。
4. 笼里：`git clone company-git:<仓名>.git` / `git push`。门卫每次现查：停用这个人、收回这个项目、去掉这把钥匙，下一次连接就拒。

## managed-settings.json（Claude Code 的公司策略）
键名照 Claude Code 官方文档（code.claude.com/docs/en/settings-example、managed-settings）：
- `permissions.disableBypassPermissionsMode: "disable"`：关掉「跳过所有权限确认」模式。
- `permissions.blockReadsOutsideWorkingDirectories` / `blockWritesOutsideWorkingDirectories`：工作目录之外不读不写（各要 v2.1.257 / v2.1.314 以上，所以 `requiredMinimumVersion` 设成 2.1.314）。
- `allowedMcpServers` + `allowManagedMcpServersOnly: true`：只许公司列出的 MCP（只写了 URL，本地 stdio 的 MCP 都不加载）；`disableClaudeAiConnectors: true` 关掉 claude.ai 的连接器。
- `sandbox`：开官方沙箱，起不来就不启动（`failIfUnavailable`），被拦的命令不许在沙箱外重试（`allowUnsandboxedCommands: false`），沙箱里命令的网络只许公司 git、用户不能自己加（`allowManagedDomainsOnly`）。
- `forceLoginMethod` / `forceLoginOrgUUID`：只认公司组织的 claude.ai 登录（正规的 Team / Enterprise 席位）。
- `env.CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC`：不发非必要流量（和出口白名单对上）。
- 想更严：加 `allowManagedPermissionRulesOnly: true`（只认公司下发的权限规则，员工自己的「以后不用问」都不算）——会多很多确认，按需要开。

放哪：不用笼、直接在员工电脑上用时，放系统目录（macOS `/Library/Application Support/ClaudeCode/`、Linux / WSL `/etc/claude-code/`、Windows `C:\Program Files\ClaudeCode\`），或在 claude.ai 管理后台下发（server-managed settings）。笼里由 `compose.yaml` 只读挂到 `/etc/claude-code/managed-settings.json`。

**容器里要先试**：官方沙箱在 Linux 上靠用户命名空间，没特权的容器里常常起不来；`failIfUnavailable: true` 会让 Claude Code 在笼里拒绝启动。试过确实起不来的话，笼里那份把 `failIfUnavailable` 改成 `false`——这时边界是容器本身（只挂一个目录 + internal 网络 + 出口白名单），员工电脑上直接用的那份保持 `true`。

## VS Code（可选）
`devcontainer.json` 让 VS Code 的 Dev Containers 打开同一个笼。注意：Dev Containers 默认会把主机的 ssh-agent、git 配置、git 凭证助手带进容器——这和「主机的钥匙不带进去」相反。`remoteEnv` 清掉了 `SSH_AUTH_SOCK`，`cage-check` 会查出带进来的凭证助手；主机这边还要在 VS Code 设置里关掉 Dev Containers 的「复制 git 配置」和「git 凭证助手」（设置名以 VS Code 文档为准）。拿不准就只用上面的命令行方式。

## 验收（在公司测试机上，第一次用时）
- [ ] 笼里 `curl --noproxy '*' https://example.com` 不通；`curl https://example.com` 被出口拒（403）；`curl https://api.anthropic.com` 有回应
- [ ] 停掉 egress（`docker compose -f .devcontainer/compose.yaml stop egress`）后，笼里什么都连不上
- [ ] 笼里看不到主机的家目录、别的项目；`ls ~/.ssh` 没有主机的钥匙；`ssh-add -l` 报没有 agent
- [ ] `touch /workspace/.devcontainer/x`、改 `/etc/claude-code/managed-settings.json` 都失败
- [ ] 笼钥匙能拉这个项目的仓；拉别的仓回「没有这个仓库或无权访问」；成员页停用后再拉也是这句
- [ ] Claude Code 在笼里能登录公司组织；`/status` 里看得到公司策略

## 防不住的
- **被授权的人仍能带走那一个项目**：能看、能拉，就能复制。笼防的是 agent 顺手越界（读别的目录、带走主机凭证、连不该连的地方），不防有意带走的人。对后者只有：拆项目、最小授权（能只读就只读、核心模块单独成仓不给）、审计事后查、合同。
- 员工不进笼、直接在自己电脑上用 agent：笼管不到。员工电脑上直接用时至少下发上面的 managed settings（官方沙箱 + 网络白名单）。
- 屏幕、拍照、手抄。
- 出口只看主机名、不看内容：白名单里的地址（模型 API、公司 git）能带出去什么，出口管不了。发给模型的代码，模型提供方看得到——用公司的 Team / Enterprise 账户、按合同的数据条款。

## 不做的
不做任何规避模型提供方检测的事：不配代理节点换出口国家、不改时区 / 语言 / 设备指纹、不伪装运行环境、不用多个订阅账号轮换。公司用正规的 Team / Enterprise 账户。
