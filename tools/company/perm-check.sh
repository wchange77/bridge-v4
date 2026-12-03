#!/bin/sh
# 舰艇的只读权限自查。私钥、口令和设备令牌均不读取。
set -u
CO_USER=bridge-vessel
ME=
CO=${BRIDGE_VESSEL_ROOT:-/var/lib/bridge-vessel}
GIT=${BRIDGE_VESSEL_GIT_ROOT:-}
STATE=${BRIDGE_VESSEL_STATE:-}
SHARED=${BRIDGE_VESSEL_SHARED_ROOT:-}
APP=
SSH_DIR=
SSHD_CONFIG=/etc/bridge-co/sshd_config
LAN=127.0.0.1/32
HTTP_PORT=8791
SSH_PORT=2222
LAYOUT=0
BAD=0

usage() {
  cat <<'HELP'
perm-check.sh [--root DIR] [--app DIR] [--state DIR] [--git-root DIR] [--shared-root DIR]
  [--ssh-dir DIR] [--sshd-config FILE] [--lan-cidr CIDR] [--http-port PORT] [--ssh-port PORT]
  [--operator USER] [--layout-only [--owner USER]]
perm-check.sh --signing-key FILE OWNER
HELP
}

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

while [ "$#" -gt 0 ]; do
  case "$1" in
    --help|-h) usage; exit 0 ;;
    --layout-only) LAYOUT=1; shift; continue ;;
    --root|--app|--state|--git-root|--shared-root|--ssh-dir|--sshd-config|--lan-cidr|--http-port|--ssh-port|--operator|--owner)
      [ "$#" -ge 2 ] && [ -n "$2" ] || { usage >&2; exit 2; }
      case "$1" in
        --root) CO=$2 ;;
        --app) APP=$2 ;;
        --state) STATE=$2 ;;
        --git-root) GIT=$2 ;;
        --shared-root) SHARED=$2 ;;
        --ssh-dir) SSH_DIR=$2 ;;
        --sshd-config) SSHD_CONFIG=$2 ;;
        --lan-cidr) LAN=$2 ;;
        --http-port) HTTP_PORT=$2 ;;
        --ssh-port) SSH_PORT=$2 ;;
        --operator) ME=$2 ;;
        --owner) CO_USER=$2 ;;
      esac
      shift 2 ;;
    *) usage >&2; exit 2 ;;
  esac
