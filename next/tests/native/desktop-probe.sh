#!/usr/bin/env bash
# Optional tests against public Cindy sources and supplied official binaries.
# Execute in a new network namespace. Never reuse a CLI home or a named user.
set -euo pipefail
umask 077
base=$(cd "$(dirname "$0")/../.." && pwd)
src="$base/.work/cindy-100"
deps="$base/.work/build-100/linux-deps"
electron=${ELECTRON_OVERRIDE_DIST_PATH:-"$src/node_modules/electron/dist"}
test -x "$electron/electron" && test "$(cat "$electron/version")" = 42.11.16 || {
  echo 'Set ELECTRON_OVERRIDE_DIST_PATH to the verified Linux Electron 42.11.16 distribution.' >&2
  exit 2
}
node_binary=$(realpath "$(command -v node)")
test "$("$node_binary" -p 'process.versions.node')" = "$(cat "$src/.nvmrc")"
test -f "$src/node_modules/vitest/vitest.mjs"
mode=$1
shift
extra=()
test_timeout=60000
runner=()
path=/opt/node/bin:/usr/bin:/bin

use_claude() {
  test -f "$1" && test -x "$1" || exit 2
  local binary=/checkout/apps/claude-code-bin/linux-x64/claude
  extra+=(--ro-bind "$(realpath "$1")" "$binary" --setenv CINDY_TEST_CLAUDE_BINARY "$binary")
}
use_codex() {
  test -f "$1/bin/codex" && test -x "$1/bin/codex" || exit 2
  local package=/checkout/apps/codex-package-bin/linux-x64
  extra+=(--ro-bind "$(realpath "$1")" "$package"
    --setenv CINDY_CODEX_TEST_BINARY "$package/bin/codex"
    --setenv CINDY_TEST_CODEX_BINARY "$package/bin/codex"
    --setenv CODEX_E2E_BINARY "$package/bin/codex")
}

case "$mode" in
  mcp)
    test "$#" = 1
    use_claude "$1"
    runner=(/qa/claude-mcp.cjs)
    extra+=(--ro-bind "$base/tests/native/claude-mcp.cjs" /qa/claude-mcp.cjs
      --ro-bind "$base/packages/plugin-sdk" /qa/workspace
      --setenv CINDY_REVIEW_REAL_WORKSPACE /qa/workspace
      --setenv CINDY_MCP_LIFECYCLE_REAL_CLI 1
      --setenv CINDY_MCP_LIFECYCLE_REPORT_PATH /results/mcp.json)
    files=(src/main/mcp-integrations/__tests__/mcpLifecycle.integration.test.ts
      src/main/reviewer/__tests__/reviewArtifactFingerprint.test.ts
      -t 'fingerprints an explicitly requested real workspace|real Claude Code sends DELETE')
    expected=2 ;;
  aliases)
    test "$#" = 0
    # Two paths to one real directory, confined to this mount namespace.
    extra+=(--tmpfs /private/var/tmp --symlink private/var /var --setenv TMPDIR /var/tmp)
    files=(src/main/cindy-brain/__tests__/ghostApprovalLock.test.ts -t 'symlinked parent path')
    expected=1 ;;
  revoke)
    test "$#" = 0
    # Synthetic providers on loopback. A lost RPC reply must not acknowledge
    # a send or turn an unknown dispatch into an invitation to retry.
    files=(src/main/subscription-accounts/__tests__/runtime.test.ts
      src/main/remote-agent/__tests__/proxyHandleClose.test.ts
      -t 'handles a mixed .* task over loopback|does not acknowledge an interrupted direct handle send|keeps a failed read during .* dispatch unconfirmed')
    expected=12 ;;
  long)
    test "$#" = 0
    files=(src/renderer/__tests__/messageStreamRenderWindowIntegration.test.ts -t 50k)
    expected=1 ;;
  svn)
    test "$#" = 1
    test -x "$1/bin/svn" && test -x "$1/bin/svnadmin" || exit 2
    extra+=(--ro-bind "$(realpath "$1")" /opt/svn --setenv LD_LIBRARY_PATH /opt/svn/lib/x86_64-linux-gnu)
    path=/opt/svn/bin:$path
    files=(src/main/git-review/__tests__/ipc.git-integration.test.ts -t 'reviews SVN BASE edits')
    expected=1 ;;
  codex)
    test "$#" = 1
    use_codex "$1"
    # Native gateway fixtures share CPU with the CLI and the initial cold imports.
    files=(src/main/__tests__/codexLocalSessions.native.test.ts
      src/main/maker-host/__tests__/{codexAuthTokenReaderBoundary,codexContextSwitch.native}.test.ts
      src/main/maker-host/__tests__/{codexDesktopInputRules,codexExecFunctionAdapter,codexXdGateway}.e2e.test.ts
      src/main/maker-host/__tests__/codex{GatewayAuth,ResponsesLifecycle,RouteTransaction,SmartNamespace,TerraProxy}.integration.test.ts
      src/main/maker-host/__tests__/{codexTextOnlyPolicy,subscriptionFastPolicy}.native.test.ts
      src/main/remote-agent/__tests__/{codexHosted,execServerProjection,startupProbe}.e2e.test.ts)
    expected=136 ;;
  claude|binding)
    test "$#" = 2
    use_claude "$1"
    use_codex "$2"
    if [[ $mode == claude ]]; then
      test_timeout=120000
      files=(src/main/remote-agent/__tests__/claudeHosted.e2e.test.ts)
      expected=146
    else
      test_timeout=90000
      files=(src/main/maker-host/__tests__/claudeGrokSessionAffinity.integration.test.ts
        src/main/maker-host/__tests__/history-dir-isolation.native.test.ts
        src/main/remote-agent/__tests__/groupRelayClaudeFork.e2e.test.ts)
      expected=4
    fi ;;
  *) echo 'Use aliases, long, revoke, mcp CLAUDE, svn ROOT, codex PACKAGE, or claude|binding CLAUDE PACKAGE' >&2; exit 2 ;;
