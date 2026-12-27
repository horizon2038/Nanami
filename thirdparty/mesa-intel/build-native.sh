#!/usr/bin/env bash
# Build the two private Nanami ICD archives without changing the host ICDs.
set -euo pipefail
if (( $# != 5 )); then
    echo "Usage: $0 MESA.tar.xz VIRGLRENDERER.tar.bz2 LIBDRM.tar.xz MUSL.tar.gz OUTPUT" >&2
    exit 2
fi
here=$(cd "$(dirname "$0")" && pwd)
for tool in python3 meson ninja zig clang ld.lld llvm-ar llvm-strip llvm-ranlib llvm-objcopy pkg-config glslangValidator readelf objdump make; do
    command -v "$tool" >/dev/null || { echo "Missing $tool" >&2; exit 1; }
done
if [[ $(zig version) != 0.14.1 ]]; then
    echo "This build uses Zig 0.14.1 and its matching libc++ sources" >&2
    exit 1
fi
export JOBS=${JOBS:-3}
case "$JOBS" in ''|*[!0-9]*|0) echo 'JOBS must be positive' >&2; exit 2;; esac
export PYTHONDONTWRITEBYTECODE=1
mkdir -p "$5"
out=$(realpath "$5")
if [[ "$out" == *"'"* || "$out" == *$'\n'* ]]; then
    echo "Choose a path representable in a Meson cross file" >&2
    exit 2
fi
export TMPDIR="$out/tmp" XDG_CACHE_HOME="$out/cache"
export ZIG_LOCAL_CACHE_DIR="$out/zig-cache"
export ZIG_GLOBAL_CACHE_DIR="${ZIG_GLOBAL_CACHE_DIR:-$out/zig-global-cache}"
mkdir -p "$TMPDIR" "$XDG_CACHE_HOME"
unpack_source() {
    local path=$1 digest=$2 dir=$3
    printf '%s  %s\n' "$digest" "$path" | sha256sum -c -
    if [[ -f "$dir/.nanami-source" && $(cat "$dir/.nanami-source") == "$digest" ]]; then
        return
    fi
    # An existing, unrelated or incomplete source tree is never replaced.
    mkdir "$dir"
    tar -xf "$path" --no-same-owner --strip-components=1 -C "$dir"
    printf '%s\n' "$digest" > "$dir/.nanami-source"
}
unpack_source "$1" ddb7443d328e89aa45b4b6b80f077bf937f099daeca8ba48cabe32aab769e134 "$out/mesa"
unpack_source "$3" ac36293f61ca4aafaf4b16a2a7afff312aa4f5c37c9fbd797de9e3c0863ca379 "$out/libdrm"
unpack_source "$4" a9a118bbe84d8764da0ea0d28b3ab3fae8477fc7e4085d90102b8596fc7c75e4 "$out/musl"

# Mesa requires native generators when cross compiling. Build from the
# identical pinned source unless the caller supplied a matching tool tree.
host=${NANAMI_MESA_TOOLS:-"$out/host"}
if [[ -z ${NANAMI_MESA_TOOLS:-} ]]; then
    meson setup "$host" "$out/mesa" --wrap-mode=nodownload --buildtype=release \
        -Dplatforms= -Dgallium-drivers= -Dtools= -Dvulkan-drivers=intel,intel_hasvk \
        -Dintel-rt=disabled -Dllvm=enabled -Dglx=disabled -Degl=disabled -Dgbm=disabled \
        -Dshared-glapi=disabled -Dgles1=disabled -Dgles2=disabled -Dopengl=false \
        -Dbuild-tests=false -Dvideo-codecs= -Dvalgrind=disabled -Doptimization=2 -Db_ndebug=true
    ninja -C "$host" -j"$JOBS" src/compiler/clc/mesa_clc src/compiler/spirv/vtn_bindgen2
fi
host=$(realpath "$host")
for path in src/compiler/clc/mesa_clc src/compiler/spirv/vtn_bindgen2; do
    [[ -x "$host/$path" ]] || { echo "Missing generator $host/$path" >&2; exit 1; }
done
export PATH="$host/src/compiler/clc:$host/src/compiler/spirv:$PATH"
sysroot="$out/sysroot"
mkdir -p "$sysroot"/{lib/pkgconfig,include,bin}
unset CPATH C_INCLUDE_PATH CPLUS_INCLUDE_PATH LIBRARY_PATH PKG_CONFIG_PATH
export PKG_CONFIG_LIBDIR="$sysroot/lib/pkgconfig"
cat > "$sysroot/cross.ini" <<INI
[binaries]
c = ['zig', 'cc', '-target', 'x86_64-linux-musl', '-fno-sanitize=all', '-fno-stack-protector', '-femulated-tls', '-mno-red-zone']
cpp = ['zig', 'c++', '-target', 'x86_64-linux-musl', '-fno-sanitize=all', '-fno-stack-protector', '-femulated-tls', '-mno-red-zone', '-fno-exceptions', '-fno-rtti']
ar = 'llvm-ar'
strip = 'llvm-strip'
pkg-config = 'pkg-config'
[host_machine]
system = 'linux'
cpu_family = 'x86_64'
cpu = 'x86_64'
endian = 'little'
[properties]
needs_exe_wrapper = true
pkg_config_libdir = '$sysroot/lib/pkgconfig'
[built-in options]
b_ndebug = 'true'
default_library = 'static'
libdir = 'lib'
optimization = '2'
debug = false
prefix = '$sysroot'
INI

# These tools execute on the build host. Mesa's target code and private
# C/C++ runtime never depend on a host Vulkan driver or Linux dynamic loader.
cross=(--cross-file "$sysroot/cross.ini" --wrap-mode=nodownload)
meson setup "$out/drm-build" "$out/libdrm" "${cross[@]}" \
    -Dauto_features=disabled -Dtests=false -Dinstall-test-programs=false -Dudev=false
ninja -C "$out/drm-build" -j"$JOBS" install
sh "$here/native/build-musl.sh" "$out/musl" "$sysroot/musl"
python3 "$here/../venus/renderer/build.py" "$2" "$out/venus" --native -j "$JOBS"
cp "$out/venus/renderer.o" "$sysroot/lib/nanami-venus-renderer.o"

meson setup "$out/build" "$out/mesa" "${cross[@]}" --buildtype=release \
    -Dplatforms= -Dgallium-drivers= -Dtools= -Dvulkan-drivers=intel,intel_hasvk \
    -Dintel-rt=disabled -Dllvm=disabled -Dmesa-clc=system \
    -Dglx=disabled -Degl=disabled -Dgbm=disabled -Dshared-glapi=disabled \
    -Dgles1=disabled -Dgles2=disabled -Dopengl=false -Dbuild-tests=false \
    -Dexpat=disabled -Dxmlconfig=disabled -Dzlib=disabled -Dzstd=disabled \
    -Dshader-cache=disabled -Dvideo-codecs= -Dvalgrind=disabled
python3 "$here/build.py" "$out/build" --native "$sysroot"
printf 'NANAMI_INTEL_MESA=%q\n' "$out/build/nanami"
