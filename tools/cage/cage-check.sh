#!/bin/sh
# 项目笼的开机检查（模板）：任何一条不对就退出，不往下起 agent。只看，不改任何东西。
set -u
fail() { echo "笼检查没过：$1" >&2; exit 1; }

# 1. 不经出口直连外网，必须不通（agent 只在 internal 网络里）
curl -s -o /dev/null --noproxy '*' -m 5 https://example.com && fail "不经出口居然能直连外网"
# 2. 经出口去白名单外的地址，必须被拒
curl -s -o /dev/null -m 10 https://example.com && fail "出口放行了白名单外的地址"

# 3. 主机的东西没带进来：ssh-agent、钥匙、云账号、docker、git 凭证助手
if [ -n "${SSH_AUTH_SOCK:-}" ] && ssh-add -l >/dev/null 2>&1; then fail "笼里能用主机的 ssh-agent"; fi
for p in "$HOME/.ssh/id_rsa" "$HOME/.ssh/id_ecdsa" "$HOME/.ssh/id_ed25519" "$HOME/.aws" "$HOME/.config/gcloud" "$HOME/.azure" \
         "$HOME/.docker/config.json" "$HOME/.git-credentials" /var/run/docker.sock; do
  [ -e "$p" ] && fail "笼里不该有 $p"
done
[ -n "$(git config --get-all credential.helper 2>/dev/null)" ] && fail "git 配了凭证助手（多半是从主机带进来的）"

# 4. 公司策略在、只读
[ -r /etc/claude-code/managed-settings.json ] || fail "没有公司策略 /etc/claude-code/managed-settings.json"
[ -w /etc/claude-code/managed-settings.json ] && fail "公司策略在笼里能改"

# 5. 模型 API 经出口要能通；不通只提醒（不会改走直连，只是 agent 先用不了）
curl -s -o /dev/null -m 10 https://api.anthropic.com || echo "提醒：经出口到模型 API 不通，agent 先用不了（不会改走直连）" >&2

echo "笼检查通过"
