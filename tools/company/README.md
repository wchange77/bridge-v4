# 舰艇 B 档模板

舰艇以 `bridge-vessel` 系统账号运行，网页和 SSH 只监听 Tailscale 地址。两个系统服务启动前均加载 `bridge-co.nft`。它拒绝该账号主动发起的网路连接，允许已经建立的入站连接回包。账号只属于自己的组，密码锁定，登录 shell 为 `/bin/sh`。SSH 的每把公钥通过 Rust Git 门卫限定用途。

| 路径 | 用途 |
|---|---|
| `/var/lib/bridge-vessel/bridge` | 只读挂载发布文件，含 `bin/bridge` 和 `config.json` |
| `/var/lib/bridge-vessel/state` | 成员表、审计、`vessel.db` 及可选的舰队健康快照 |
| `/var/lib/bridge-vessel/git` | 舰艇项目的裸 Git 仓 |
| `/var/lib/bridge-vessel/shared` | 非 Git 项目的共享文件，由舰艇网页进程访问 |
| `/var/lib/bridge-vessel/.ssh` | 仅 SSH 门卫挂载，含生成的 `authorized_keys` |
| `/etc/bridge-co` | 两服务复用的防火墙规则与专用 sshd 配置 |

系统服务用 `ProtectHome=tmpfs`，逐个挂回表中的必要目录。舰艇不需要安装个人 agent-kit。使用独立的状态目录。发布时设置上述数据目录属主为 `bridge-vessel:bridge-vessel` 且权限为 `0700`，配置和 `authorized_keys` 为 `0600`。从样例填入网页及 SSH 的监听地址。若在 HTTPS 下使用网页，将 `members_cookie_secure` 打开。

首次建管理员使用 `bin/bridge members --state /var/lib/bridge-vessel/state add-owner`。登记项目、成员与公钥后，用 `bin/bridge git-gate keys --state /var/lib/bridge-vessel/state --git-root /var/lib/bridge-vessel/git --out /var/lib/bridge-vessel/.ssh/authorized_keys` 生成强制命令。运行 `bin/bridge git-gate --help` 可查看门卫命令。

`GET /api/fleet` 读取状态目录的 `fleet.json`，输入兼容舰桥的 `machines`、`hosts`、`env` 健康快照结构。发布者应原子替换快照文件，并且只提供已授权上报的健康数据。无快照时返回 0 台，输出只包含设备名、健康状态和磁盘摘要。成员令牌用 `bm_`。舰桥连接令牌用 `bvl_`，绑定成员和设备。

旧舰队快照在启动时清洗落盘，磁盘路径换成 `disk-N`，负占用标记为未知，保留字节数。设备上报如果返回 `durability: pending_directory_sync`，快照已经可读，硬盘上的目录记录仍待确认。可以重报，仍在发生的告警保留原卡号和起点。

隔离装机演练使用 `tools/company/vessel-deploy-dryrun.sh --bridge PATH [--source FROZEN_DB]`。需要 Linux、bubblewrap（含独立用户和网络命名空间）、systemd-analyze、nft 和 OpenSSH。它检查原模板，复制可选冻结库，用随机回环端口演练真实内核的冷启动、SIGKILL 后自动重启和接口恢复。

正式专户首次启动并生成清理签名密钥后，运行 `sudo sh tools/company/perm-check.sh`，核对实际挂载、监听、防火墙和密钥元数据。独立核对密钥元数据可用 `sh tools/company/perm-check.sh --signing-key FILE OWNER`。用户服务模板已停用。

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

桌面用 `POST /receipt` 提交同一清单的 `id`、`blake2b`、`decision`（`applied` 或 `declined`）和签名，可附 `generation`。签名使用 `vessel-clean-receipt-v1` 作为首行，末尾增加 decision 一行。相同有效回执重送返回同一结果。舰艇用 Ubuntu 的 `/usr/bin/b2sum` 计算清单摘要。

成员可用 `DELETE /grant?device=<id>` 撤权，桌面可用 `POST /revoke`。撤权立即清空索引、撤掉未领取的卡并关闭新领取。已有执行权的卡可交回有效签名回执。撤权返回 `revoking_after_inflight` 时，通过 `GET /grant` 查询状态，末笔在途回执入账后状态为 `revoked`。

设备失联时，在途卡会继续停在 `revoking_after_inflight`。到期时间只约束领取，已经领取的卡无自动超时或强制解除入口。设备恢复后，由机主核对实际移动结果，再由原设备为同一代次和清单补交签名回执。若设备无法恢复，保留撤权和清单供人工核对。
