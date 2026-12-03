#!/usr/bin/env bash
set -euo pipefail

case "$(uname -s)" in
  Linux|Darwin) ;;
  *) printf '%s\n' 'Use build-release.ps1 on Windows.' >&2; exit 2 ;;
esac
if ! command -v node >/dev/null 2>&1; then
  printf '%s\n' 'Release launcher could not find node. Install the project Node version and add it to PATH.' >&2
  exit 127
fi

scripts="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
exec node "$scripts/release-artifacts.mjs" "$@"
