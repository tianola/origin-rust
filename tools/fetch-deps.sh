#!/usr/bin/env bash
# Fetch pinned binary dependencies (libmpv + ANGLE) with SHA-256
# verification. Pins live in deps.lock.json; update version+URL+hash
# together, never float to "latest". shinchiro keeps only ~30 daily
# builds, so when the libmpv pin 404s, re-pin to a current build and
# record the new hash from the GitHub release digest.
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p dist-windows/licenses
tmp="$(mktemp -d)"; trap 'rm -rf "$tmp"' EXIT

MPV_URL="https://github.com/shinchiro/mpv-winbuild-cmake/releases/download/20261210/mpv-dev-x86_64-20261210-git-afd386480c.7z"
MPV_SHA256="9f7cb0c52e4e1297aa5ab2e33fe59273b81646a8d93b9361042d8d4c875d3af5"
ELECTRON_URL="https://github.com/electron/electron/releases/download/v43.8.3/electron-v43.8.3-win32-x64.zip"
ELECTRON_SHA256="98efbd2d1c7bd44150c0aa800cd9ac5fefcefd2d44fd94958a95d6744d86c6de"

verify() { echo "$2  $1" | sha256sum -c -; }

curl -fsSL -o "$tmp/mpv.7z" "$MPV_URL"
verify "$tmp/mpv.7z" "$MPV_SHA256"
if command -v 7z >/dev/null; then 7z x -y -o"$tmp/mpv" "$tmp/mpv.7z" >/dev/null;
elif command -v 7zz >/dev/null; then 7zz x -y -o"$tmp/mpv" "$tmp/mpv.7z" >/dev/null;
else echo "need 7z to extract libmpv archive" >&2; exit 1; fi
cp "$tmp/mpv/libmpv-2.dll" dist-windows/

curl -fsSL -o "$tmp/electron.zip" "$ELECTRON_URL"
verify "$tmp/electron.zip" "$ELECTRON_SHA256"
unzip -o -q "$tmp/electron.zip" libEGL.dll libGLESv2.dll LICENSES.chromium.html -d "$tmp/angle"
cp "$tmp/angle/libEGL.dll" "$tmp/angle/libGLESv2.dll" dist-windows/
gzip -9 -c "$tmp/angle/LICENSES.chromium.html" > dist-windows/licenses/LICENSES.chromium.html.gz
echo "deps ready in dist-windows/"
sha256sum dist-windows/libmpv-2.dll dist-windows/libEGL.dll dist-windows/libGLESv2.dll
