#!/bin/sh
# 舰桥接入（@BRIDGE@）：下载安装脚本，再接着做。只有登录账号时要人动手。
B='@BRIDGE@'; C='@CODE@'
K="${HOME:?}/.cache/agentdock-self-kit"
mkdir -p "$K" || exit 1
if command -v curl >/dev/null 2>&1; then curl -fsS --noproxy '*' --connect-timeout 8 -o "$K/node_install.sh" "$B/v1/nodes/kit/node_install.sh"
else wget -q --no-proxy -T 30 -O "$K/node_install.sh" "$B/v1/nodes/kit/node_install.sh"; fi || { echo "连不上舰桥 ${B}：这台和舰桥要在同一个局域网（或者都在 Tailscale 里）"; exit 1; }
set -- --setup --bridge "$B"
if [ -n "$C" ]; then set -- "$@" --code "$C"; fi
if (exec </dev/tty) 2>/dev/null; then exec sh "$K/node_install.sh" "$@" </dev/tty; fi
exec sh "$K/node_install.sh" "$@"
