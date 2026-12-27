#!/bin/sh
# Compile an isolated archive without modifying the musl source tree.
set -eu
src=$(realpath "${1:?pass musl 1.2.5 sources}")
dst=${2:?pass output directory}
inc=$(realpath "$(dirname "$0")/musl")
test "$(cat "$src/VERSION")" = "1.2.5"
mkdir -p "$dst"
make -s -C "$dst" -f "$src/Makefile" -j"${JOBS:-3}" \
    srcdir="$src" ARCH=x86_64 CC=clang AR=llvm-ar RANLIB=llvm-ranlib \
    CFLAGS_C99FSE="-std=c99 -ffreestanding -nostdinc -I$inc" \
    CFLAGS="--target=x86_64-linux-musl -fPIC -femulated-tls -fno-stack-protector -mno-red-zone -ffunction-sections -fdata-sections -fno-asynchronous-unwind-tables" \
    lib/libc.a
