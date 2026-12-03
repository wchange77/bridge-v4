#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'EOF'
Usage: install-vessel.sh --state DIR --lan-ip IP [--port PORT] [--owner ID]
                         [--vessel-url ORIGIN]
                         [--local-llm-url URL --local-llm-model MODEL]

The state directory's parent must exist. Git and shared files use sibling
directories unless BRIDGE_VESSEL_GIT_ROOT and BRIDGE_VESSEL_SHARED_ROOT are set.
Set --vessel-url or BRIDGE_VESSEL_URL to your HTTPS origin for desktop clients.
Set BRIDGE_BIN to use a bridge binary outside the release bundle.
EOF
}

die() { printf '%s\n' "$*" >&2; exit 2; }

state=
lan_ip=${BRIDGE_LAN_IP:-}
port=${BRIDGE_PORT:-8791}
owner=
vessel_url=
model_url=${VESSEL_LOCAL_LLM_URL:-}
model=${VESSEL_LOCAL_LLM_MODEL:-}
while (($#)); do
  case "$1" in
    -h|--help) usage; exit 0 ;;
    --state|--lan-ip|--port|--owner|--vessel-url|--local-llm-url|--local-llm-model)
      [[ -n ${2:-} && $2 != --* ]] || die "$1 requires a value"
      case "$1" in
        --state) state=$2 ;;
        --lan-ip) lan_ip=$2 ;;
        --port) port=$2 ;;
        --owner) owner=$2 ;;
        --vessel-url) vessel_url=$2 ;;
        --local-llm-url) model_url=$2 ;;
        --local-llm-model) model=$2 ;;
      esac
      shift 2 ;;
    *) die "Unknown argument: $1" ;;
  esac
done

[[ -n $state && -n $lan_ip ]] || die 'Specify --state DIR and --lan-ip IP (or BRIDGE_LAN_IP).'
[[ $port =~ ^[0-9]{1,5}$ ]] && ((10#$port >= 1 && 10#$port <= 65535)) || die 'Port must be 1–65535.'
port=$((10#$port))

while [[ $state == */ && $state != / ]]; do state=${state%/}; done
leaf=${state##*/}
[[ -n $leaf && $leaf != . && $leaf != .. ]] || die 'Specify a named state directory.'
parent=$(cd -- "$(dirname -- "$state")" && pwd -P) || die 'The state directory parent must exist.'
state="${parent%/}/$leaf"

bind="$lan_ip:$port"
if [[ $lan_ip == *:* && $lan_ip != \[*\] ]]; then bind="[$lan_ip]:$port"; fi
set -- --state "$state" --bind "$bind" \
  --git-root "${BRIDGE_VESSEL_GIT_ROOT:-$state-git}" \
  --shared-root "${BRIDGE_VESSEL_SHARED_ROOT:-$state-shared}"
if [[ -n $owner ]]; then set -- "$@" --owner "$owner"; fi
if [[ -n $vessel_url ]]; then set -- "$@" --vessel-url "$vessel_url"; fi
if [[ -n $model_url || -n $model ]]; then
  [[ -n $model_url && -n $model ]] || die 'Set both the local LLM URL and model.'
  set -- "$@" --local-llm-url "$model_url" --local-llm-model "$model"
fi
unset VESSEL_LOCAL_LLM_URL VESSEL_LOCAL_LLM_MODEL

bundle=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
bridge=${BRIDGE_BIN:-$bundle/bridge}
if [[ $bridge != /* ]]; then bridge="$PWD/$bridge"; fi
[[ -f $bridge && -x $bridge ]] || die 'Cannot execute bridge. Use the release bundle or set BRIDGE_BIN.'

umask 077
exec "$bridge" ops init-vessel "$@"
