#!/bin/sh
# Build the renderer against the guest's Linux ABI and libvirglrenderer.
set -eu
out=${1:?pass an output directory}
mkdir -p "$out"
"${CC:-cc}" -std=c11 -O2 -Wall -Wextra -Werror "$(dirname "$0")/../../nanami/servers/apps/alter/linux/workers/venus/venus-server.c" \
    -l:libvirglrenderer.so.1 -o "$out/venus-server"
