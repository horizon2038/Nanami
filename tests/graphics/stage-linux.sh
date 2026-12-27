#!/usr/bin/env bash
# Populate a fresh x86-64 Alter/Linux root with trusted local binaries only.
set -euo pipefail
if (( $# < 4 || $# > 5 )); then
    echo "Usage: $0 ROOT VK_CHECK LVP_JSON LVP_SO [VULKANINFO]" >&2
    exit 2
fi
root=$1
mkdir "$root"
mkdir -p "$root"/{bin,dev,proc,sys,tmp,run,usr/share/vulkan/icd.d}
cp -L "$2" "$root/bin/vk-check"
cp -L "$3" "$root/usr/share/vulkan/icd.d/"
files=("$2" "$4")
for driver in /usr/lib/x86_64-linux-gnu/{gbm/dri_gbm.so,dri/kms_swrast_dri.so,dri/swrast_dri.so}; do
    if [[ -f "$driver" ]]; then
        cp -L --parents "$driver" "$root"
        files+=("$driver")
    fi
done
if (( $# == 5 )); then
    cp -L "$5" "$root/bin/vulkaninfo"
    files+=("$5")
fi
# Preserve absolute lookup paths and sonames even on usr-merged hosts.
[[ "$4" = /* ]]
cp -L --parents "$4" /lib64/ld-linux-x86-64.so.2 "$root"
bash "$(dirname "$0")/stage-dependencies.sh" "$root" "${files[@]}"
