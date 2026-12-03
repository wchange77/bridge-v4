# 舰艇 B 档模板

舰艇以 `bridge-vessel` 系统账号运行。网页和 SSH 模板默认只开放回环，部署时填写团队 VLAN、LAN 或 Tailscale 的监听地址和客户端网段。两个服务启动前均加载 `bridge-co.nft`，允许已建立的入站连接回包，拒绝舰艇专户发起新连接。

| 路径 | 用途 |
|---|---|
| `/var/lib/bridge-vessel/bridge` | 只读发布目录，含 `bin/bridge`。需要网页时放入发布版 `static/` |
| `/var/lib/bridge-vessel/state` | 初始化生成的 `config.json`、清理签名密钥、成员表、审计和 `vessel.db` |
| `/var/lib/bridge-vessel/git` | 舰艇项目的裸 Git 仓 |
| `/var/lib/bridge-vessel/shared` | 非 Git 项目的共享文件，由舰艇网页进程访问 |
| `/var/lib/bridge-vessel/.ssh` | 仅 SSH 门卫挂载，含生成的 `authorized_keys` |
| `/etc/bridge-co` | 两服务复用的防火墙规则与专用 sshd 配置 |

## 首次初始化

1. 创建系统账号 `bridge-vessel`，将主组设为同名组、锁定系统口令，保留 `/bin/sh` 供 SSH 强制命令使用。由该账号持有舰艇根目录及三个数据目录，权限设为 `0700`。发布程序和网页放在发布目录。
2. 以舰艇专户运行向导。示例使用回环。开放给同事时，将 `--bind` 和 `--vessel-url` 改为实际地址。若通过 HTTPS 反向代理访问，`--vessel-url` 填代理对外的 HTTPS 地址。

```sh
BRIDGE=/var/lib/bridge-vessel/bridge/bin/bridge
STATE=/var/lib/bridge-vessel/state
sudo -u bridge-vessel "$BRIDGE" ops init-vessel \
  --bind 127.0.0.1:8791 --vessel-url http://127.0.0.1:8791 \
  --owner team-admin --project example-project
```

向导从终端读取并确认口令。自动化可加 `--non-interactive`，通过标准输入的一行或 `BRIDGE_VESSEL_OWNER_PASSWORD` 提供至少 10 个字符的口令。`--state`、`--git-root`、`--shared-root` 优先于 `BRIDGE_VESSEL_STATE`、`BRIDGE_VESSEL_GIT_ROOT`、`BRIDGE_VESSEL_SHARED_ROOT` 环境变量。三处使用彼此独立的绝对路径，由专户持有，禁止软链接和可被其他账号替换的上级目录。启用本地模型时同时填写 `--local-llm-url` 和 `--local-llm-model`，也可通过 `VESSEL_LOCAL_LLM_URL` 和 `VESSEL_LOCAL_LLM_MODEL` 提供。舰艇下发可公开的模型地址，B 档仍禁止舰艇主动访问模型和其他服务。

重复运行可沿用原配置、管理员和密钥。`--force` 更新配置并轮换签名密钥，安排停机后再使用，之后重启并在各桌面重新核对公钥。`--project` 登记项目 ID，对应的裸仓和共享项目目录按需建立。

`bridge-vessel-join-v1` JSON 包含两个服务地址、可选本地模型地址、签名公钥和项目 ID。`GET /api/vessel/join-info` 由成员会话或设备令牌读取，只列出当前账号有权访问的公开项目。管理员先登记成员，再给每位同事的每台设备单独签发令牌。令牌只通过可信渠道交付给对应成员。

```sh
sudo -u bridge-vessel "$BRIDGE" members --state "$STATE" link-token MEMBER DEVICE
```

## 上线配置与检查

把 `bridge-co.nft` 和填好地址的 `sshd_config.bridge-co` 安装到 `/etc/bridge-co`，sshd 配置文件命名为 `sshd_config`。安装专用 SSH 主机密钥。登记成员公钥后，用 `bridge git-gate keys --state "$STATE" --git-root "$GIT_ROOT" --out "$SSH_DIR/authorized_keys"` 生成权限为 `0600` 的强制命令文件。标准路径下 `GIT_ROOT=/var/lib/bridge-vessel/git`，`SSH_DIR=/var/lib/bridge-vessel/.ssh`。SSH 门卫的路径使用无空格的绝对路径。

将两个 `.service` 模板安装为系统服务。通过两个服务的 drop-in 清空再设置 `IPAddressAllow`，保留 `IPAddressDeny=any`。下面是文档网段，实际部署须填成员的网段。

