#!/bin/sh
# 公司舰桥的权限自查（只看不改：不建、不挪、不删、不改权限）。在 ubuntu 上用 sudo 跑：
#   sudo sh tools/company/perm-check.sh [个人账户名，默认 operator]
# 每行开头：好 = 符合预期；注意 = 看一眼、不一定要改；不行 = 要处理。
# 「不行」里涉及个人目录的，处理前先列清单给用户确认（收紧个人目录的权限可能影响 Samba、个人的服务）。
# 只查元数据（在不在、属主、权限位、能不能进），不读任何文件内容；authorized_keys 只数行、看每行开头是不是 command=。
set -u
CO_USER=bridge-vessel
ME=${1:-operator}
CO=/var/lib/bridge-vessel
GIT=$CO/git
STATE=$CO/state
SHARED=/var/lib/bridge-vessel/shared
APP=$CO/bridge
TS_PORT=8791
SSH_PORT=2222
BAD=0

ok()   { echo "好    $*"; }
warn() { echo "注意  $*"; }
bad()  { echo "不行  $*"; BAD=$((BAD + 1)); }
as_co() { sudo -n -u "$CO_USER" "$@" >/dev/null 2>&1; }

check_signing_key() {
  if [ ! -L "$1" ] && [ -f "$1" ] && [ "$(stat -c '%U %a %s' -- "$1" 2>/dev/null)" = "$2 600 32" ]; then
    ok "清理签名密钥是 $2 的 0600 普通文件（32 字节）"
  else
    bad "清理签名密钥须是 $2 的 0600 普通文件（32 字节，禁止软链）"
  fi
}

if [ "${1:-}" = --signing-key ]; then
  [ "$#" = 3 ] || { echo "用法：perm-check.sh --signing-key FILE OWNER" >&2; exit 2; }
  check_signing_key "$2" "$3"
  exit "$BAD"
fi

[ "$(id -u)" = 0 ] || { echo "要用 sudo 跑（得以 $CO_USER 的身份试读）"; exit 2; }
id "$CO_USER" >/dev/null 2>&1 || { echo "没有账户 ${CO_USER}：先照 README 第 1 步建"; exit 2; }

echo "== 1. 账户 =="
groups=$(id -Gn "$CO_USER")
[ "$groups" = "$CO_USER" ] && ok "$CO_USER 只在自己的组里" || bad "$CO_USER 在这些组里：${groups}（应该只有 ${CO_USER}）"
for g in sudo adm docker lxd libvirt sambashare plugdev "$(id -gn "$ME" 2>/dev/null)"; do
  [ -n "$g" ] && echo " $groups " | grep -q " $g " && bad "$CO_USER 在组 $g 里"
done
for g in $(id -Gn "$ME" 2>/dev/null); do
  [ "$g" = "$CO_USER" ] && bad "$ME 在组 $CO_USER 里（个人账户不该能读公司目录的组权限）"
done
shell=$(getent passwd "$CO_USER" | cut -d: -f7)
[ "$shell" = /bin/sh ] && ok "登录 shell 是 /bin/sh（门卫的 command= 要靠它跑）" || warn "登录 shell 是 ${shell}（门卫要 /bin/sh 或 /bin/bash；nologin 会让 git 连不上）"
pw=$(passwd -S "$CO_USER" 2>/dev/null | awk '{print $2}')
if [ "$pw" = L ]; then ok "密码锁着（只能用钥匙进，而且钥匙只落到门卫）"
elif [ "$pw" = NP ]; then bad "$CO_USER 是空密码：sudo passwd -l $CO_USER"
else bad "$CO_USER 有能用的密码（passwd -S 是 ${pw}）：sudo passwd -l $CO_USER"; fi
sudo -n -l -U "$CO_USER" 2>/dev/null | grep -q "may run" && bad "$CO_USER 有 sudo 规则" || ok "$CO_USER 没有 sudo 规则"
crontab -l -u "$CO_USER" >/dev/null 2>&1 && warn "$CO_USER 有 crontab（不是这套模板建的，看一眼）" || ok "$CO_USER 没有 crontab"

echo "== 2. 公司目录 =="
for d in "$CO" "$GIT" "$STATE" "$SHARED"; do
  if [ -d "$d" ]; then
    m=$(stat -c '%U:%G %a' "$d")
    [ ! -L "$d" ] && [ "$m" = "$CO_USER:$CO_USER 700" ] && ok "$d $m" || bad "$d 应为 $CO_USER:$CO_USER 的 0700 实目录"
  else
    bad "$d 不在"
  fi
