#!/bin/sh
# Run in a Linux CPU set or Linux VM. Pass both ICD paths explicitly so the
# loader cannot silently choose the desktop's preferred device.
set -eu
binary=${1:?pass the path to vk-check}
lvp=${2:?pass the Lavapipe ICD JSON path}
venus=${3:?pass the VirtIO ICD JSON path}
run=$(mktemp -d)
export XDG_RUNTIME_DIR="$run" MESA_SHADER_CACHE_DIR="$run/cache" VTEST_SOCKET_NAME="$run/venus.sock"
unset VK_ICD_FILENAMES VN_DEBUG VK_INSTANCE_LAYERS MESA_VK_DEVICE_SELECT
export VK_DRIVER_FILES="$lvp"
virgl_test_server --venus --no-virgl --socket-path "$VTEST_SOCKET_NAME" &
server=$!
cleanup() {
    kill "$server" 2>/dev/null || true
    wait "$server" 2>/dev/null || true
    rm -rf -- "$run"
}
trap cleanup EXIT
trap 'exit 1' INT TERM
tries=0
while [ ! -S "$VTEST_SOCKET_NAME" ]; do
    tries=$((tries + 1))
    if [ "$tries" -ge 50 ] || ! kill -0 "$server" 2>/dev/null; then
        echo "vtest socket unavailable" >&2
        exit 1
    fi
    sleep 0.1
done
for trial in 1 2 3; do
    timeout 30 "$binary" lvp
    VK_DRIVER_FILES="$venus" VN_DEBUG=vtest timeout 30 "$binary" venus-lvp
done
