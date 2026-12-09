#!/usr/bin/env bash
# The Linux packages of eb-desktop (docs/desktop.md): a tar.gz and an AppImage, from
# target/release/eb-desktop. Usage: scripts/package-desktop-linux.sh <version>
set -euo pipefail
version="$1"
name="eb-desktop-$version-linux-x86_64"
bin=target/release/eb-desktop
assets=crates/embedded-browser-desktop/assets

rm -rf "$name" AppDir
mkdir -p "$name"
cp "$bin" LICENSE-MIT LICENSE-APACHE "$name/"
cp crates/embedded-browser-desktop/README.md "$name/"
tar czf "$name.tar.gz" "$name"

# AppImage: the binary, a desktop entry and the icon. appimagetool is pinned by digest.
mkdir -p AppDir/usr/bin
cp "$bin" AppDir/usr/bin/
cp "$assets/icon-256.png" AppDir/eb-desktop.png
cat > AppDir/eb-desktop.desktop <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=eb-desktop
Comment=A RAM-lean web browser
Exec=eb-desktop %u
Icon=eb-desktop
Categories=Network;WebBrowser;
MimeType=text/html;x-scheme-handler/http;x-scheme-handler/https;
DESKTOP
cat > AppDir/AppRun <<'APPRUN'
#!/bin/sh
here="$(dirname "$(readlink -f "$0")")"
exec "$here/usr/bin/eb-desktop" "$@"
APPRUN
chmod +x AppDir/AppRun
tool=appimagetool-1.9.1
if [ ! -x "$tool" ]; then
  curl -fsSL -o "$tool" https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage
  echo "ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0  $tool" | sha256sum -c -
  chmod +x "$tool"
fi
ARCH=x86_64 "./$tool" --appimage-extract-and-run --no-appstream AppDir "$name.AppImage"