```ini
[Service]
IPAddressAllow=
IPAddressAllow=192.0.2.0/24
```

同机 HTTPS 代理需要同时允许 `localhost`。自定义根目录时，通过 drop-in 同步调整 `TemporaryFileSystem`、`BindPaths` 与 `BindReadOnlyPaths`。替换列表前先用空行清除原值。网页服务的 `BRIDGE_VESSEL_STATE` 应指向向导生成配置的状态目录。发布目录改变时同步替换 `WorkingDirectory` 与 `ExecStart`，SSH 仍从专用 `sshd_config` 读取监听地址和 `AuthorizedKeysFile`。网页进程的挂载只包括发布、状态、Git 和共享目录。SSH 门卫挂载发布、状态、Git 和 SSH 目录。

完成配置后重读服务定义并启动。

```sh
sudo systemctl daemon-reload
sudo systemctl enable --now bridge-co.service sshd-bridge-co.service
```

用 `sudo sh tools/company/perm-check.sh --lan-cidr "$LAN_CIDR"` 核对专户、挂载、监听、防火墙和密钥元数据。自定义安装可传 `--root`、`--state`、`--git-root`、`--shared-root`、`--app`、`--ssh-dir` 及端口。`--layout-only` 只校验初始化产物。`--signing-key FILE OWNER` 单独检查密钥权限。

隔离演练需要 Linux、bubblewrap（支持独立用户和网络命名空间）、systemd-analyze、nft、OpenSSH、OpenSSL、Git 和 Python 3。它会在临时挂载和独立网络内执行向导，检查专户出站拒绝、冷启动、SIGKILL 后恢复及鉴权。可选的 `--source FROZEN_DB` 以只读方式复制冻结库。自定义路径映射到演练临时目录。

```sh
bash tools/company/vessel-deploy-dryrun.sh --bridge "$CARGO_TARGET_DIR/release/bridge" \
  --lan-cidr 192.0.2.0/24 --root /var/lib/bridge-vessel
```

`GET /api/fleet` 读取状态目录的 `fleet.json`，支持 `machines`、`hosts`、`env` 健康快照。发布者应原子替换快照，只提供已授权上报的健康数据。无快照时返回 0 台。设备上报若返回 `durability: pending_directory_sync`，快照已可读但目录记录尚待同步。重报时仍在发生的告警保留原卡号和起点。

## Git 与共享文件

项目权限为 `ro`、`handback`、`merge`、`owner`。旧 `rw` 等同 `merge`。交卷者仅能新建或快进更新自己的 `handback/<member>/...` 分支。字面分支 `handback` 保留作命名空间入口。项目默认分支、`main` 和 `master` 都禁止强推和删除。仓库已有的接收钩子继续生效。

`GET /api/vessel/files?project=<pid>&path=<相对路径>` 返回文件或目录元数据。加 `download=1` 下载，`HEAD` 可查大小。上传用 `PUT` 发送原始字节，支持分块传输，限额 2 GiB。连续 30 秒无分块或流式上传超过 15 分钟返回 408，释放上传槽并清理暂存。删除用 `DELETE`。写请求带 `X-Bridge: 1`。上传只创建新文件，同名返回 409。共享目录与所需子目录由账号管理，各项目分别放在共享根下。

`DELETE` 把文件挪到项目同盘的 `_dup_待删除/<id>/payload`。旁边的 `manifest.json` 记录原路径、操作者、30 天恢复日期和移动后文件的实际大小。有清单且有 payload 时可恢复。若大小暂为 `null`，先从 payload 核对大小，再检查原路径是否空闲并挪回。有清单且无 payload 表示未完成移动。恢复由操作员负责。

## 项目舱

登录后通过 `/#pod?project=<pid>` 查看授权项目、分支、交卷、文件目录摘要和任务。接口位于 `/api/vessel/pod`，通过 `?project=<pid>` 指定项目。不给项目号时返回调用者的项目列表。

`POST /api/vessel/pod/task` 登记 `title`、`worker`、`tester`、测试 `command` 参数数组、允许改动的 `paths`、`max_files` 和两项 `reviewers`（`member`、`provider`）。服务锁定验收条件和当前默认分支基线，返回 `work_id` 与交卷分支。只接受已授权项目成员的证明。

