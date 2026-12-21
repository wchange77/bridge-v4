#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.work"
version=$(node -p 'require("../cindy/version.json").desktop')
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
deb="ship/bridge_${version}_amd64.deb"
mkdir -p ship
d=$(mktemp -d build-100/deb.XXXXXXXXX)
mkdir -p "$d"/{DEBIAN,usr/share/applications,usr/lib,usr/bin,usr/share/icons/hicolor/512x512/apps}
cp -a build-100/linux-shell "$d/usr/lib/bridge-vessel"
ln -s ../lib/bridge-vessel/bridge-vessel "$d/usr/bin/bridge-vessel"
cp build-100/linux-shell/resources/icon.png "$d/usr/share/icons/hicolor/512x512/apps/bridge-vessel.png"
# Only public assets in this new package. Source checkouts may use umask 077.
assets="$d/usr/lib/bridge-vessel/resources"
for file in bridge-connector.cjs Cindy-LICENSE Cindy-NOTICE crush-tray.png companion-preset-avatars/cindy.png \
    app-icons/{cat,mark-dark,mark-light,wordmark-dark,wordmark-light}.png; do
  [[ -f "$assets/$file" && ! -L "$assets/$file" && "$(realpath "$assets/$file")" == "$(realpath "$assets")/$file" ]]
  chmod 0644 "$assets/$file"
done
chmod -R go-w "$d/usr"
chmod 4755 "$d/usr/lib/bridge-vessel/chrome-sandbox"
cat > "$d/DEBIAN/control" <<EOF
Package: bridge
Version: $version
Architecture: amd64
Maintainer: Bridge
Section: utils
Priority: optional
Depends: libgtk-3-0 | libgtk-3-0t64, libnss3, libasound2 | libasound2t64, libgbm1, libxss1, libxkbcommon0
Description: Bridge and Vessel personal desktop
EOF
cat > "$d/usr/share/applications/Bridge.desktop" <<'EOF'
[Desktop Entry]
Version=1.0
Type=Application
Name=crush · 舰桥
Comment=本机对话、项目和舰艇
Terminal=false
Categories=Development;
Exec=/usr/bin/bridge-vessel
Icon=bridge-vessel
StartupWMClass=bridge-vessel
StartupNotify=true
EOF
chmod 755 "$d" "$d/DEBIAN"
dpkg-deb --root-owner-group -Zzstd -z3 --build "$d" "$deb"
dpkg-deb -c "$deb" |grep -E '/(Bridge.desktop|bridge-vessel/bridge-vessel|chrome-sandbox)$'
test "$(dpkg-deb -f "$deb" Version)" = "$version"
