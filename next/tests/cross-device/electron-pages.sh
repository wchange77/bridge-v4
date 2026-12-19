#!/usr/bin/env bash
# Run registered Cindy fixtures in an isolated Ubuntu display. The real profile and network are not mounted.
set -euo pipefail
umask 077
base=$(cd "$(dirname "$0")/../.." && pwd)
src="$base/.work/cindy-100"
runner=apps/desktop/scripts/ui-page
node_bin=$(realpath "$(command -v node)")
test "$("$node_bin" -p 'process.versions.node')" = "$(cat "$src/.nvmrc")"
expected=$(sed -n "s/^const expectedTree = '\\([0-9a-f]*\\)';$/\\1/p" "$base/cindy/prepare.mjs")
export GIT_OPTIONAL_LOCKS=0
check_source() {
  [[ "$expected" =~ ^[0-9a-f]{40}$ ]]
  git -C "$src" cat-file -e "$expected^{tree}"
  git -C "$src" diff --quiet --cached "$expected" --
  git -C "$src" diff --quiet --
  test -z "$(git -C "$src" ls-files --others --exclude-standard)"
}
check_source
test "$#" -gt 0 || { echo 'Pass --plan, --plan-all or one or more page names' >&2; exit 2; }
if [[ "$1" == --batch ]]; then
  test "$#" = 3
  names=$(python3 -I -B "$base/tests/electron_summary.py" "$2" --batch "$3" --tree "$expected")
  read -r -a pages <<< "$names"
  set -- "${pages[@]}"
fi
mkdir -p "$base/.work/qa"
dir=$(mktemp -d "$base/.work/qa/electron.XXXXXXXX")
echo "Fixture results: $dir"
mkdir "$dir/results" "$dir/overlay"
if [[ "$1" == --plan || "$1" == --plan-all ]]; then
  test "$#" = 1
  if [[ "$1" == --plan ]]; then
    previous=136e47c58d7498b64785adce7ecad5429d29f706
    (
      if ! git -C "$src" cat-file -e "$previous^{tree}" 2>/dev/null; then
        old="$base/.work/baselines/cindy-100"
        test -d "$old/.git" || { echo 'Prepare the 1.0.0 desktop tree for comparison' >&2; exit 1; }
        prior_objects=$(git -C "$old" rev-parse --path-format=absolute --git-path objects)
        export GIT_ALTERNATE_OBJECT_DIRECTORIES="$prior_objects${GIT_ALTERNATE_OBJECT_DIRECTORIES:+:$GIT_ALTERNATE_OBJECT_DIRECTORIES}"
      fi
      git -C "$src" cat-file -e "$previous^{tree}"
      git -C "$src" diff --no-renames --name-only -z "$previous" "$expected" > "$dir/changes"
    )
  fi
  args=(node "$runner/cli.mjs" --changed --case all --theme all)
  runtime=()
else
  test -x "$ELECTRON_OVERRIDE_DIST_PATH/electron"
  runtime=(--ro-bind "$ELECTRON_OVERRIDE_DIST_PATH" /opt/electron --setenv ELECTRON_OVERRIDE_DIST_PATH /fixture)
  # Xvfb starts its pointer at screen center. A late enter event can replace
  # the capture fixture's initial point with the center of the first window.
  # Move it only on the disposable X server, before starting that batch.
  pointer=()
  for page in "$@"; do
    if [[ "$page" == region-capture ]]; then
      pointer=(bash -ec 'xdotool mousemove 0 0; exec "$@"' --)
      break
    fi
  done
  args=(dbus-run-session -- xvfb-run -a -e /results/xvfb.log -f /tmp/cindy-test.auth
        -s "-screen 0 2400x1600x24 -nolisten tcp -extension GLX -noreset"
        "${pointer[@]}" node "$runner/cli.mjs" --page "$1" --case all --theme all --timeout 26000 --output /results/check)
fi

# Only change disposable copies of the runner, never production code or assertions.
python3 -I -B - "$src/$runner" "$dir" "$expected" "$@" <<'PY'
from pathlib import Path
import json, re, sys

src, dest = map(Path, sys.argv[1:3])
def patch(file, pairs):
    raw = (src/file).read_text(encoding='utf-8')
    for old, new in pairs:
        if raw.count(old) != 1:
            raise ValueError('Review the pinned Cindy runner before updating the fixture')
        raw = raw.replace(old, new)
    (dest/'overlay'/file).write_text(raw, encoding='utf-8')

tree, *pages = sys.argv[3:]
if pages in (['--plan'], ['--plan-all']):
    changed = 'const { base, files } = changedFiles(options.changed);'
    selector = 'const coverage = await coverageFor(pages, files);'
    if pages == ['--plan-all']:
        # Build variants from every registered page using Cindy's own cases,
        # themes and viewport rules. The actual renderer and assertions stay intact.
        changes = [(changed, "const base='all',files=[];"),
                   (selector, "const coverage={selected:Object.keys(pages).sort(),covered:{},replacedOnly:{},uncovered:[]};")]
    else:
        paths = (dest/'changes').read_bytes().decode().rstrip('\0').split('\0')
        if not all(path and '..' not in Path(path).parts and not Path(path).is_absolute() for path in paths):
            raise ValueError('Expected a non-empty list of relative changes')
        changes = [(changed, "const base='1.0.0',files=" + json.dumps(paths) + ".map(name => path.join(root, name));"),
                   ('if (!plan.pages.length) {', 'if (!plan.pages.length) {\n' +
                    "      await writeFile('/results/plan.json', JSON.stringify({ tree: '" + tree +
                    "', coverage: plan.coverage, variants: [] }));")]
    patch('cli.mjs', changes + [
        ("  const { runPlan } = await import('./run.mjs');",
         """  await writeFile('/results/plan.json', JSON.stringify({ tree: '""" + tree + """', coverage: plan.coverage,
      variants: plan.pages.flatMap(item => item.variants.map(({ id }) => ({ page: item.definition.name, id }))),
    }, null, 2));
  return;""")])
