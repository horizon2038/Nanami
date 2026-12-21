#!/bin/bash
# Build from a committed tree so an unrelated workspace change cannot enter the guest.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(git -C "$here" rev-parse --show-toplevel)
dir=$(realpath -m "$1")
rev=$(git -C "$root" rev-parse --verify "${2:-HEAD}^{commit}")
src="$dir/src"
mkdir -p "$dir"
df -h "$dir"
archive() {
    mkdir -p "$3"
    git -C "$1" archive "$2" | tar -xC "$3"
}
if ! test -e "$src"; then
    archive "$root" "$rev" "$src"
    spencer=$(git -C "$root" rev-parse "$rev:spencer")
    archive "$root/spencer" "$spencer" "$src/spencer"
    for sub in A9N Nun a9nloader-rs;do
        hash=$(git -C "$root/spencer" rev-parse "$spencer:$sub")
        archive "$root/spencer/$sub" "$hash" "$src/spencer/$sub"
        echo "$sub $hash"
    done > "$dir/submodules"
    echo "spencer $spencer" >> "$dir/submodules"
    grep -q '^\[workspace\]' "$src/spencer/a9nloader-rs/Cargo.toml" || printf '\n[workspace]\n' >> "$src/spencer/a9nloader-rs/Cargo.toml"
    cd "$src/nanami/servers"
    # Keep the services used by the OCI launcher. No compositor or interactive session.
    sed -i -E '/^(alter-freebsd|input-service|honoka-service) /d' system-list
    printf '%s\n' 'macro 16 /bin/negoto run --mode utd --bundle /alter/linux/debian bench' > session-list
    printf '%s\n' "$rev" > "$dir/revision"
fi
test "$(cat "$dir/revision")" = "$rev"
cd "$src"
export SOURCE_DATE_EPOCH=1797512400 E2FSPROGS_FAKE_TIME=1797299903 CARGO_BUILD_JOBS=5
unset NANAMI_EXEC_PROFILE
if [[ ${3:-} == alpha-exec ]]; then
    export NANAMI_EXEC_PROFILE=1
fi
flags=(--skip-cpp --no-linux-bins --no-freebsd-bins --rootfs-block-size 4096 --offline)
if [ "${3:-}" = prebuild ]; then
    cargo xtask build "${flags[@]}" --size-mib 128 --rootfs "$dir/min.img" --output-image "$dir/min-disk.img"
    rm -- "$dir/min.img" "$dir/min-disk.img"
else
    test -s "$dir/overlay.tar"
    test ! -e "$dir/disk.img"
    test ! -e "$dir/root.img"
    cargo xtask build "${flags[@]}" --linux-rootfs-tar "$dir/overlay.tar" --size-mib 1536 --rootfs "$dir/root.img" --output-image "$dir/disk.img"
    grep -q 'A9N_CONFIG_ENABLE_SMP:BOOL=ON' spencer/A9N/build/x86_64-pc99-release-ninja/CMakeCache.txt
    cd "$dir"
    sha256sum disk.img root.img > hashes
    rm -- root.img overlay.tar
fi
df -h "$dir"
