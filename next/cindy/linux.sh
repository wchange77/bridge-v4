#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.work"
mkdir -p ship
d=$(mktemp -d build/deb.XXXXXXXXX)
mkdir -p "$d"/{DEBIAN,usr/share/applications,usr/lib,usr/bin,usr/share/icons/hicolor/512x512/apps}
cp -a build/linux-shell "$d/usr/lib/bridge-vessel"
ln -s ../lib/bridge-vessel/bridge-vessel "$d/usr/bin/bridge-vessel"
cp build/linux-shell/resources/icon.png "$d/usr/share/icons/hicolor/512x512/apps/bridge-vessel.png"
chmod -R go-w "$d/usr"
chmod 4755 "$d/usr/lib/bridge-vessel/chrome-sandbox"
cat > "$d/DEBIAN/control" <<'EOF'
Package: bridge
Version: 0.5.3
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
Categories=Development;Utility;
Exec=/usr/bin/bridge-vessel
Icon=bridge-vessel
StartupWMClass=bridge-vessel
StartupNotify=true
EOF
chmod 755 "$d" "$d/DEBIAN"
dpkg-deb --root-owner-group -Zzstd -z3 --build "$d" ship/bridge_0.5.3_amd64.deb
dpkg-deb -c ship/bridge_0.5.3_amd64.deb |grep -E '/(Bridge.desktop|bridge-vessel/bridge-vessel|chrome-sandbox)$'
dpkg-deb -f ship/bridge_0.5.3_amd64.deb Version
