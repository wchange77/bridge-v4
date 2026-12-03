# 项目笼的 agent 镜像（模板）：只装跑 agent 要的东西；不带任何钥匙、登录、主机配置。
FROM node:22-bookworm-slim
ARG CLAUDE_CODE_VERSION
RUN test -n "$CLAUDE_CODE_VERSION" || (echo "要指定 CLAUDE_CODE_VERSION（公司验过的版本）" >&2 && exit 1)
RUN apt-get update \
 && apt-get install -y --no-install-recommends git openssh-client netcat-openbsd curl ca-certificates \
 && rm -rf /var/lib/apt/lists/*
RUN npm install -g "@anthropic-ai/claude-code@${CLAUDE_CODE_VERSION}"
RUN useradd -m -s /bin/bash agent && mkdir -p /home/agent/.cage /home/agent/.claude && chown -R agent:agent /home/agent
COPY cage-check.sh /usr/local/bin/cage-check
COPY ssh_config /etc/ssh/ssh_config.d/cage.conf
RUN chmod 755 /usr/local/bin/cage-check && chmod 644 /etc/ssh/ssh_config.d/cage.conf
USER agent
WORKDIR /workspace
# 先过开机检查，过了才起 agent；没过就退出（不联网、不起 agent）
CMD ["sh", "-c", "cage-check && exec claude"]
