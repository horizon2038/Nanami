#!/bin/bash
# Compile only the diagnostic server in the disposable Nanami build catalogue.
set -euo pipefail
dir=$(realpath "$1")
cd "$dir/src/nanami/servers"
export CARGO_TARGET_DIR="$PWD/target" CARGO_NET_OFFLINE=true SOURCE_DATE_EPOCH=1797512400
export NANAMI_UTD_IMAGE="$CARGO_TARGET_DIR/x86_64-unknown-none/release/utd-receiver"
export CARGO_ENCODED_RUSTFLAGS="-C"$'\037'"link-arg=-T$PWD/targets/x86_64/linker/nanami_user.ld"
unset RUSTFLAGS
NANAMI_SCOPE_UTD=1 NANAMI_LINUX_UNSUPPORTED_TRACE=1 NANAMI_ALTER_PROFILE=1 cargo build --manifest-path apps/alter/linux/Cargo.toml \
  --target "$PWD/targets/x86_64/x86_64-unknown-a9n.json" -Z json-target-spec \
  -Z build-std=core,alloc,compiler_builtins -Z build-std-features=compiler-builtins-mem \
  --features embedded-receiver --release
cp "$CARGO_TARGET_DIR/x86_64-unknown-a9n/release/alter-linux" "$dir/alter-profile"
grep -aqF '[alter.profile]' "$dir/alter-profile"
printf '%s\n' '{"NANAMI_SCOPE_UTD":"1","NANAMI_ALTER_PROFILE":"1","NANAMI_LINUX_UNSUPPORTED_TRACE":"1"}' > "$dir/profile-env.json"
