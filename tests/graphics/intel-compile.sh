#!/usr/bin/env bash
# Offline compiler checks only. The Mesa DRM test library supplies PCI
# inventory and BO bookkeeping. Its execbuffer does not execute commands.
set -euo pipefail
test_bin=$(realpath "${1:?pass vk-check}")
vulkan=$(realpath "${2:?pass a trusted Mesa build with intel and intel_hasvk}")
tools=$(realpath "${3:-$vulkan}")
shim=$tools/src/intel/tools/libintel_noop_drm_shim.so
test -x "$test_bin" && test -f "$shim" || exit 1
for pci in 1616 1626 1912 193b 5916 5917 3e91 3e92; do
    case "$pci" in
        16*) suffix=_hasvk ;;
        *) suffix= ;;
    esac
    driver=$vulkan/src/intel/vulkan$suffix/intel${suffix}_devenv_icd.x86_64.json
    test -f "$driver"
    echo "Compiling for synthetic PCI 8086:$pci"
    output=$(INTEL_STUB_GPU_DEVICE_ID="$pci" LD_PRELOAD="$shim" \
        MESA_SHADER_CACHE_DISABLE=true VK_DRIVER_FILES="$driver" "$test_bin" intel compile)
    printf '%s\n' "$output"
    grep -q "vendor=0x8086 pci=0x$pci$" <<< "$output"
    grep -q '^PASS Intel pipeline compilation only' <<< "$output"
done