`POST /api/vessel/pod/evidence` 接收 `work_id`、`head_sha` 及证据类型。交卷者提交 `type=handback`。验收人提交 `type=test`、`command_sha256`、`exit_code`、`output_sha256`。两位不同厂商的指定审查者各提交 `type=review`、`verdict`、`report_sha256`。服务按鉴权身份记录验收和审查，项目舱只展示汇总判定。测试和审查在审查者环境执行。

`POST /api/vessel/pod/merge` 接收 `work_id`、`head_sha`。通过四项核验后，保留仓库的接收钩子，并在一笔 Git 引用事务中复核交卷、快进目标分支、记录 `merged_sha`。重试同一工单和提交时，目标分支仍包含记录的提交即可返回同一结果。首次合并时的引用变化、合入提交不再可达或证明未通过均返回 409。

## 桌面文件授权

接口前缀为 `/api/vessel/clean`。设备调用用 `bvl_`，成员调用用会话或 `bm_`。写请求带 `X-Bridge: 1`。设备 ID 命名空间属于令牌绑定的成员。所有目录默认关闭，授权只接受明确列出的绝对目录。Linux 和 macOS 路径逐段区分大小写，Windows 统一盘符大写和正斜杠，目录名保留大小写。

桌面用 `GET /grant` 读授权版本。用 `POST /grant` 发送 `version`、`roots`、`public_key` 和 `signature`。签名内容为 `vessel-clean-grant-v1\n` 加紧凑 UTF-8 JSON 数组 `[member,device,version,roots]`。公钥（32 字节）和签名（64 字节）用小写十六进制。首次登记后固定公钥。撤销或更新授权都会使旧版本签名失效。

桌面用 `POST /index` 提交当前 `generation` 和至多 4,096 条索引。每条包含 `path`、`size`、`mtime`（Unix 秒）、`blake2b`（BLAKE2b-512）。成员通过 `?device=<id>` 读 `/files`、`/space`、`/space/summary` 和 `/dups` 等接口。目录、重名查找和查重结果只覆盖该设备已授权的索引。

成员向 `POST /request?device=<id>` 提交 `action`（`move` 或 `trash`）及 `items`（含 `path`，移动时还含 `to`）。范围外路径返回 403。响应包含 `pending_host_confirm` 金卡。桌面从 `GET /cards` 取得清单与原始 `manifest_json`，用 BLAKE2b 校验清单，核对授权代次、路径和本机卷，并取得机主确认。

每张待确认卡带 `manifest_signature`。舰艇使用 Ed25519 签署原文 `vessel-clean-manifest-v1\n{blake2b}\n`，以 128 个小写十六进制字符返回签名。桌面先对 `manifest_json` 原字节计算 BLAKE2b-512，再用机主预置的公钥验签。

`GET /api/vessel/clean/public-key` 接受成员会话、`bm_` 或已登记的 `bvl_`，返回 64 个小写十六进制字符的 `public_key`。机主可独立运行 `bridge ops clean-public-key --state /var/lib/bridge-vessel/state` 核对，走可信渠道把公钥填入桌面。舰艇首次启动在状态目录创建 `clean-manifest.ed25519`，32 字节私钥只存为权限 `0600` 的普通文件，重启复用。灾备需一并保留此文件的权限和属主。私钥丢失后，引导器会生成新公钥，桌面须经机主重新核对并预置后才可恢复接单。

桌面在首次移动前以 `POST /claim` 提交 `id`、`generation`、`blake2b` 和 Ed25519 `signature`。签名内容逐行排列 `vessel-clean-claim-v1`、成员、设备、卡号、generation、清单摘要，每行包含末尾换行。收到 200 和 `inflight` 后可执行一次本机移动。

桌面用 `POST /receipt` 提交同一清单的 `id`、`blake2b`、`decision`（`applied` 或 `declined`）和签名，可附 `generation`。签名使用 `vessel-clean-receipt-v1` 作为首行，末尾增加 decision 一行。相同有效回执重送返回同一结果。舰艇在 Rust 内核内计算清单摘要。

成员可用 `DELETE /grant?device=<id>` 撤权，桌面可用 `POST /revoke`。撤权立即清空索引、撤掉未领取的卡并关闭新领取。已有执行权的卡可交回有效签名回执。撤权返回 `revoking_after_inflight` 时，通过 `GET /grant` 查询状态，末笔在途回执入账后状态为 `revoked`。

设备失联时，在途卡会继续停在 `revoking_after_inflight`。到期时间只约束领取，已经领取的卡无自动超时或强制解除入口。设备恢复后，由机主核对实际移动结果，再由原设备为同一代次和清单补交签名回执。若设备无法恢复，保留撤权和清单供人工核对。
