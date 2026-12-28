#!/usr/bin/env bash
# Fonts are OFL binaries not stored in git; fetch them before building.
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p assets/fonts
tmp="$(mktemp -d)"; trap 'rm -rf "$tmp"' EXIT
curl -fsSL -o "$tmp/inter.zip" https://github.com/rsms/inter/releases/download/v4.1/Inter-4.1.zip
unzip -o -q "$tmp/inter.zip" 'extras/ttf/Inter-Regular.ttf' 'extras/ttf/Inter-Medium.ttf' 'extras/ttf/Inter-SemiBold.ttf' 'extras/ttf/Inter-Bold.ttf' -d "$tmp"
cp "$tmp"/extras/ttf/Inter-*.ttf assets/fonts/
curl -fsSL -o assets/fonts/NotoSansArabic-Regular.ttf https://cdn.jsdelivr.net/fontsource/fonts/noto-sans-arabic@latest/arabic-400-normal.ttf
curl -fsSL -o assets/fonts/NotoSansArabic-Bold.ttf https://cdn.jsdelivr.net/fontsource/fonts/noto-sans-arabic@latest/arabic-700-normal.ttf
echo "fonts ready in assets/fonts/"
