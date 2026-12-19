#!/usr/bin/env bash
# Run the packaged client and a real Rust server with no access to service state
# or external networks. Only the public fixture scripts are mounted.
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
node=$(realpath "$(command -v node)")
version=$("$node" -p 'require(process.argv[1]).agents' "$root/cindy/version.json")
bridge=$(realpath "${1:?supply an isolated build of the Rust bridge binary}")
shift
suite="${CRUSH_QA_SUITE:-vessel}"
case "$suite" in
  vessel|messages|mobile|control|workflow) ;;
  *) echo "Unknown test suite" >&2; exit 2 ;;
esac
bundle="${CRUSH_VESSEL_BUNDLE:-$root/out/${suite/mobile/messages}-$version}"
test -x "$bridge"
test -f "$bundle/vessel.cjs"
(cd "$bundle" && sha256sum -c --quiet SHA256SUMS)
args=()
for file in "$root"/tests/cross-device/vessel*.cjs; do
  args+=(--ro-bind "$file" "/qa/tests/cross-device/$(basename "$file")")
done
if [[ $suite == workflow ]];then
  test -f "$bundle/services/workflow/lead.cjs"
  for file in "$root"/tests/cross-device/workflow*.cjs; do
    args+=(--ro-bind "$file" "/qa/tests/cross-device/$(basename "$file")")
  done
fi
if [[ $suite == control ]];then
  test -f "$bundle/services/control/station.cjs"
  for file in "$root"/tests/cross-device/control*.cjs; do
    args+=(--ro-bind "$file" "/qa/tests/cross-device/$(basename "$file")")
  done
fi
if [[ $suite == messages || $suite == mobile ]];then
  test -f "$bundle/services/messages/gateway.cjs"
  for file in "$root"/tests/cross-device/message*.cjs; do
    args+=(--ro-bind "$file" "/qa/tests/cross-device/$(basename "$file")")
  done
fi
if [[ $suite == mobile ]];then
  mkdir -p "$root/.work/qa"
  results=$(mktemp -d "$root/.work/qa/phone.XXXXXXXX")
  echo "Fixture results: $results"
  args+=(--ro-bind "$root/tests/cross-device/mobile.integration.cjs" /qa/tests/cross-device/mobile.integration.cjs
    --ro-bind "$root/.work/cindy-100/node_modules/playwright-core" /qa/node_modules/playwright-core
    --ro-bind /opt/google/chrome /opt/google/chrome --bind "$results" /screens)
fi
timeout -s TERM -k 8 300 bwrap --unshare-all --die-with-parent --new-session --clearenv \
  --ro-bind /usr /usr --ro-bind /etc /etc --symlink usr/bin /bin --symlink usr/lib /lib --symlink usr/lib64 /lib64 \
  --proc /proc --dev /dev --tmpfs /home/test --tmpfs /tmp --tmpfs /run \
  --ro-bind "$node" /opt/node/bin/node --ro-bind "$bridge" /opt/bridge --ro-bind "$bundle" /bundle \
  --ro-bind "$root/tests/fixture.cjs" /qa/tests/fixture.cjs \
  --ro-bind "$root/tests/native/driver-fixtures.cjs" /qa/tests/native/driver-fixtures.cjs \
  --ro-bind "$root/cindy/version.json" /qa/cindy/version.json "${args[@]}" \
  --setenv LANG C.UTF-8 --setenv HOME /home/test --setenv PATH /opt/node/bin:/usr/bin:/bin --setenv TMPDIR /tmp \
  --setenv CRUSH_ISOLATED_VESSEL 1 --chdir /home/test -- /opt/node/bin/node --test "$@" "/qa/tests/cross-device/$suite.integration.cjs"
