#!/bin/sh
set -eu
src=$(cd "$(dirname "$0")" && pwd)
venus="$src/../../thirdparty/venus"
client=${1:?native client codec output}
renderer=${2:?host renderer output}
"${CC:-cc}" -std=c11 -D_POSIX_C_SOURCE=200809L -O2 -Wall -Wextra -Werror \
    -I"$venus/native" -I"$venus/renderer" "$src/renderer.c" \
    "$client/libnanami_venus_smoke.a" "$client/libnanami_venus.a" "$renderer/renderer.o" \
    -Wl,--exclude-libs,ALL -l:libvulkan.so.1 -lpthread -o "$renderer/check"
if [ "$#" -ge 3 ]; then
    for backend in anv hasvk; do
        suffix=
        if [ "$backend" = hasvk ]; then suffix=_hasvk; fi
        "${CC:-cc}" -std=c11 -D_POSIX_C_SOURCE=200809L -DNANAMI_NO_GPU_WRITES \
            -O2 -Wall -Wextra -Werror -fvisibility=hidden -I"$venus/native" -I"$venus/renderer" \
            -shared -fPIC "$src/renderer.c" "$client/libnanami_venus_smoke.a" \
            "$client/libnanami_venus.a" "$(realpath "$3/libvulkan_intel$suffix.so")" \
            -Wl,--exclude-libs,ALL,-z,defs -o "$3/negative_$backend.so"
    done
fi
