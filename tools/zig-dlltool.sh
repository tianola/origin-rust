#!/bin/sh
DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
exec "$DIR/../../toolchain/zig-x86_64-linux-0.17.1/zig" dlltool "$@"
