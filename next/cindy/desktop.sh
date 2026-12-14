#!/usr/bin/env bash
# Run from a dedicated development profile. The parent Bridge repository stays separate.
set -euo pipefail
cd "$(dirname "$0")/../.work/cindy"
export VITE_BRIDGE_PERSONAL=1
export VITE_CINDY_AUTH_REGION=global CINDY_AUTH_REGION=global
export XDT_ISOLATED=1 XDT_ISOLATED_NAME=BridgePersonal
export XDT_USER_DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/bridge-vessel-personal"
mkdir -p -m 700 "$XDT_USER_DATA_DIR"
if [[ ! -f BRIDGE_PERSONAL.md ]] || [[ "$(git rev-parse HEAD)" != 3e89db93f0de7f7400e54e945eeb07fbd4836e9a ]]; then
  echo "Expected the prepared personal checkout" >&2
  exit 1
fi
exec pnpm dev:desktop
