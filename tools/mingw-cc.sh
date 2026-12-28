#!/bin/sh
# Windows cross C compiler / linker: llvm-mingw clang (project-local
# toolchain). Preferred over zig cc for the final link: rustc's
# -nodefaultlibs + explicit -l list needs real mingw import libraries.
# llvm-mingw has no libgcc/libgcc_eh (it uses compiler-rt + libunwind),
# so translate those two -l flags rustc emits for the gnu target.
DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
CLANG="$DIR/../../toolchain/llvm-mingw-20251216-ucrt-ubuntu-22.04-x86_64/bin/x86_64-w64-mingw32-clang"
exec python3 -c '
import os, sys
clang = sys.argv[1]
args = sys.argv[2:]
if "-nodefaultlibs" in args:
    args = [a for a in args if a not in ("-lgcc", "-lgcc_eh")]
    args.append("-l:libunwind.a")  # static: no libunwind.dll dependency
os.execv(clang, [clang] + args)
' "$CLANG" "$@"
