#!/bin/bash
# Keep the diagnostic supervisor and server out of the normal timing images.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
dir=$(realpath "$1")
gcc -static -O2 -no-pie -s -Wall -Wextra -Werror -DMACRO_SCOPE=1 \
    "$here/measure.c" -o "$dir/measure-scope"
cd "$dir/src/nanami/servers"
export CARGO_TARGET_DIR="$PWD/target" CARGO_NET_OFFLINE=true SOURCE_DATE_EPOCH=1797512400
export NANAMI_UTD_IMAGE="$CARGO_TARGET_DIR/x86_64-unknown-none/release/utd-receiver"
export CARGO_ENCODED_RUSTFLAGS="-C"$'\037'"link-arg=-T$PWD/targets/x86_64/linker/nanami_user.ld"
unset RUSTFLAGS NANAMI_ALTER_PROFILE NANAMI_SCOPE_TSC_HZ
if [[ $# == 2 ]]; then
    [[ $2 =~ ^[1-9][0-9]*$ ]]
    export NANAMI_SCOPE_TSC_HZ=$2
fi
NANAMI_SCOPE_UTD=1 NANAMI_LINUX_UNSUPPORTED_TRACE=1 cargo build --locked --manifest-path apps/alter/linux/Cargo.toml \
  --target "$PWD/targets/x86_64/x86_64-unknown-a9n.json" -Z json-target-spec \
  -Z build-std=core,alloc,compiler_builtins -Z build-std-features=compiler-builtins-mem \
  --features embedded-receiver,syscall-scope --release
cp "$CARGO_TARGET_DIR/x86_64-unknown-a9n/release/alter-linux" "$dir/alter-scope"
# The optimizer can inline the short PR_SET_NAME comparison as immediates.
grep -aqF '[alter.scope-event]' "$dir/alter-scope"
