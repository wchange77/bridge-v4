#!/bin/bash
# Launch only a local unsigned QA build in a separate network, PID and IPC namespace.
# No desktop, profile, runtime directory or source history from the login session is mounted.
set -euo pipefail
HERE=$(cd "$(dirname "$0")/.." && pwd)
C="$HERE/.work/cindy-100"
node_bin=$(realpath "$(command -v node)")
test -f "$HERE/.work/build-100/linux-shell/resources/app.asar"
test -d "$C/node_modules/playwright-core"
mkdir -p "$HERE/.work/qa"
dir=$(mktemp -d "$HERE/.work/qa/desktop.XXXXXXXX")
echo "Fixture results: $dir"
mkdir -p "$dir/results"
if [[ $# != 1 || ! "$1" =~ ^(native|pending|pi|idle|resident|vessel|control|control-pair|control-direct|workflow|messages|archive|changed|no-schema|mismatch|logout|logout-zero|switch|review|draft|restart|busy|features|settings|settings-context|settings-plugins|plugins|management|catalog|upgrade|upgrade-0511|upgrade-065|upgrade-070|upgrade-075|upgrade-080|upgrade-085|upgrade-090|upgrade-095|upgrade-099|rollback-0510|rollback-095|rollback-099|rollback-102|upgrade-active|baseline)$ ]]; then
  echo 'Choose native, pending, pi, idle, resident, vessel, control, control-pair, control-direct, workflow, messages, archive, changed, no-schema, mismatch, logout, logout-zero, switch, review, draft, restart, busy, features, settings, settings-context, settings-plugins, plugins, management, catalog, upgrade, upgrade-0511, upgrade-065, upgrade-070, upgrade-075, upgrade-080, upgrade-085, upgrade-090, upgrade-095, upgrade-099, rollback-0510, rollback-095, rollback-099, rollback-102, upgrade-active or baseline' >&2
  exit 2
fi
extra=()
if [[ "${CRUSH_QA_LAUNCH_PROOF:-}" == 1 ]]; then
  extra+=(--setenv CRUSH_QA_LAUNCH_PROOF 1)
fi
if [[ "$1" == baseline || "$1" == rollback-0510 ]];then
  old=${CRUSH_QA_PREVIOUS_0510:-/usr/lib/bridge-vessel}
  test "$(sha256sum "$old/resources/app.asar" | cut -d' ' -f1)" = 1a38d8fedfd8de349d0d3b3b7089a6749dd8530630865e0878442371dae256c5
  extra+=(--ro-bind "$old" /opt/previous)
elif [[ "$1" == management ]];then
  extra+=(--ro-bind "$HERE/tests/packaged-management.cjs" /qa/packaged-management.cjs)
elif [[ "$1" == rollback-102 ]];then
  old="$HERE/.work/build-base102/linux-shell"
  test "$(sha256sum "$old/resources/app.asar" | cut -d' ' -f1)" = e71cc56605a93852b531357874dc452674ca1d0a21d2bdb1fb1aaf2da2a6df46
  extra+=(--ro-bind "$old" /opt/previous --ro-bind "$HERE/tests/preview103/profiles.cjs" /qa/profiles.cjs)
elif [[ "$1" == upgrade-099 || "$1" == rollback-099 ]];then
  old="$HERE/.work/build-099/linux-shell"
  test "$(sha256sum "$old/resources/app.asar" | cut -d' ' -f1)" = 03b455599a97de7d083007713b0782dde9d87f823337d7f43eb286336902b1be
  extra+=(--ro-bind "$old" /opt/previous)
elif [[ "$1" == upgrade-095 || "$1" == rollback-095 ]];then
  old="$HERE/.work/build-095/linux-shell"
  test "$(sha256sum "$old/resources/app.asar" | cut -d' ' -f1)" = fe725e5ea9fbbda4d2f99ac4efca2f34af5bc7bbeb82157d32d5a3d161a49715
  extra+=(--ro-bind "$old" /opt/previous)
elif [[ "$1" == upgrade-090 ]];then
  old="$HERE/.work/build-090/linux-shell"
  test "$(sha256sum "$old/resources/app.asar" | cut -d' ' -f1)" = 6fbc6b147d969abbdb95f8f4af33dac693930abbafb7513fdb33c0383d76b95b
  extra+=(--ro-bind "$old" /opt/previous)
elif [[ "$1" == upgrade-085 ]];then
  old="$HERE/.work/build-085/linux-shell"
  test "$(sha256sum "$old/resources/app.asar" | cut -d' ' -f1)" = c24fda72453c95ddb0676714fe4df7b73d4694f13aff91ad7d7bbdb85f995fe7
  extra+=(--ro-bind "$old" /opt/previous)
elif [[ "$1" == upgrade-080 ]];then
  old="$HERE/.work/build-080/linux-shell"
  test "$(sha256sum "$old/resources/app.asar" | cut -d' ' -f1)" = 019dc26cf6608e5bbe1a61d678fad62cf0131f0c12c583113f30cb181b99a23a
  extra+=(--ro-bind "$old" /opt/previous)
elif [[ "$1" == upgrade-075 ]];then
  old="$HERE/.work/build-075/linux-shell"
  test "$(sha256sum "$old/resources/app.asar" | cut -d' ' -f1)" = c46d3d22fff8b5c02a22fd08afc1a4db9736fd105df5fe60b019b479841f5098
  extra+=(--ro-bind "$old" /opt/previous)
elif [[ "$1" == upgrade-070 ]];then
  old="$HERE/.work/build-070/linux-shell"
  test "$(sha256sum "$old/resources/app.asar" | cut -d' ' -f1)" = 314a9f7cc9c9272e0a2e0e6d9174b1308005a18748ce710b8f4930968fa6154b
  extra+=(--ro-bind "$old" /opt/previous)
elif [[ "$1" == upgrade-065 ]];then
  old="$HERE/.work/build-065/linux-shell"
  test "$(sha256sum "$old/resources/app.asar" | cut -d' ' -f1)" = 4eac03c24d2963e3b8a95f4b044988d871e5eab289d22e1e23c48a8cfcaaad75
  extra+=(--ro-bind "$old" /opt/previous)
elif [[ "$1" == upgrade-0511 ]];then
  old=${CRUSH_QA_PREVIOUS_0511:?"Set CRUSH_QA_PREVIOUS_0511 to the extracted 0.5.11 application directory"}
  test "$(sha256sum "$old/resources/app.asar" | cut -d' ' -f1)" = 2b98158668f86e251b19500dfe3a9da16b633dfbefd19eaf218d705c4b6eb92b
  extra+=(--ro-bind "$old" /opt/previous)
elif [[ "$1" == upgrade || "$1" == upgrade-active ]];then
  old="$HERE/.work/build/linux-shell"
  test "$(sha256sum "$old/resources/app.asar" | cut -d' ' -f1)" = 0eeafc025ea7e22c97fff8fa37fc40c2d8ef3c7d7891a46c6fa54abce00ccde6
  extra+=(--ro-bind "$old" /opt/previous)
fi
if [[ "$1" == busy ]];then
  version=$("$node_bin" -p 'require(process.argv[1]).agents' "$HERE/cindy/version.json")
  test -f "$HERE/out/runtime-$version/runtime.cjs"
  extra+=(--ro-bind "$HERE/out/runtime-$version" /core)
fi
suite="$1"
if [[ "$suite" == control-pair || "$suite" == control-direct ]]; then
  extra+=(--tmpfs /home/viewer --ro-bind "$HERE/tests/packaged-pair.cjs" /qa/packaged-pair.cjs)
  suite=control
fi
if [[ "$suite" == vessel || "$suite" == messages || "$suite" == workflow || "$suite" == control ]];then
  bridge=$(realpath "${CRUSH_QA_VESSEL:?Set CRUSH_QA_VESSEL to the test Rust bridge binary}")
  test -x "$bridge"
  version=$("$node_bin" -p 'require(process.argv[1]).agents' "$HERE/cindy/version.json")
  bundle="$HERE/out/$suite-$version"
  if [[ "$suite" == control ]];then
    # Xvfb has no login manager. Provide synthetic logind properties only
    # inside this disposable namespace, with a switch for mid-session lock.
    "$node_bin" - "$dir/loginctl" <<'JS'
const script = `#!/bin/sh
set -eu
test "$1" = show-session
case "$2" in
  fixture) screen=/results/display ;;
  viewer) screen=/results/viewer-display ;;
  *) exit 1 ;;
esac
test -f "$screen"
printf 'User=%s\\nActive=yes\\nRemote=no\\nType=x11\\nDisplay=%s\\n' "$(id -u)" "$(cat "$screen")"
if test -e /results/lock; then echo LockedHint=yes; else echo LockedHint=no; fi
`;
require('node:fs').writeFileSync(process.argv[2],script,{flag:'wx',mode:0o700});
JS
    extra+=(--ro-bind "$HERE/tests/packaged-control.cjs" /qa/packaged-control.cjs
      --ro-bind "$HERE/tests/packaged-control-title.cjs" /qa/packaged-control-title.cjs
      --ro-bind "$dir/loginctl" /usr/bin/loginctl --setenv XDG_SESSION_ID fixture)
  fi
  if [[ "$1" == workflow ]];then
    extra+=(--ro-bind "$HERE/tests/packaged-workflow.cjs" /qa/packaged-workflow.cjs
      --ro-bind "$HERE/tests/cross-device/workflow-fixture.cjs" /qa/tests/cross-device/workflow-fixture.cjs)
  fi
  if [[ "$1" == messages ]];then
    extra+=(--ro-bind "$HERE/tests/packaged-messages.cjs" /qa/packaged-messages.cjs
      --ro-bind "$HERE/tests/cross-device/message-fixture.cjs" /qa/tests/cross-device/message-fixture.cjs
      --ro-bind "$HERE/tests/cross-device/message-driver.cjs" /qa/tests/cross-device/message-driver.cjs
      --ro-bind "$HERE/tests/cross-device/message-worker.cjs" /qa/tests/cross-device/message-worker.cjs)
  fi
  (cd "$bundle" && sha256sum -c --quiet SHA256SUMS)
  extra+=(--ro-bind "$bridge" /opt/bridge --ro-bind "$bundle" /bundle --setenv CRUSH_ISOLATED_VESSEL 1
    --ro-bind "$HERE/tests/packaged-vessel.cjs" /qa/packaged-vessel.cjs
    --ro-bind "$HERE/tests/cross-device/vessel-fixture.cjs" /qa/tests/cross-device/vessel-fixture.cjs
    --ro-bind "$HERE/tests/fixture.cjs" /qa/tests/fixture.cjs
    --ro-bind "$HERE/tests/native/driver-fixtures.cjs" /qa/tests/native/driver-fixtures.cjs)
fi
if [[ "$1" == resident || "$1" == catalog ]];then
  market=${CRUSH_QA_CATALOG:?"Set CRUSH_QA_CATALOG to the local catalog checkout"}
  python3 -B - "$HERE/catalog" "$market" "$dir/market" "$1" <<'PY'
import hashlib,json,sys
from pathlib import Path
sys.path.insert(0,sys.argv[1])
from crush_catalog import git, snapshot
repo, dest = (Path(p).resolve() for p in sys.argv[2:4])
revision = 'dec27fa5e491c75b3fe51eb8880ee7bcc7b13c9e'
dest.mkdir()
entries = {}
names = ['crush-artifact','crush-auto-pin','crush-github','crush-hooks','crush-open-in']
if sys.argv[4] == 'catalog':
    names = git(repo, 'ls-tree', '--name-only', revision + ':plugins').decode().splitlines()
    if len(names) != 41 or any(not n.startswith('crush-') or not n.replace('-', '').isalnum() for n in names):
        raise ValueError('Unexpected catalog')
for name in names:
    row, data = snapshot(repo,revision,name)
    if row['id'] != name or row['digest'] != hashlib.sha256(data).hexdigest():
        raise ValueError('Unexpected package')
    entries[name] = row['digest']
    with (dest/(name+'.crush')).open('xb') as out:
        out.write(data)
with (dest/'packages.json').open('x',encoding='utf8') as out:
    json.dump(entries,out)
PY
  extra+=(--ro-bind "$dir/market" /qa/market --ro-bind "$HERE/tests/resident-plugins.cjs" /qa/resident-plugins.cjs)
  if [[ "$1" == catalog ]];then
    extra+=(--ro-bind "$HERE/tests/packaged-catalog.cjs" /qa/packaged-catalog.cjs)
  fi
fi
if [[ "$1" == settings-plugins ]];then
  extra+=(--ro-bind "$HERE/tests/settings-plugins.cjs" /qa/settings-plugins.cjs)
fi
if [[ "$1" == settings || "$1" == settings-context || "$1" == settings-plugins ]];then
  python3 -B - "$HERE/reports/feature-check.tsv" "$dir/results/entries.json" <<'PY'
import csv,json,sys
with open(sys.argv[1],encoding='utf8',newline='') as f:
    rows=[dict(id=r['稳定标识'],target=r['目标控件'],label=r['功能']) for r in csv.DictReader(f,delimiter='\t')]
assert len(rows)==len({r['id'] for r in rows})==303
with open(sys.argv[2],'x',encoding='utf8') as out:
    json.dump(rows,out)
PY
fi
timeout -s TERM -k 7 720 bwrap --die-with-parent --unshare-net --unshare-pid --unshare-ipc --new-session --clearenv \
  --ro-bind /usr /usr --symlink usr/lib /lib --symlink usr/lib64 /lib64 --symlink usr/bin /bin --symlink usr/sbin /sbin \
  --proc /proc --dev /dev --tmpfs /tmp --dir /tmp/.X11-unix --tmpfs /run --tmpfs /home/test --dir /home/test/runtime --tmpfs /var/lib/xkb --ro-bind /etc /etc --ro-bind /var/cache/fontconfig /var/cache/fontconfig \
  "${extra[@]}" --ro-bind "$HERE/.work/build-100/linux-shell" /opt/crush --ro-bind "$C/node_modules" /qa/node_modules \
  --ro-bind "$HERE/tests/packaged-history.cjs" /qa/probe.cjs --ro-bind "$HERE/cindy/version.json" /qa/cindy/version.json \
  --ro-bind "$node_bin" /opt/node/bin/node --bind "$dir/results" /results \
  --setenv LIBGL_ALWAYS_SOFTWARE 1 --setenv __EGL_VENDOR_LIBRARY_FILENAMES /usr/share/glvnd/egl_vendor.d/50_mesa.json --setenv LANG zh_CN.UTF-8 --setenv LC_ALL C.UTF-8 --setenv SHELL /bin/bash --setenv USER test --setenv LOGNAME test --setenv TERM xterm \
  --setenv HOME /home/test --setenv PATH /home/test/.local/bin:/opt/node/bin:/usr/bin:/bin --setenv GIT_TERMINAL_PROMPT 0 \
  --setenv XDG_CONFIG_HOME /home/test/.config --setenv XDG_DATA_HOME /home/test/.local/share --setenv XDG_CACHE_HOME /home/test/.cache --setenv XDG_RUNTIME_DIR /home/test/runtime \
  --setenv CODEX_HOME /home/test/isolated-codex --setenv TMPDIR /tmp --setenv NODE_OPTIONS --max-old-space-size=3500 --chdir /home/test \
  -- /usr/bin/dbus-run-session -- xvfb-run -a -e /results/xvfb.log -s "-screen 0 1540x1000x24 -nolisten tcp -extension GLX" node /qa/probe.cjs "$@" >"$dir/test.log" 2>&1 || { code=$?; tail -12 "$dir/test.log" |cut -c1-182;exit "$code"; }
grep -E '^(qa-|CRUSH_QA_)' "$dir/test.log" | cut -c1-182
grep -q "^CRUSH_QA_OK $1 " "$dir/test.log"