done
if [ -d "$CO/.ssh" ]; then
  m=$(stat -c '%U %a' "$CO/.ssh"); [ "$m" = "$CO_USER 700" ] && ok ".ssh $m" || bad "$CO/.ssh 是 ${m}（应该 $CO_USER 700）"
  ak=$CO/.ssh/authorized_keys
  if [ -f "$ak" ]; then
    m=$(stat -c '%U %a' "$ak"); [ "$m" = "$CO_USER 600" ] && ok "authorized_keys $m" || bad "$ak 是 ${m}（应该 $CO_USER 600）"
    n=$(grep -cv '^[[:space:]]*\(#\|$\)' "$ak")
    # 只接受原生门卫，按命令前缀核对，不输出密钥内容。
    literal() { printf '%s' "$1" | sed 's/[][\\.^$*+?(){}|]/\\&/g'; }
    app_rx=$(literal "$APP")
    git_rx=$(literal "$GIT")
    state_rx=$(literal "$STATE")
    rule="^command=\"$app_rx/bin/bridge git-gate serve --member [a-z][a-z0-9_-]{1,31} --key [a-f0-9]{12} --state $state_rx --git-root $git_rx\",no-port-forwarding,no-X11-forwarding,no-agent-forwarding,no-pty (ssh-|ecdsa-|sk-)"
    loose=$(grep -v '^[[:space:]]*\(#\|$\)' "$ak" | grep -Ecv "$rule")
    [ "$loose" = 0 ] && ok "authorized_keys 有 $n 把钥匙，每把都只能落到门卫" || bad "authorized_keys 有 $loose 行的强制命令、目录或转发选项不符合公司配置"
  else
    warn "还没有 authorized_keys（成员页登记了钥匙以后用 bridge git-gate keys 生成）"
  fi
fi
[ -f "$APP/config.json" ] && { m=$(stat -c '%U %a' "$APP/config.json"); [ "$m" = "$CO_USER 600" ] && ok "config.json $m" || warn "config.json 是 ${m}（建议 $CO_USER 600）"; }
check_signing_key "$STATE/clean-manifest.ed25519" "$CO_USER"

echo "== 3. 以 $CO_USER 身份试个人的目录（沙箱外：只靠文件权限挡）=="
check_dir() {   # $1 路径；$2 = traverse 表示「能进（x）是要的，能列（r）要注意」
  [ -e "$1" ] || { echo "      （$1 不在，跳过）"; return; }
  if as_co test -r "$1" && as_co test -x "$1"; then
    if [ "${2:-}" = traverse ]; then warn "$1 $CO_USER 能列出里面的名字（要能进是因为公司目录在它下面；下一级各目录分开看）"
    else bad "$1 $CO_USER 能读（$(stat -c '%U:%G %a' "$1")）"; fi
  elif as_co test -x "$1"; then
    [ "${2:-}" = traverse ] && ok "$1 $CO_USER 只能穿过、列不出" || warn "$1 $CO_USER 能穿过（知道名字就能进下一级）"
  else
    [ "${2:-}" = traverse ] && bad "$1 $CO_USER 进不去：公司目录在它下面，服务会起不来" || ok "$1 $CO_USER 进不去"
  fi
}
home_me=$(getent passwd "$ME" | cut -d: -f6)
for p in "$home_me" "$home_me/.ssh" "$home_me/.config" "$home_me/.cache/kit-status" "$home_me/work" "$home_me/apps" \
         /srv/git /srv/git-priv /srv/vault /srv/releases /var/backups; do
  check_dir "$p"
