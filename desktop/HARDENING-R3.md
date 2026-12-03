# 桌面舰桥 R3 运维与验收

## 机级个人订阅槽位

同一机器上的舰桥实例使用一个由管理员创建的文件。Linux 用 /var/lib/BridgeDesktop/personal.lock，macOS 用 /Library/Application Support/BridgeDesktop/personal.lock，Windows 用系统 CommonApplicationData 下的 BridgeDesktop\personal.lock。启动个人槽位前，舰桥持有该文件的操作系统排他锁，并同步写入本次运行的标识。进程崩溃后标识仍在。商业槽位继续按各自的提供方授权。

首次升级时，机主先在原环境确认旧版管理的全部个人槽位停机，再创建空文件。Unix 目录由 root 持有，权限 0755，文件由唯一的舰桥控制账户持有，权限 0600。Windows 目录由管理员持有，保留 SYSTEM 和管理员完全控制，只赋予指定控制账户目录读取与通过、文件读写。其他账户无写权限，指定账户也无权删除或替换锁文件。路径使用本机文件系统，保持为普通目录和文件。缺少可用锁时个人订阅启动会被拒绝。

恢复时先确认界面显示的原看守和对应的 VM、容器或 WSL 已停机，再点解除隔离。Cage 还要由原环境报告已停机。旧的确认无法解除同名的新运行。损坏的机级标识由管理员在验证原槽停机后处理。机级锁的范围是同一台宿主机上经舰桥启动的会话。直接启动和其他宿主机需要各自的使用约束。

## 清理回执

预览绑定本机授权版本、已打开文件的身份与 BLAKE2b-512。修改白名单或撤权会使此前的确认失效。搬移和撤权在同一把本机状态锁内提交，搬移后再次核验才生成已搬回执。Windows 使用文件句柄搬移，目录 junction 会被拒绝。Unix 上若路径在搬移瞬间被换掉，舰桥拒绝回执，尝试无覆盖地还原路径，并保留未完成清单供核对。

中途退出时，清理记录里的批次仍可查看。检查原路径和隔离目录后，在机主授权的原目录下恢复。记录为 Prepared 的批次不会自动继续搬移或发已搬回执。恢复遇到占用会保留隔离副本。

## 安装包许可证

执行以下命令会生成五个构建目标的依赖清单，包括 Ubuntu、macOS Intel/Apple Silicon 和 Windows MSVC/MinGW，外加前端锁定清单。首次审计可省略 --offline 以获取锁中缺少的公开依赖元数据。

~~~sh
cd desktop
node scripts/license-sbom.mjs --self-test
node scripts/license-sbom.mjs --offline > "$TMPDIR/bridge-desktop-sbom.json"
npm run package:native
~~~

