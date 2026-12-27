#!/bin/sh
# Use the target release CRT and libc even if clang defaults to GCC libs.
set -eu
if [ "$#" != 3 ]; then
    echo "usage: $0 FREEBSD_SYSROOT LIBDRM_SOURCE OUTPUT_DIRECTORY" >&2
    exit 2
fi
root=$(realpath "$1")
lib=$root/usr/lib
drm=$(realpath "$2")
out=$3
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
mkdir -p "$out"
cat > "$out/freebsd.ini" <<END
[binaries]
c = ['clang', '--target=x86_64-unknown-freebsd14.4', '--sysroot=$root']
ar = 'llvm-ar'
strip = 'strip'
[host_machine]
system = 'freebsd'
cpu_family = 'x86_64'
cpu = 'x86_64'
endian = 'little'
[properties]
needs_exe_wrapper = true
[built-in options]
c_link_args = ['-fuse-ld=lld', '-nostdlib', '$lib/crt1.o', '$lib/crti.o', '$lib/crtbegin.o', '-lc', '-lcompiler_rt', '$lib/crtend.o', '$lib/crtn.o']
END
meson setup "$out/libdrm" "$drm" --cross-file "$out/freebsd.ini" \
    --default-library static -Dauto_features=disabled -Dtests=false --buildtype=release
ninja -C "$out/libdrm" libdrm.a
clang --target=x86_64-unknown-freebsd14.4 --sysroot="$root" -fuse-ld=lld \
    -static -nostdlib "$lib/crt1.o" "$lib/crti.o" "$lib/crtbegin.o" \
    -O2 -Wall -Wextra -Werror -I"$drm" -I"$drm/include" -I"$drm/include/drm" -Wl,-z,separate-loadable-segments \
    -o "$out/kms-bsd" "$here/freebsd-kms.c" "$here/atomic.c" "$out/libdrm/libdrm.a" -lc -lcompiler_rt \
    "$lib/crtend.o" "$lib/crtn.o"
