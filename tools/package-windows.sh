#!/bin/sh
# Stage the portable Windows release zip from dist-windows/.
# One staged tree -> zip + .sha256 sidecar (upstream release hygiene).
set -e
DIR=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$DIR"
VERSION=$(grep -m1 '^version' Cargo.toml | sed 's/.*"\(.*\)".*/\1/')
NAME="origin-rust_${VERSION}_windows_portable"
STAGE="dist-windows/$NAME"
rm -rf "$STAGE"
mkdir -p "$STAGE/licenses" "$STAGE/assets/fonts"
cp dist-windows/origin-rust.exe dist-windows/libmpv-2.dll \
   dist-windows/libEGL.dll dist-windows/libGLESv2.dll "$STAGE/"
cp README.md LICENSE THIRD-PARTY-NOTICES.md CHANGELOG.md "$STAGE/" 2>/dev/null || cp README.md LICENSE "$STAGE/"
cp dist-windows/licenses/LICENSES.chromium.html.gz "$STAGE/licenses/"
cp assets/fonts/*.ttf "$STAGE/assets/fonts/"
cp assets/fonts/Inter-LICENSE.txt assets/fonts/NotoSansArabic-LICENSE.txt "$STAGE/licenses/" 2>/dev/null || true
# per-file manifest inside the zip, naming every shipped file
(cd "$STAGE" && find . -type f ! -name MANIFEST.sha256 -print0 | sort -z | xargs -0 sha256sum > MANIFEST.sha256)
rm -f "dist-windows/$NAME.zip" "dist-windows/$NAME.zip.sha256"
(cd dist-windows && zip -qr -9 "$NAME.zip" "$NAME" && sha256sum "$NAME.zip" > "$NAME.zip.sha256")
ls -lh "dist-windows/$NAME.zip"
cat "dist-windows/$NAME.zip.sha256"
