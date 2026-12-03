# syntax=docker/dockerfile:1
FROM rust:1.97-bookworm AS build
WORKDIR /src
COPY rust/Cargo.toml rust/Cargo.lock rust/
COPY rust/kernel/ rust/kernel/
COPY rust/vessel-intel/ rust/vessel-intel/
RUN cargo build --locked --release --manifest-path rust/Cargo.toml --bin bridge --bin vessel-intel

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install --yes --no-install-recommends jq \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 10001 vessel \
    && useradd --uid 10001 --gid vessel --no-create-home --shell /usr/sbin/nologin vessel \
    && install -d -m 0700 -o vessel -g vessel /var/lib/bridge-vessel /var/lib/bridge-vessel/state

WORKDIR /opt/bridge-vessel
COPY --from=build /src/rust/target/release/bridge /src/rust/target/release/vessel-intel ./
COPY --from=build /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/
COPY static/ static/
COPY LICENSE THIRD_PARTY_NOTICES.md ./
COPY --chmod=0755 tools/install-vessel.sh ./install-vessel.sh
COPY --chmod=0755 <<'SH' /usr/local/bin/start-vessel
#!/usr/bin/env bash
set -euo pipefail
umask 077
state=$BRIDGE_VESSEL_STATE
config=$state/config.json

lan_host=${BRIDGE_LAN_IP:?Set BRIDGE_LAN_IP to the host LAN address.}
if [[ $lan_host == *:* && $lan_host != \[*\] ]]; then lan_host="[$lan_host]"; fi
export BRIDGE_VESSEL_URL="${BRIDGE_VESSEL_URL:-http://$lan_host:${BRIDGE_PORT:-8791}}"
read -r container_ip _ < <(getent ahostsv4 "$(hostname)") || {
  echo 'Could not resolve the Vessel container IPv4 address.' >&2
  exit 1
}

if [[ ! -e $config && ! -L $config ]]; then
  : "${BRIDGE_VESSEL_OWNER:?Set BRIDGE_VESSEL_OWNER before the first start.}"
  : "${BRIDGE_VESSEL_OWNER_PASSWORD:?Set BRIDGE_VESSEL_OWNER_PASSWORD before the first start.}"
  ./install-vessel.sh --state "$state" --lan-ip "$container_ip" --port 8791
fi
unset BRIDGE_VESSEL_OWNER_PASSWORD

uid=$(id -u)
if [[ ! -d $state || -L $state || $(stat -c '%a:%u' -- "$state") != "700:$uid" ||
      ! -f $config || -L $config || $(stat -c '%a:%u' -- "$config") != "600:$uid" ]]; then
  echo 'Vessel requires an owned state directory (0700) and regular config.json (0600).' >&2
  exit 1
fi
# Container recreation can change the listen address. Keep the origin and keys.
stored_bind=$(jq -er '.bind | strings' "$config")
if [[ $stored_bind != "$container_ip" ]]; then
  next=$(mktemp "$state/.config.json.XXXXXX")
  trap 'rm -f -- "$next"' EXIT
  jq --arg bind "$container_ip" '.bind = $bind' "$config" > "$next"
  mv -f -- "$next" "$config"
  trap - EXIT
fi
exec ./bridge --app "$PWD" --profile vessel --state "$state"
SH
# Dockerfile heredocs retain CRLF from a Windows checkout.
RUN sed -i 's/\r$//' /usr/local/bin/start-vessel

ENV BRIDGE_VESSEL_STATE=/var/lib/bridge-vessel/state \
    BRIDGE_VESSEL_GIT_ROOT=/var/lib/bridge-vessel/git \
    BRIDGE_VESSEL_SHARED_ROOT=/var/lib/bridge-vessel/shared \
    HOME=/var/lib/bridge-vessel
VOLUME ["/var/lib/bridge-vessel"]
EXPOSE 8791
USER vessel
ENTRYPOINT ["/usr/local/bin/start-vessel"]