esac

mkdir -p "$src"/node_modules/{.vite,.vite-temp} "$src/apps/desktop/node_modules/.vite" "$base/.work/qa"
results=$(mktemp -d "$base/.work/qa/$mode.XXXXXXXX")
printf 'Fixture results: %s\n' "$results"
timeout --kill-after=10 1800 bwrap --die-with-parent --new-session --unshare-all --clearenv \
  --ro-bind /usr /usr --symlink usr/lib /lib --symlink usr/lib64 /lib64 --symlink usr/bin /bin \
  --ro-bind /etc/ld.so.cache /etc/ld.so.cache --ro-bind /etc/hosts /etc/hosts \
  --tmpfs /home/test --tmpfs /tmp --tmpfs /run --tmpfs /qa-work --dev /dev --proc /proc \
  --ro-bind "$node_binary" /opt/node/bin/node --ro-bind "$src" /checkout \
  --tmpfs /checkout/apps --ro-bind "$src/apps/desktop" /checkout/apps/desktop \
  --ro-bind "$src/apps/remote-daemon" /checkout/apps/remote-daemon \
  --ro-bind "$(realpath "$electron")" /opt/electron --setenv ELECTRON_OVERRIDE_DIST_PATH /opt/electron \
  --tmpfs /checkout/node_modules/.vite --tmpfs /checkout/node_modules/.vite-temp \
  --tmpfs /checkout/apps/desktop/node_modules/.vite --bind "$results" /results \
  --ro-bind "$deps/tools/ripgrep" /checkout/apps/ripgrep-bin/linux-x64 \
  --ro-bind "$deps/app.asar.unpacked/native/sqlite-vec/linux-x64/vec0.so" /checkout/apps/desktop/native/sqlite-vec/linux-x64/vec0.so \
  --setenv HOME /home/test --setenv USER test --setenv TMPDIR /tmp --setenv LANG C.UTF-8 --setenv SHELL /bin/bash \
  --setenv PATH "$path" --setenv GIT_TERMINAL_PROMPT 0 --setenv CINDY_SOURCE /checkout \
  --setenv CINDY_TEST_WORKSPACE_ROOT /qa-work --setenv CINDY_VERIFY_POOL_LOOPBACK 1 \
  --setenv NODE_OPTIONS --max-old-space-size=12000 --setenv GOMAXPROCS 6 \
  "${extra[@]}" --chdir /checkout/apps/desktop -- node "${runner[@]}" ../../node_modules/vitest/vitest.mjs run \
  --config vitest.config.ts --maxWorkers=1 --minWorkers=1 --reporter=default --reporter=json \
  --outputFile.json=/results/result.json --testTimeout="$test_timeout" --hookTimeout=60000 "${files[@]}" \
  > "$results/test.log" 2>&1 || { tail -n 16 "$results/test.log" >&2; exit 1; }
"$node_binary" -e '
  const {success, numPassedTests, numFailedTests} = JSON.parse(require("node:fs").readFileSync(process.argv[1]));
  if (!success || numFailedTests || numPassedTests !== Number(process.argv[2])) throw Error("Unexpected probe counts");
' "$results/result.json" "$expected"
grep -E '^\[perf\]|^ Test Files|^      Tests|^   Duration|^MCP lifecycle' "$results/test.log"
