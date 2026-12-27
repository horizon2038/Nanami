#!/usr/bin/env bash
# Keep the packaged modesetting module and default configuration intact.
set -euo pipefail
root=${1:?pass a stage-xorg.sh tree}
build=${2:?pass the build directory from thirdparty/debian/xorg/build.sh}
bash "$(dirname "$0")/../../thirdparty/debian/xorg/stage-dri3.sh" "$root" "$build"
bash "$(dirname "$0")/stage-dependencies.sh" "$root" "$root/usr/lib/nanami/dri3/drivers/modesetting_drv.so"