done
check_dir /var/lib traverse
echo "      /var/lib/bridge-vessel 下一级 $CO_USER 能读的（只列名字）："
for d in /var/lib/bridge-vessel/* /var/lib/bridge-vessel/.[!.]*; do
  [ -e "$d" ] || continue
  as_co test -r "$d" && as_co test -x "$d" && echo "        ${d}（$(stat -c '%U:%G %a' "$d")）"
done
if command -v testparm >/dev/null 2>&1; then
  for p in $(testparm -s 2>/dev/null | awk -F' = ' '/^[[:space:]]*path = /{print $2}'); do check_dir "$p"; done
else
  warn "没有 testparm：Samba 共享的目录没查（手动把 smb.conf 里的 path 逐个试一下）"
fi

echo "== 4. 沙箱（服务里看到的）=="
for unit in bridge-co sshd-bridge-co; do
  pid=$(systemctl show -p MainPID --value "$unit" 2>/dev/null)
  if [ -z "$pid" ] || [ "$pid" = 0 ]; then warn "$unit 没在跑，沙箱没查"; continue; fi
  if nsenter -t "$pid" -m -- sh -c '
    case "$2" in bridge-co) extra=/var/lib/bridge-vessel/shared ;; *) extra= ;; esac
    for d in /var/lib/bridge-vessel/* /var/lib/bridge-vessel/.[!.]*; do
      [ -e "$d" ] || continue
      case "$d" in */bridge|*/git|*/state) ;; */shared) [ -n "$extra" ] || exit 1 ;; */.ssh) [ "$2" = sshd-bridge-co ] || exit 1 ;; *) exit 1 ;; esac
    done
    for d in /srv/git /srv/git-priv /srv/vault /var/backups; do
      if sudo -n -u "$1" test -r "$d"; then exit 1; fi
    done
  ' _ "$CO_USER" "$unit" >/dev/null 2>&1; then
    ok "$unit 的沙箱只开放舰艇目录"
  else
    bad "$unit 的沙箱目录超出允许范围或核验失败"
  fi
done

echo "== 5. 监听地址 =="
for port in "$TS_PORT" "$SSH_PORT"; do
  if ! sockets=$(ss -ltnH "sport = :$port" 2>/dev/null); then bad ":$port 的监听地址查不了"; continue; fi
  addrs=$(printf '%s\n' "$sockets" | awk 'NF {print $4}')
  if [ -z "$addrs" ]; then warn ":$port 没在听"
  elif printf '%s\n' "$addrs" | grep -qEv '^100\.(6[4-9]|[7-9][0-9]|1[01][0-9]|12[0-7])\.[0-9]+\.[0-9]+:[0-9]+$'; then
    bad ":$port 还听在非 Tailscale 地址（$(printf '%s\n' "$addrs" | tr '\n' ' ')）"
  else
    ok ":$port 只听 Tailscale 地址（$(printf '%s\n' "$addrs" | tr '\n' ' ')）"
  fi
done
addrs=$(ss -ltnH "sport = :8790" 2>/dev/null | awk '{print $4}' | tr '\n' ' ')
[ -n "$addrs" ] && warn "个人舰桥 :8790 听在 ${addrs}：员工到不到得了它全靠 Tailscale ACL（tag:staff 不给 8790）和个人舰桥 allow_extra 别放整段 100.64.0.0/10"

echo "== 6. 防火墙：$CO_USER 不许主动往外连 =="
if nft list chain inet bridge_co output 2>/dev/null | grep -Eq "skuid \"$CO_USER\".*ct state new.*reject|ct state new.*skuid \"$CO_USER\".*reject"; then
  ok "nft 拒绝 $CO_USER 主动连接"
else
  bad "nft 缺少 $CO_USER 的主动连接拒绝规则"
fi
for target in 127.0.0.1:8790 127.0.0.1:22 127.0.0.1:445; do
  host=${target%:*}; port=${target#*:}
  if as_co timeout 4 bash -c 'exec 3<>"/dev/tcp/$1/$2"' _ "$host" "$port"; then
    bad "$CO_USER 连得上 $target"
  else ok "$CO_USER 连不上 $target"; fi
done

echo "== 7. 门卫的 sshd =="
if [ -f /etc/bridge-co/sshd_config ]; then
  t=$(/usr/sbin/sshd -T -f /etc/bridge-co/sshd_config -C user=$CO_USER,host=x,addr=100.64.0.1 2>&1)
  for kv in "allowusers $CO_USER" "passwordauthentication no" "kbdinteractiveauthentication no" "permitrootlogin no" \
            "permittty no" "disableforwarding yes" "allowtcpforwarding no" "permittunnel no" "permituserrc no" "permituserenvironment no" "port $SSH_PORT"; do
    echo "$t" | grep -qx "$kv" && ok "sshd：$kv" || bad "sshd：不是 $kv"
  done
  echo "$t" | grep '^forcecommand ' | grep -qvx 'forcecommand none' && bad "sshd 设了 ForceCommand（会盖掉门卫的 command=）"
  echo "$t" | grep -q '^subsystem ' && bad "sshd 有 Subsystem（sftp）"
else
  warn "没有 /etc/bridge-co/sshd_config"
fi

echo
if [ "$BAD" = 0 ]; then
  echo "没有「不行」的项。"
  exit 0
fi
echo "有 $BAD 项「不行」：照 tools/company/README.md 处理（个人目录的权限先列清单给用户确认再改）。"
exit 1
