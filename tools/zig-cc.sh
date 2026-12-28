#!/bin/sh
# Linker / C compiler wrapper: cargo (x86_64-pc-windows-gnu) -> zig cc.
# cc-rs passes --target=x86_64-pc-windows-gnu, which zig spells
# x86_64-windows-gnu; drop it since we pass -target ourselves.
DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
ZIG="$DIR/../../toolchain/zig-x86_64-linux-0.17.1/zig"
exec python3 -c '
import os, sys
zig = sys.argv[1]
# rustc passes -nodefaultlibs, which stops zig generating mingw
# import libraries from its .def files; drop it (zig then links its
# own CRT, which is what we want for a standalone exe).
args = [a for a in sys.argv[2:]
        if a not in ("--target=x86_64-pc-windows-gnu", "-nodefaultlibs")]
os.execv(zig, [zig, "cc", "-target", "x86_64-windows-gnu"] + args)
' "$ZIG" "$@"
