#!/bin/sh
# SPDX-FileCopyrightText: 2026 Harmony contributors
# SPDX-License-Identifier: Apache-2.0 OR MIT

# Runs inside containers/appimage.Containerfile with the repository mounted at /src.
set -eu
cd /src
AD=$(mktemp -d)/Harmony.AppDir
install -Dm755 dist/harmony-desktop "$AD/usr/bin/harmony-desktop"
install -Dm644 packaging/linux/harmony-desktop.desktop "$AD/harmony-desktop.desktop"
install -Dm644 crates/harmony-desktop/assets/brand/icon-round.svg "$AD/harmony-desktop.svg"
install -Dm644 crates/harmony-desktop/assets/brand/icon-round.svg "$AD/usr/share/icons/hicolor/scalable/apps/harmony-desktop.svg"
cat > "$AD/AppRun" <<'EOF'
#!/bin/sh
HERE=$(dirname "$(readlink -f "$0")")
exec "$HERE/usr/bin/harmony-desktop" "$@"
EOF
chmod +x "$AD/AppRun"
mkdir -p dist
ARCH=x86_64 appimagetool --no-appstream "$AD" dist/harmony-desktop-x86_64.AppImage