done
APP=${APP:-$CO/bridge}
STATE=${STATE:-$CO/state}
GIT=${GIT:-$CO/git}
SHARED=${SHARED:-$CO/shared}
SSH_DIR=${SSH_DIR:-$CO/.ssh}
for path in "$CO" "$APP" "$STATE" "$GIT" "$SHARED" "$SSH_DIR" "$SSHD_CONFIG"; do
  case "$path" in /*) ;; *) echo "部署路径须是绝对路径" >&2; exit 2 ;; esac
done
client_ip=$(python3 -c '
from ipaddress import ip_network
from sys import argv
try:
    net = ip_network(argv[1])
    if not all(1 <= int(port) <= 65535 for port in argv[2:]):
        raise ValueError
    print(next(iter(net.hosts())))
except (ValueError, StopIteration):
    raise SystemExit(2)
' "$LAN" "$HTTP_PORT" "$SSH_PORT") || { echo "LAN CIDR 或端口无效" >&2; exit 2; }

check_private_file() {
  if [ ! -L "$1" ] && [ -f "$1" ] && [ "$(stat -c '%U %a' -- "$1")" = "$CO_USER 600" ]; then
    ok "$2 是专户的 0600 普通文件"
  else
    bad "$2 须是专户的 0600 普通文件"
  fi
}

check_layout() {
  for d in "$CO" "$STATE" "$GIT" "$SHARED" "$STATE/members"; do
    if [ ! -L "$d" ] && [ -d "$d" ] && [ "$(stat -c '%U:%G %a' -- "$d")" = "$CO_USER:$CO_USER 700" ]; then
      ok "$d 是专户的 0700 目录"
    else
      bad "$d 须是专户的 0700 实目录"
    fi
  done
  check_private_file "$STATE/config.json" config.json
  check_private_file "$STATE/members/members.json" members.json
  check_signing_key "$STATE/clean-manifest.ed25519" "$CO_USER"
}

if [ "$LAYOUT" = 1 ]; then
  check_layout
  exit "$((BAD != 0))"
fi

[ "$(id -u)" = 0 ] || { echo "运行完整检查需要 sudo。只查目录可用 --layout-only"; exit 2; }
id "$CO_USER" >/dev/null 2>&1 || { echo "请先按 README 建立舰艇专户"; exit 2; }

echo "== 1. 账户 =="
groups=$(id -Gn "$CO_USER")
[ "$groups" = "$CO_USER" ] && ok "$CO_USER 只在自己的组里" || bad "$CO_USER 在这些组里：${groups}（应该只有 ${CO_USER}）"
for g in sudo adm docker lxd libvirt sambashare plugdev; do
  [ -n "$g" ] && echo " $groups " | grep -q " $g " && bad "$CO_USER 在组 $g 里"
done
if [ -n "$ME" ]; then
  if id -Gn "$ME" | tr ' ' '\n' | grep -Fxq "$CO_USER"; then
    bad "指定的个人账户属于舰艇组"
  fi
fi
shell=$(getent passwd "$CO_USER" | cut -d: -f7)
[ "$shell" = /bin/sh ] && ok "登录 shell 是 /bin/sh（门卫的 command= 要靠它跑）" || warn "登录 shell 是 ${shell}（门卫要 /bin/sh 或 /bin/bash；nologin 会让 git 连不上）"
pw=$(passwd -S "$CO_USER" 2>/dev/null | awk '{print $2}')
if [ "$pw" = L ]; then ok "密码锁着（只能用钥匙进，而且钥匙只落到门卫）"
elif [ "$pw" = NP ]; then bad "$CO_USER 是空密码：sudo passwd -l $CO_USER"
else bad "$CO_USER 有能用的密码（passwd -S 是 ${pw}）：sudo passwd -l $CO_USER"; fi
sudo -n -l -U "$CO_USER" 2>/dev/null | grep -q "may run" && bad "$CO_USER 有 sudo 规则" || ok "$CO_USER 没有 sudo 规则"
crontab -l -u "$CO_USER" >/dev/null 2>&1 && warn "$CO_USER 有 crontab（不是这套模板建的，看一眼）" || ok "$CO_USER 没有 crontab"

echo "== 2. 公司目录 =="
check_layout
if [ -d "$SSH_DIR" ]; then
  m=$(stat -c '%U %a' -- "$SSH_DIR")
  [ ! -L "$SSH_DIR" ] && [ "$m" = "$CO_USER 700" ] && ok ".ssh $m" || bad ".ssh 须是专户的 0700 实目录"
  ak=$SSH_DIR/authorized_keys
  if [ -f "$ak" ]; then
    check_private_file "$ak" authorized_keys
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
if [ -n "$ME" ]; then
  home_me=$(getent passwd "$ME" | cut -d: -f6)
  [ -z "$home_me" ] || check_dir "$home_me"
fi
for p in /srv/git /srv/private-repos /srv/vault /srv/releases /var/backups; do
  check_dir "$p"
done
check_dir "$(dirname -- "$CO")" traverse
echo "      舰艇根目录中专户可读的下一级目录："
for d in "$CO"/* "$CO"/.[!.]*; do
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
    for d in "$3"/* "$3"/.[!.]*; do
      [ -e "$d" ] || continue
      case "$d" in
        "$4"|"$5"|"$6") ;;
        "$7") [ "$2" = bridge-co ] || ! sudo -n -u "$1" test -r "$d" || exit 1 ;;
        "$8") [ "$2" = sshd-bridge-co ] || ! sudo -n -u "$1" test -r "$d" || exit 1 ;;
        *) if sudo -n -u "$1" test -r "$d"; then exit 1; fi ;;
      esac
    done
    for d in /srv/git /srv/git-priv /srv/vault /var/backups; do
      if sudo -n -u "$1" test -r "$d"; then exit 1; fi
    done
  ' _ "$CO_USER" "$unit" "$CO" "$APP" "$STATE" "$GIT" "$SHARED" "$SSH_DIR" >/dev/null 2>&1; then
    ok "$unit 的沙箱只开放舰艇目录"
  else
    bad "$unit 的沙箱目录超出允许范围或核验失败"
  fi
done

echo "== 5. 监听地址 =="
for port in "$HTTP_PORT" "$SSH_PORT"; do
  if ! sockets=$(ss -ltnH "sport = :$port" 2>/dev/null); then bad ":$port 的监听地址查不了"; continue; fi
  addrs=$(printf '%s\n' "$sockets" | awk 'NF {print $4}')
  if [ -z "$addrs" ]; then warn ":$port 没在听"
  elif printf '%s\n' "$addrs" | python3 -c '
from ipaddress import ip_address, ip_network
from sys import argv, stdin
net = ip_network(argv[1])
try:
    addresses = [ip_address(line.strip().rsplit(":", 1)[0].strip("[]").split("%")[0]) for line in stdin]
except ValueError:
    raise SystemExit(1)
raise SystemExit(not all(not addr.is_unspecified and addr in net for addr in addresses))
' "$LAN"; then
    ok ":$port 的监听地址都在指定 LAN 网段"
  else
    bad ":$port 含通配地址或 LAN 网段外的监听"
  fi
done

echo "== 6. 防火墙：$CO_USER 不许主动往外连 =="
uid=$(id -u "$CO_USER")
if nft --numeric list chain inet bridge_co output 2>/dev/null | grep -Eq "skuid $uid .*ct state new.*reject|ct state new.*skuid $uid .*reject"; then
  ok "nft 拒绝 $CO_USER 主动连接"
else
  bad "nft 缺少 $CO_USER 的主动连接拒绝规则"
fi
echo "== 7. 门卫的 sshd =="
if [ -f "$SSHD_CONFIG" ]; then
  t=$(/usr/sbin/sshd -T -f "$SSHD_CONFIG" -C "user=$CO_USER,host=fixture,addr=$client_ip" 2>&1)
  for kv in "allowusers $CO_USER" "passwordauthentication no" "kbdinteractiveauthentication no" "permitrootlogin no" \
            "permittty no" "disableforwarding yes" "allowtcpforwarding no" "permittunnel no" "permituserrc no" "permituserenvironment no" "port $SSH_PORT"; do
    echo "$t" | grep -qx "$kv" && ok "sshd：$kv" || bad "sshd：不是 $kv"
  done
  echo "$t" | grep '^forcecommand ' | grep -qvx 'forcecommand none' && bad "sshd 设了 ForceCommand（会盖掉门卫的 command=）"
  echo "$t" | grep -q '^subsystem ' && bad "sshd 有 Subsystem（sftp）"
else
  warn "没有指定的 sshd 配置文件"
fi

echo
if [ "$BAD" = 0 ]; then
  echo "没有「不行」的项。"
  exit 0
fi
echo "有 $BAD 项「不行」：照 tools/company/README.md 处理（个人目录的权限先列清单给用户确认再改）。"
exit 1
