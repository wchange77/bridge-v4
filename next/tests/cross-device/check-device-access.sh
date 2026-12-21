#!/bin/bash
# Linux isolation. Inputs are the prepared desktop checkout, the verified
# vessel binary and a disposable Chromium headless shell. No installed account.
set -euo pipefail
umask 077
root=$(cd "$(dirname "$0")/../.." && pwd)
host=$(realpath "$1")
bridge=$(realpath "$2")
chrome=$(realpath "$3")
test "$(basename "$chrome")" = chrome-headless-shell
version=$(node -p 'require(process.argv[1]).agents' "$root/cindy/version.json")
bundle="$root/out/messages-$version"
(cd "$bundle" && sha256sum -c --quiet SHA256SUMS)
mkdir -p "$root/.work/qa"
export OUT=$(mktemp -d "$root/.work/qa/join.XXXXXXXX")
node -e "require('node:fs').writeFileSync(process.env.OUT+'/connector.cjs',require(process.argv[1])())" "$root/cindy/desktop-connector.cjs"
(cd "$host" && node <<'JS'
const build=require('esbuild').buildSync;
const cwd=process.cwd();
const out=process.env.OUT;
const component='apps/desktop/src/renderer/components/branding/DeviceAccess.tsx';
build({bundle:true,platform:'node',format:'cjs',entryPoints:['apps/desktop/src/main/deviceAccess.ts'],outfile:out+'/handler.cjs'});
build({bundle:true,jsx:'automatic',format:'iife',define:{'process.env.NODE_ENV':'"production"'},stdin:{resolveDir:cwd,loader:'tsx',contents:"import {DeviceAccess} from './"+component+"';import {createRoot} from 'react-dom/client';window.electronAPI={bridgeWorkspace:(data)=>window.check(data)};createRoot(document.getElementById('app')).render(<DeviceAccess local={()=>{}} open={()=>window.openTasks()}/>);"},outfile:out+'/panel.js'});
const fs=require('fs');
require('postcss')([require('tailwindcss')({content:[component]})]).process('@tailwind base;@tailwind utilities;',{from:undefined}).then(r=>fs.writeFileSync(out+'/style.css',r.css));
JS
)
printf 'test:x:%s:%s::/home/test:/bin/bash\n' "$(id -u)" "$(id -g)" >"$OUT/owner"
printf 'test:x:%s:\n' "$(id -g)" >"$OUT/team"
timeout -k 8 100 bwrap --unshare-all --die-with-parent --new-session --clearenv \
  --ro-bind /usr /usr --symlink usr/bin /bin --symlink usr/lib /lib --symlink usr/lib64 /lib64 \
  --ro-bind /etc/ld.so.cache /etc/ld.so.cache --ro-bind /etc/fonts /etc/fonts --ro-bind /etc/hosts /etc/hosts \
  --ro-bind "$OUT/owner" /etc/passwd --ro-bind "$OUT/team" /etc/group \
  --proc /proc --dev /dev --tmpfs /home/test --tmpfs /tmp --tmpfs /run \
  --ro-bind "$(realpath "$(command -v node)")" /opt/node/bin/node --ro-bind "$bridge" /opt/bridge --ro-bind "$bundle" /bundle \
  --ro-bind "$root/tests/fixture.cjs" /qa/tests/fixture.cjs \
  --ro-bind "$root/tests/native/driver-fixtures.cjs" /qa/tests/native/driver-fixtures.cjs \
  --ro-bind "$root/tests/cross-device" /qa/tests/cross-device --ro-bind "$root/cindy/version.json" /qa/cindy/version.json \
  --ro-bind "$host/node_modules/playwright-core" /qa/node_modules/playwright-core --ro-bind "$OUT" /files \
  --ro-bind "$(dirname "$chrome")" /chromium \
  --setenv LANG C.UTF-8 --setenv HOME /home/test --setenv PATH /opt/node/bin:/usr/bin:/bin --setenv TMPDIR /tmp \
  --setenv CRUSH_ISOLATED_VESSEL 1 --chdir /home/test -- /opt/node/bin/node --test /qa/tests/cross-device/device-access.integration.cjs
