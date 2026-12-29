#!/bin/sh
# Cross-compile the Windows x64 build from Linux with llvm-mingw
# (project-local toolchain: linker, dlltool, C compiler for ring).
# zig cc was tried first; rustc's -nodefaultlibs stops zig generating
# mingw import libraries, so the final link fails there.
set -e
DIR=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$DIR"
export CC_x86_64_pc_windows_gnu="$DIR/tools/mingw-cc.sh"
export AR_x86_64_pc_windows_gnu="$DIR/../toolchain/llvm-mingw-20251216-ucrt-ubuntu-22.04-x86_64/bin/x86_64-w64-mingw32-ar"
export CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-2}
export RUSTFLAGS="-C dlltool=$DIR/../toolchain/llvm-mingw-20251216-ucrt-ubuntu-22.04-x86_64/bin/x86_64-w64-mingw32-dlltool"
cargo build --release --target x86_64-pc-windows-gnu
mkdir -p dist-windows
cp target/x86_64-pc-windows-gnu/release/origin-rust.exe dist-windows/
MPV_DLL="$DIR/../deps/mpv/mpv-dev-x86_64-20261210-git-afd386480c/libmpv-2.dll"
if [ -f "$MPV_DLL" ]; then
    cp "$MPV_DLL" dist-windows/
else
    echo "note: libmpv-2.dll not found at $MPV_DLL; copy it next to the exe manually"
fi
# ANGLE (Electron 43.8.3 pin, SHA-256 verified at fetch; see
# ../notes/presentation-packaging-research.md). Presentation on
# Windows is EGL -> D3D11/DXGI when these sit beside the exe.
ANGLE_DIR="$DIR/../deps/angle"
if [ -f "$ANGLE_DIR/libEGL.dll" ]; then
    cp "$ANGLE_DIR/libEGL.dll" "$ANGLE_DIR/libGLESv2.dll" dist-windows/
    mkdir -p dist-windows/licenses
    gzip -9 -c "$ANGLE_DIR/LICENSES.chromium.html" > dist-windows/licenses/LICENSES.chromium.html.gz
else
    echo "note: ANGLE DLLs not found in $ANGLE_DIR; GDI/PBO fallback will be used"
fi
ls -lh dist-windows/
