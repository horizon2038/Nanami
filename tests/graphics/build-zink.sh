#!/bin/sh
set -eu
out=${1:?pass an output directory}
mkdir -p "$out"
"${CC:-cc}" -std=c11 -Wall -Wextra -Werror -O2 "$(dirname "$0")/zink.c" \
  -l:libEGL.so.1 -l:libGL.so.1 -l:libX11.so.6 -o "$out/gl-check"
