# 项目笼的出口（模板）：squid，只按白名单放行 CONNECT。配置有错就构建失败——出口起不来，agent 就没有网（fail closed）。
FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends squid && rm -rf /var/lib/apt/lists/*
COPY squid.conf /etc/squid/squid.conf
COPY allowlist.txt /etc/squid/allowlist.txt
COPY git_ssh.txt /etc/squid/git_ssh.txt
RUN squid -k parse -f /etc/squid/squid.conf
CMD ["squid", "-N", "-f", "/etc/squid/squid.conf"]
