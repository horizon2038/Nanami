#!/usr/bin/env python3
"""Build static FreeBSD GPU tests from the same Mesa tree for Vulkan and GL."""

import argparse
import hashlib
import os
from pathlib import Path
import shlex
import subprocess

HERE = Path(__file__).resolve().parent
THIRD_PARTY = HERE.parents[1] / "thirdparty"
MESA = "ddb7443d328e89aa45b4b6b80f077bf937f099daeca8ba48cabe32aab769e134"
LIBDRM = "45ba9983b51c896406a3d654de81d313b953b76e6391e2797073d543c5f617d5"
ICD = "src/virtio/vulkan/libvulkan_virtio.so"
EGL = "src/egl/libEGL.so.1.0.0"
GL = "src/mesa/glapi/es2api/libGLESv2.so.2.0.0"


def run(*args, **kwargs):
    subprocess.run(args, check=True, **kwargs)


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def extract(archive, expected, source, patches=()):
    if digest(archive) != expected:
        raise SystemExit(f"Unexpected SHA-256 for {archive}")
    stamp = source / ".nanami-source"
    key = "\n".join([expected, *map(digest, patches)])
    if source.exists():
        if not stamp.is_file() or stamp.read_text() != key:
            raise SystemExit(f"Use a fresh output directory. Source mismatch at {source}")
        return
    source.mkdir()
    run("tar", "-xf", archive, "--strip-components=1", "-C", source)
    for patch in patches:
        run("patch", "--batch", "--fuzz=0", "-p1", "-i", patch, cwd=source)
    stamp.write_text(key)


def objects(build, targets):
    # Meson always produces DSOs for ICDs and EGL. Reuse its PIC objects,
    # including whole-archive entry point tables, to link one static binary.
    # Recursively include the Gallium and GBM link inputs exactly once.
    inputs = {}
    visited = set()

    def visit(target):
        if target in visited:
            return
        visited.add(target)
        lines = subprocess.check_output(
            ["ninja", "-t", "commands", target], cwd=build, text=True)
        command = shlex.split(lines.splitlines()[-1])
        if command[command.index("-o") + 1] != target:
            raise SystemExit(f"No final Mesa link for {target}")
        whole = False
        for arg in command:
            if arg == "-Wl,--whole-archive":
                whole = True
            elif arg == "-Wl,--no-whole-archive":
                whole = False
            elif arg.endswith((".o", ".a")):
                inputs[arg] = whole or inputs.get(arg, False)
            elif arg.startswith("src/") and ".so" in arg and arg != target:
                visit(arg)

    for target in targets:
        visit(target)
    return ["-Wl,--start-group", "-Wl,--whole-archive",
            *(path for path, whole in inputs.items() if whole), "-Wl,--no-whole-archive",
            *(path for path, whole in inputs.items() if not whole), "-Wl,--end-group"]


