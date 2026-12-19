#!/usr/bin/env bash
# Exercise the two Cindy pages that include the shared-task settings.
set -euo pipefail
umask 077
case "${1-}" in
  setup-migration) count=20 ;;
  settings-search) count=80 ;;
  *) echo 'Choose setup-migration or settings-search' >&2; exit 2 ;;
esac
test "$#" = 1
base=$(cd "$(dirname "$0")/../.." && pwd)
src="$base/.work/cindy-100"
runner=apps/desktop/scripts/ui-page/run.mjs
node_bin=$(realpath "$(command -v node)")
test "$("$node_bin" -p 'process.versions.node')" = "$(cat "$src/.nvmrc")"
test -f "$src/node_modules/playwright-core/package.json"
test -x /opt/google/chrome/chrome
mkdir -p "$base/.work/qa"
dir=$(mktemp -d "$base/.work/qa/$1.XXXXXXXX")
echo "Fixture results: $dir"
mkdir "$dir/results"

# The bundled page with inline wallpapers exceeds Chromium's debug pipe limit.
# Keep the original response bytes and assertions. Serve only large assets on
# loopback inside the disposable network namespace. No checkout files change.
python3 -I -B - "$src/$runner" "$dir/run.mjs" <<'PY'
from pathlib import Path
import sys

src, dst = map(Path, sys.argv[1:])
raw = src.read_text(encoding='utf-8')

def edit(old, new):
    global raw
    if raw.count(old) != 1:
        raise ValueError('Review the Cindy UI runner before applying this isolated transport')
    raw = raw.replace(old, new)

edit('http://cindy-ui.test','http://127.0.0.1:48075')
edit('  const routePage = async (context) => {',"""  const large = response => response && response.body && response.body.length > 24 * 1024 * 1024;
  let server;
  const routePage = async (context) => {
    if (!server) {
      const { createServer } = await import('node:http');
      server = createServer((req, res) => {
        const file = req.method === 'GET' && req.headers.host === '127.0.0.1:48075' &&
          (req.url.startsWith('/b/') || req.url.startsWith('/assets/')) && current.bundle &&
          pageResponse(origin + req.url, current.bundle, current.context);
        if (!large(file)) return res.writeHead(404).end();
        res.writeHead(200, { 'content-type': file.contentType, 'cache-control': 'no-store' });
        res.end(file.body);
      });
      await new Promise((resolve, reject) => server.once('error', reject).listen(48075, '127.0.0.1', resolve));
      server.unref();
    }""")
edit('      if (response) return route.fulfill(response);',"""      if (large(response)) return route.continue();
      if (response) return route.fulfill(response);""")
edit("    externalSignal?.removeEventListener('abort', abort);","""    server?.close();
    externalSignal?.removeEventListener('abort', abort);""")
with dst.open('x', encoding='utf-8') as out:
    out.write(raw)
# Standalone esbuild runs outside Vite. Supply the two absent URL variables
# as undefined so that the unconfigured app uses its own empty defaults.
raw = src.with_name('build.mjs').read_text(encoding='utf-8')
marker = "    'import.meta.env.PROD': 'true',"
edit(marker, marker + """
    'import.meta.env.VITE_ENDPOINT_MANIFEST_BASE_URL': 'undefined',
    'import.meta.env.VITE_ENDPOINT_MANIFEST_PEER_BASE_URL': 'undefined',""")
with dst.with_name('build.mjs').open('x', encoding='utf-8') as out:
    out.write(raw)
PY
"$node_bin" --check "$dir/run.mjs"
"$node_bin" --check "$dir/build.mjs"

timeout --kill-after=10 1000 bwrap --die-with-parent --unshare-all --new-session --clearenv \
  --ro-bind /usr /usr --symlink usr/lib /lib --symlink usr/lib64 /lib64 --symlink usr/bin /bin \
  --proc /proc --dev /dev --tmpfs /tmp --tmpfs /run --tmpfs /home/test \
  --ro-bind /etc/ld.so.cache /etc/ld.so.cache --ro-bind /etc/hosts /etc/hosts \
  --ro-bind /etc/fonts /etc/fonts --ro-bind /var/cache/fontconfig /var/cache/fontconfig \
  --ro-bind /opt/google/chrome /opt/google/chrome --ro-bind "$node_bin" /opt/node/bin/node \
  --ro-bind "$src" /checkout --ro-bind "$dir/run.mjs" "/checkout/$runner" \
  --ro-bind "$dir/build.mjs" "/checkout/${runner%/*}/build.mjs" --bind "$dir/results" /results \
  --setenv HOME /home/test --setenv USER test --setenv TMPDIR /tmp --setenv LANG C.UTF-8 \
  --setenv PATH /opt/node/bin:/usr/bin:/bin --setenv GIT_TERMINAL_PROMPT 0 --setenv GIT_OPTIONAL_LOCKS 0 \
  --setenv GIT_CONFIG_COUNT 1 --setenv GIT_CONFIG_KEY_0 lfs.storage --setenv GIT_CONFIG_VALUE_0 /tmp/check-lfs \
  --setenv GOMAXPROCS 3 --setenv CINDY_UI_PROGRESS 1 --setenv NODE_OPTIONS --max-old-space-size=12000 \
  --chdir /checkout -- node apps/desktop/scripts/ui-page/cli.mjs --page "$1" --case all --theme all \
  --engine chromium --browser /opt/google/chrome/chrome --output /results/check \
  > "$dir/test.log" 2>&1 || { code=$?; tail -10 "$dir/test.log" | cut -c1-160; exit "$code"; }

python3 -I -B - "$dir/results/check" "$1" "$count" <<'PY'
from collections import Counter
import json
from pathlib import Path
import sys

summary, = Path(sys.argv[1]).glob('*/summary.json')
page, count = sys.argv[2], int(sys.argv[3])
data = json.loads(summary.read_text(encoding='utf-8'))
cases = data['variants']
assert data['status'] == 'passed' and not data['errors']
assert data['cleanup']['runtimeClosed'] and data['cleanup']['scratchRemoved']
assert len(cases) == len({case['id'] for case in cases}) == count
assert len({case['case'] for case in cases}) == count // 2
assert Counter(case['theme'] for case in cases) == {'light': count // 2, 'dark': count // 2}
assert len({(case['case'], case['theme']) for case in cases}) == count
for case in cases:
    assert case['page'] == page and case['status'] == 'passed' and not case['errors']
    assert len(case['screenshots']) >= 2
    for shot in case['screenshots']:
        target = summary.parent / shot
        assert target.resolve().is_relative_to(summary.parent.resolve()) and target.stat().st_size > 0
assert data['overviews'] and all((summary.parent / Path(path).name).is_file() for path in data['overviews'])
print(page, 'passed', count, 'variants,', len(data['overviews']), 'overviews')
PY
