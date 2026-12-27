#!/usr/bin/env bash
# Add the actual Linux renderer and Venus ICD to a stage-linux.sh tree.
set -euo pipefail
if (( $# != 4 )); then
    echo "Usage: $0 ROOT STATIC_BUSYBOX VIRTIO_JSON VIRTIO_SO" >&2
    exit 2
fi
root=$1
test -x "$root/bin/vk-check"
cp -L "$2" "$root/bin/busybox"
cp -L "$3" "$root/usr/share/vulkan/icd.d/"
cp "$(dirname "$0")/alter-venus.sh" "$root/bin/"
files=("$(command -v virgl_test_server)" /usr/libexec/virgl_render_server "$4")
cp -L --parents "${files[@]}" "$root"
bash "$(dirname "$0")/stage-dependencies.sh" "$root" "${files[@]}"