def link(out, sdk, src, build, cc):
    probe = HERE.parents[1] / "nanami/servers/core-services/intel-graphics-server/mesa/native"
    flags = [*cc, "-O2", "-std=c11", f"-I{probe}", f"-I{out}", f"-I{src}/include",
             f"-I{sdk}/include", f"-I{sdk}/include/libdrm"]
    run(*flags, "-Wall", "-Wextra", "-Werror", "-fuse-ld=lld", "-static",
        "-Wl,-z,separate-loadable-segments", HERE / "freebsd-threads.c", "-lpthread",
        "-o", out / "thr-bsd")
    for stage in ("triangle.vert", "triangle.frag", "verify.comp"):
        name = stage.split(".")[-1]
        run("glslangValidator", "-V", "--vn", name, "-o", out / f"{name}.h", HERE / stage)
    run(*flags, "-c", probe / "probe.c", "-o", out / "probe.o")
    run(*flags, "-Wall", "-Wextra", "-Werror", "-c", HERE / "freebsd-vulkan.c",
        "-o", out / "vk.o")
    # The generated ES dispatch stubs provide the subset of common GL entry
    # points used by zink.c. The test requests an OpenGL 3.3 core EGL context.
    run(*flags, "-Wall", "-Wextra", "-Werror", "-DNANAMI_FREEBSD_STATIC", "-DEGL_NO_X11",
        "-c", HERE / "zink.c", "-o", out / "gl.o")
    for app, inputs, targets in (("vk-bsd", ["vk.o", "probe.o"], [ICD]),
                                 ("gl-bsd", ["gl.o"], [ICD, EGL, GL])):
        run(*cc, "-fuse-ld=lld", "-static", "-Wl,-z,separate-loadable-segments,--gc-sections",
            "-o", out / app, *(out / obj for obj in inputs), *objects(build, targets),
            "-lpthread", "-lm", "-lc++", cwd=build)
        print(out / app)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("sysroot", type=Path, help="extracted FreeBSD 14.4 amd64 base.txz")
    parser.add_argument("libdrm", type=Path, help="libdrm-2.4.131.tar.xz")
    parser.add_argument("mesa", type=Path, help="mesa-26.0.3.tar.xz")
    parser.add_argument("out", type=Path)
    parser.add_argument("-j", type=int, default=2)
    args = parser.parse_args()
    out, root = args.out.resolve(), args.sysroot.resolve()
    out.mkdir(exist_ok=True, parents=True)
    resources, = (root / "usr/lib/clang").glob("*/include/immintrin.h")
    flags = ["--target=x86_64-unknown-freebsd14.4", f"--sysroot={root}",
             "-resource-dir", str(resources.parents[1])]
    for name in ("CPATH", "C_INCLUDE_PATH", "CPLUS_INCLUDE_PATH", "LIBRARY_PATH", "PKG_CONFIG_PATH"):
        os.environ.pop(name, None)
    sdk = out / "sdk"
    pkgconfig = sdk / "lib/pkgconfig"
    os.environ["PKG_CONFIG_LIBDIR"] = str(pkgconfig)
    drm, source = out / "libdrm", out / "mesa"
    extract(args.libdrm, LIBDRM, drm)
    patches = [THIRD_PARTY / "venus" / f"mesa-26.0.3-{suffix}.patch"
               for suffix in ("cpu-wsi", "supervised-blobs", "blob-buffers", "feedback",
                              "freebsd-static")]
    extract(args.mesa, MESA, source, patches)
    cross = out / "freebsd.ini"
    config = f"""[binaries]
c = {["clang", *flags]!r}
cpp = {["clang++", *flags]!r}
ar = 'llvm-ar'
strip = 'llvm-strip'
pkg-config = 'pkg-config'
[host_machine]
system = 'freebsd'
cpu_family = 'x86_64'
cpu = 'x86_64'
endian = 'little'
[properties]
needs_exe_wrapper = true
pkg_config_libdir = '{pkgconfig}'
[built-in options]
prefix = '{sdk}'
libdir = 'lib'
default_library = 'static'
c_link_args = ['-fuse-ld=lld']
cpp_link_args = ['-fuse-ld=lld']
"""
    if cross.exists() and cross.read_text() != config:
        raise SystemExit("Use a fresh output directory for a different FreeBSD sysroot")
    if not cross.exists():
        cross.write_text(config)
    setup = ["meson", "setup", "--cross-file", cross, "--wrap-mode=nodownload",
             "--buildtype=release"]
    jobs = f"-j{args.j}"
    drm_build = out / "drm-build"
    if not (drm_build / "build.ninja").exists():
        run(*setup, drm_build, drm, "-Dauto_features=disabled", "-Dtests=false")
    run("ninja", "-C", drm_build, jobs)
    run("meson", "install", "-C", drm_build, "--only-changed", "--no-rebuild")
    build = out / "mesa-build"
    if not (build / "build.ninja").exists():
        run(*setup, build, source, "-Dc_args=-DNANAMI_STATIC_VENUS", "-Dplatforms=",
            "-Dgallium-drivers=zink", "-Dvulkan-drivers=virtio", "-Dglx=disabled",
            "-Degl=enabled", "-Dgbm=enabled", "-Dllvm=disabled", "-Dshared-glapi=enabled",
            "-Dgles1=disabled", "-Dgles2=enabled", "-Dopengl=true", "-Dbuild-tests=false",
            "-Dvideo-codecs=", "-Dvalgrind=disabled", "-Dxmlconfig=disabled", "-Dexpat=disabled",
            "-Dzlib=disabled", "-Dzstd=disabled", "-Dshader-cache=disabled",
            "-Db_ndebug=true", "-Doptimization=2")
    # Do not link intermediate DSOs. In a static build Zink resolves
    # the ICD entry points at the final application link.
    targets = objects(build, [ICD, EGL, GL])
    run("ninja", "-C", build, jobs,
        *(arg for arg in targets if arg.endswith((".a", ".o")) and not Path(arg).is_absolute()))
    link(out, sdk, source, build, ["clang", *flags])


if __name__ == "__main__":
    main()