else:
    if len(set(pages)) != len(pages) or any(not re.fullmatch('[a-z0-9-]+', name) for name in pages):
        raise ValueError('Expected distinct page names')
    before = '  for (const item of plan.pages)\n    item.variants = variantsFor('
    patch('cli.mjs', [(before, "  plan.label='scoped';\n  plan.pages=" + json.dumps(pages) +
                       ".map(name=>({definition:pages[name]}));\n" + before)])
origin = ('http://cindy-ui.test', 'http://127.0.0.1')
# A fixture may capture the same step twice or reuse the runner's "initial".
# Reserve the filename before awaiting the screenshot, preserving both images.
capture = '      const capture = async (name, captureOptions = {}, { audit = true, failure = false } = {}) => {'
patch('run.mjs', [origin, ("scale: 'css',", "scale: 'device',"), (capture,
    '      const capturedNames = new Set();\n' + capture + """
        if (!/^[a-zA-Z0-9_.-]+$/.test(name)) throw new Error('Unsafe capture name');
        const step = name;
        let ordinal = 1;
        while (capturedNames.has(name)) name = step + '-' + (++ordinal);
        capturedNames.add(name);""")])
patch('electron.cjs', [origin, ('show: preview,', 'show: true,')])
marker = "    'import.meta.env.PROD': 'true',"
patch('build.mjs', [(marker, marker + """
    'import.meta.env.VITE_ENDPOINT_MANIFEST_BASE_URL': 'undefined',
    'import.meta.env.VITE_ENDPOINT_MANIFEST_PEER_BASE_URL': 'undefined',""")])
PY

# Playwright starts Electron with a filtered environment. Restore only the private X server's auth.
install -m 700 /dev/stdin "$dir/electron" <<'EOF'
#!/usr/bin/env bash
set -eu
export HOME=/home/test XAUTHORITY=/tmp/cindy-test.auth
xdpyinfo >/dev/null 2>>/results/display.log
exec /opt/electron/electron "$@"
EOF
printf 'test:x:%s:%s:Fixture:/home/test:/bin/bash\n' "$(id -u)" "$(id -g)" > "$dir/passwd"
printf 'test:x:%s:\n' "$(id -g)" > "$dir/group"
mounts=()
for f in cli.mjs run.mjs build.mjs electron.cjs; do
  mounts+=(--ro-bind "$dir/overlay/$f" "/checkout/$runner/$f")
done
bwrap --die-with-parent --unshare-all --new-session --clearenv \
  --ro-bind /usr /usr --symlink usr/lib /lib --symlink usr/lib64 /lib64 --symlink usr/bin /bin \
  --proc /proc --dev /dev --tmpfs /tmp --tmpfs /run --tmpfs /home/test \
  --ro-bind /etc/ld.so.cache /etc/ld.so.cache --ro-bind /etc/hosts /etc/hosts \
  --ro-bind /etc/fonts /etc/fonts --ro-bind /var/cache/fontconfig /var/cache/fontconfig \
  --ro-bind "$dir/passwd" /etc/passwd --ro-bind "$dir/group" /etc/group \
  --ro-bind "$(realpath "$(command -v awk)")" /opt/node/bin/awk \
  --ro-bind "$src" /checkout --ro-bind "$node_bin" /opt/node/bin/node --bind "$dir/results" /results \
  --ro-bind "$dir/electron" /fixture/electron "${mounts[@]}" "${runtime[@]}" \
  --setenv HOME /home/test --setenv USER test --setenv TMPDIR /tmp --setenv LANG C.UTF-8 \
  --setenv PATH /opt/node/bin:/usr/bin:/bin --setenv GIT_TERMINAL_PROMPT 0 --setenv GIT_OPTIONAL_LOCKS 0 \
  --setenv GIT_CONFIG_COUNT 1 --setenv GIT_CONFIG_KEY_0 lfs.storage --setenv GIT_CONFIG_VALUE_0 /tmp/fixture-lfs \
  --setenv GOMAXPROCS 3 --setenv LIBGL_ALWAYS_SOFTWARE 1 --setenv NODE_OPTIONS --max-old-space-size=12000 \
  --chdir /checkout -- bash -ec 'mkdir -p /tmp/.X11-unix; touch /tmp/cindy-test.auth; exec "$@"' -- "${args[@]}" \
  > "$dir/test.log" 2>&1 || { code=$?; tail -10 "$dir/test.log" | cut -c1-140; exit "$code"; }
check_source
if [[ "$1" == --plan || "$1" == --plan-all ]]; then
  test -s "$dir/results/plan.json"
else
  reports=("$dir"/results/check/*/summary.json)
  test "${#reports[@]}" = 1 && test -s "${reports[0]}" || exit 1
  printf '%s\n' "$expected" > "${reports[0]%/*}/source-tree.txt"
fi