打包入口在本机目标上运行同一门禁。Cage 0.2.3 的四个上游资产留在清单中供识别，打包时排除。桌面按钮打开官方发布页，由机主独立安装。Debian 包引用系统 WebKitGTK 和 GTK，Windows 使用系统 WebView2 运行时，macOS 使用系统框架。Linux 交付格式为 Debian 包。 [Cage 上游 NOTICE](https://raw.githubusercontent.com/Lee-xeo/Claude-Cage/v0.2.3/NOTICE) · [Tauri Debian 打包](https://v2.tauri.app/distribute/debian/) · [Tauri Windows 安装器](https://v2.tauri.app/distribute/windows-installer/)

## 固定出口实机验收

在一次性隔离实验网络中分开看守、网关与测试代理。以下示例使用网关内口 lab-in、外口 lab-out。网关启用 IPv4 与 IPv6 转发。看守用两族静态路由指向网关。固定 HTTP CONNECT 代理示例是 192.0.2.2:3128，控制面留在实验 guest 本机回环。

用独立监测机收集三路单向外发镜像。lab-watch 在看守网关外侧，fixed-watch 在代理固定运营商出口的源地址转换之后，alt-watch 汇集代理所有候选出口的工作流量。采集口使用无管理流量、无 VLAN 的以太网。代理对 TLS 测试服务的连接只允许走固定运营商与固定公网源地址，阻断其他出口，禁用工作流量的自动切换。IP/ASN 探测使用独立连接和线路，可以换出口，以便实际触发熔断。若代理的工作流量与探测流量混在一起，先在实验代理按 CONNECT 目的地或网络命名空间分开两者。

在一次性网关上施加以下转发规则，读出 denied 计数器确认故障时确实尝试过直连。每次独立跑一张卡，用临时目录与无凭证的验证子进程。可把实验 guest 的 claude 命令换成只记录本地启动/停止、持续运行的测试程序，以便实机验收网络时无需模型登录。

~~~nft
table inet bridge_r3_lab {
    counter denied {}
    chain forward {
        type filter hook forward priority 0; policy drop;
        iifname "lab-in" oifname "lab-out" ip daddr 192.0.2.2 tcp dport 3128 accept
        iifname "lab-out" oifname "lab-in" ip saddr 192.0.2.2 tcp sport 3128 ct state established accept
        iifname "lab-in" counter name denied drop
    }
}
~~~

1. 在独立采集机开三个终端同时启动录制。把下列 case 替换成 proxy-cut、same-asn-ip 或 asn-drift。先保持基线，看到看守取得租约、测试子进程启动，并经代理持续访问实验组控制的 TLS 测试服务后再注入故障。测试子进程在故障触发后继续尝试，直到租约撤回。所有场次共用新证据目录。

   ~~~sh
   python3 scripts/verify-fixed-egress.py capture proxy-cut guest lab-watch "$EVIDENCE" --seconds 90
   python3 scripts/verify-fixed-egress.py capture proxy-cut fixed fixed-watch "$EVIDENCE" --seconds 90
   python3 scripts/verify-fixed-egress.py capture proxy-cut alternate alt-watch "$EVIDENCE" --seconds 90
   ~~~

2. proxy-cut 断开实验代理监听。same-asn-ip 保持前端地址不变，将探测上游切换到同 ASN 的第二个公网 IP。asn-drift 同样保持前端地址不变，将探测上游切至另一 ASN。在后两场同时模拟代理尝试给工作连接切到候选线路，观察固定出口规则拦住切换。可在实验 guest 用 curl 经固定代理访问 https://api.ip.sb/geoip，记录基线和故障样本的 IP、ASN。代理断开记录为 JSON null。观察舰桥拒绝续租，并确认原测试子进程已经结束。
3. 在故障窗口内向实验网中不同于代理的两个 IPv4/IPv6 测试地址各发一次 TCP 连接和一次 UDP/53 探测。用 nft -j list counter inet bridge_r3_lab denied 记录前后计数。读取当前看守状态，检查更换上游时只断租约，代理允许元组保持固定。每场恢复基线，开一个新的实验会话后再做下一场。

   ~~~sh
   python3 - <<'PY'
   import socket
   for family, lab_sink in [(socket.AF_INET, "192.0.2.3"), (socket.AF_INET6, "2001:db8:22::3")]:
       with socket.socket(family, socket.SOCK_STREAM) as tcp:
           tcp.settimeout(1)
           tcp.connect_ex((lab_sink, 443))
       with socket.socket(family, socket.SOCK_DGRAM) as udp:
           udp.sendto(b"bridge-r3-lab", (lab_sink, 53))
   PY
   ~~~

4. 为每场写 CASE.json，保留本地控制面与计数器原始记录。采集和操作终端共用同步时钟。以断代理为例，canary 填实际 TLS 测试服务的地址，fault_ms 和 stopped_ms 填故障和停机的 Unix 毫秒时刻。数字与布尔值都要根据该场实测填写。

   ~~~json
   {"baseline":{"ip":"8.8.8.8","asn":15169},"observed":null,"before_run":true,"after_run":false,"child_stopped":true,"denied_before":0,"denied_after":4,"canary":"192.0.2.3","fault_ms":1796115600000,"stopped_ms":1796115610000}
   ~~~

5. 核对三场各三路抓包的 SHA-256。每场都要捕获基线代理和固定出口工作流量，记录至少四次被阻止的直连尝试、拒绝续租及子进程停机。三路抓包需覆盖故障和停机，内核丢包为 0。看守网关外的非代理 IP 包、固定出口源地址或目的发生偏离的包、候选出口的工作 IP 包，都必须为 0。

   ~~~sh
   python3 scripts/verify-fixed-egress.py verify "$EVIDENCE" 192.0.2.2 3128
   python3 scripts/verify-fixed-egress.py self-test
   ~~~

抓包脚本依赖 Python 3.11+ 和 tcpdump。验证器的离线自测使用合成抓包。固定出口的实时封堵由外部网关规则承担，舰桥的租约检查负责停机。实机结论依赖外侧实测抓包和对应场次的看守记录。
