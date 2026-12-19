#!/usr/bin/env bash
# Linux integration check. No login home, session bus, credentials or host network.
set -euo pipefail
base=$(cd "$(dirname "$0")/../.." && pwd)
node_binary=$(realpath "$(command -v node)")
version=$("$node_binary" -p 'require(process.argv[1]).agents' "$base/cindy/version.json")
bundle="$base/out/runtime-$version"
test -f "$bundle/runtime.cjs"
source_name=$1
case "$source_name" in
  codex|claude)
    test "$#" = 2 && test -f "$2" && test -x "$2" || exit 2
    vendor=(--ro-bind "$(realpath "$2")" "/vendor/$source_name")
    ;;
  zcode)
    test "$#" = 3 && test -f "$2" && test -f "$3" || exit 2
    vendor=(--ro-bind "$(realpath "$2")" /vendor/zcode.cjs
      --ro-bind "$(realpath "$3")" /vendor/provider/zcode-builtin.json)
    ;;
  *) echo 'Use codex BINARY, claude BINARY, or zcode CLI_CJS BUILTIN_PROVIDER_JSON' >&2; exit 2 ;;
esac
timeout -s TERM -k 5 110 bwrap --die-with-parent --new-session --unshare-all --clearenv \
  --ro-bind /usr /usr --ro-bind /etc /etc --symlink usr/lib /lib --symlink usr/lib64 /lib64 --symlink usr/bin /bin \
  --tmpfs /home/test --proc /proc --dev /dev --tmpfs /tmp --tmpfs /run \
  --ro-bind "$node_binary" /opt/node/bin/node --ro-bind "$bundle" /bundle \
  --ro-bind "$base/cindy/version.json" /qa/cindy/version.json \
  --ro-bind "$base/tests/fixture.cjs" /qa/tests/fixture.cjs \
  --ro-bind "$base/tests/native/driver-fixtures.cjs" /qa/tests/native/driver-fixtures.cjs \
  --ro-bind "$base/tests/native/offline-cli.cjs" /qa/tests/native/offline-cli.cjs \
  --setenv PATH /home/test/.local/bin:/opt/node/bin:/usr/bin:/bin --setenv HOME /home/test \
  --setenv USER test --setenv SHELL /bin/bash --setenv LANG C.UTF-8 --setenv TMPDIR /tmp \
  --chdir /home/test "${vendor[@]}" -- /opt/node/bin/node /qa/tests/native/offline-cli.cjs "$source_name"
