#!/usr/bin/env python3
"""Assemble a pinned Tiny Core userspace and an explicit Alter boot profile.

No root privileges, Linux kernel, host chroot, mount, or device nodes are needed.
Network inputs are the pinned rootfs and optional official TCZ desktop graph.
"""
import argparse
from dataclasses import dataclass
import gzip
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import shutil
import stat
import subprocess
import tempfile
import urllib.request

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
VERSION = "17.1"
URL = "https://distro.ibiblio.org/tinycorelinux/17.x/x86_64/release/distribution_files/rootfs64.gz"
SHA256 = "4eff7d1c521a77f00da07c56dd80d2c9ca4d667bf0919bcb7f05f86bf663a6ae"
MAX_ARCHIVE = 16 * 1024 * 1024
MAX_UNPACKED = 64 * 1024 * 1024


@dataclass
class Entry:
    name: str
    mode: int
    data: bytes
    inode: tuple
    links: int


def archive_entries(compressed):
    """Validate the entire newc archive before touching the output filesystem."""
    with gzip.GzipFile(fileobj=compressed) as stream:
        data = stream.read(MAX_UNPACKED + 1)
    if len(data) > MAX_UNPACKED:
        raise ValueError("rootfs exceeds the unpacked size limit")
    offset = 0
    entries = {}
    while offset + 110 <= len(data):
        header = data[offset:offset + 110]
        if header[:6] != b"070701":
            raise ValueError("expected a newc cpio header")
        fields = [int(header[i:i + 8], 16) for i in range(6, 110, 8)]
        ino, mode, _, _, links, _, size, major, minor, _, _, namesize, _ = fields
        begin = offset + 110
        end = begin + namesize
        if namesize < 1 or end > len(data) or data[end - 1] != 0:
            raise ValueError("invalid cpio pathname")
        name = data[begin:end - 1].decode("utf-8")
        begin = (end + 3) & ~3
        end = begin + size
        if end > len(data):
            raise ValueError("truncated cpio contents")
        if name == "TRAILER!!!":
            if any(data[(end + 3) & ~3:]):
                raise ValueError("unexpected data after cpio trailer")
            break
        while name.startswith("./"):
            name = name[2:]
        if name not in ("", "."):
            if name.startswith("/") or "\0" in name or any(
                part in ("", ".", "..") for part in name.split("/")
            ):
                raise ValueError(f"unsafe archive pathname: {name!r}")
            if name in entries:
                raise ValueError(f"duplicate archive pathname: {name}")
            entries[name] = Entry(name, mode, data[begin:end], (major, minor, ino), links)
        offset = (end + 3) & ~3
    else:
        raise ValueError("missing cpio trailer")
    for name in entries:
        for parent in PurePosixPath(name).parents:
            entry = entries.get(str(parent))
            if entry is not None and not stat.S_ISDIR(entry.mode):
                raise ValueError(f"archive traverses a non-directory: {name}")
    return entries


def unpack(entries, destination):
    """Links are created last, so no archive write follows a guest symlink."""
    destination.mkdir()
    skipped = []
    hardlinks = {}
    for entry in entries.values():
        if stat.S_ISREG(entry.mode) and entry.links > 1:
            group = hardlinks.setdefault(entry.inode, [])
            group.append(entry)
    payloads = {}
    for inode, group in hardlinks.items():
        bodies = [entry.data for entry in group if entry.data]
        if len(bodies) > 1 and any(body != bodies[0] for body in bodies):
            raise ValueError("conflicting hardlink contents")
        payloads[inode] = bodies[0] if bodies else b""
    for entry in sorted(entries.values(), key=lambda e: (e.name.count("/"), e.name)):
        path = destination / entry.name
        if stat.S_ISDIR(entry.mode):
            path.mkdir(parents=True, exist_ok=True)
            path.chmod(stat.S_IMODE(entry.mode) & 0o1777)
        elif stat.S_ISREG(entry.mode):
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(payloads.get(entry.inode, entry.data))
            # Do not install setuid executables on the build host. Some upstream
            # setuid binaries are execute-only: the packager must read them.
            path.chmod((stat.S_IMODE(entry.mode) & 0o777) | 0o400)
        elif not stat.S_ISLNK(entry.mode):
            # Alter owns /dev. Never mknod or pretend host files are devices.
            if not entry.name.startswith("dev/"):
                raise ValueError(f"unsupported special archive member: {entry.name}")
            skipped.append(entry.name)
    for entry in entries.values():
        if stat.S_ISLNK(entry.mode):
            target = entry.data.decode("utf-8")
            if not target or "\0" in target:
                raise ValueError(f"invalid link: {entry.name}")
            path = destination / entry.name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.symlink_to(target)
    return sorted(skipped)


def acquire(archive):
    if archive is not None:
        data = archive.read_bytes()
    else:
        cache = HERE / "downloads" / f"rootfs64-{VERSION}.gz"
        if cache.exists():
            data = cache.read_bytes()
        else:
            print(f"Downloading {URL}", flush=True)
            with urllib.request.urlopen(URL, timeout=60) as stream:
                data = stream.read(MAX_ARCHIVE + 1)
            if len(data) > MAX_ARCHIVE or hashlib.sha256(data).hexdigest() != SHA256:
                raise ValueError("download checksum/size mismatch; no files extracted")
            cache.parent.mkdir(parents=True, exist_ok=True)
            cache.write_bytes(data)
    if len(data) > MAX_ARCHIVE or hashlib.sha256(data).hexdigest() != SHA256:
        raise ValueError("rootfs checksum/size mismatch; no files extracted")
    # A local --archive also seeds the pinned cache for subsequent rebuilds.
    if archive is not None:
        cache = HERE / "downloads" / f"rootfs64-{VERSION}.gz"
        cache.parent.mkdir(parents=True, exist_ok=True)
        if not cache.exists():
            cache.write_bytes(data)
    return data


def configuration(smoke=False, graphical=False):
    args = ["/bin/busybox", "sh", "/init"]
    if smoke:
        args.append("--smoke")
    if graphical:
        args.append("--desktop")
    return {
        "ociVersion": "1.3.0",
        "root": {"path": "../tinycore/rootfs", "readonly": False},
        "process": {
            "terminal": False,
            "user": {"uid": 0, "gid": 0},
            "args": args,
            "env": ["PATH=/bin:/sbin:/usr/bin:/usr/sbin:/opt/nanami:/opt/nanami/bin", "HOME=/root", "USER=root",
                    "TERM=nanami-256color", "LANG=C", "LC_ALL=C"],
            "cwd": "/",
        },
        "annotations": {"io.nanami.tinycore.profile": "alter-desktop-v1" if graphical else "alter-console-v1",
                        "io.nanami.graphics": str(graphical).lower()},
    }


def install_shared_linux(root, source):
    """Keep local payloads separate from the distribution's commands and libc."""
    source = Path(source)
    if source.is_symlink() or not source.is_dir():
        raise ValueError(f"Linux payload source must be a real directory: {source}")
    if root.is_symlink() or not root.is_dir():
        raise ValueError("Linux payload root must be a real directory")
    destination = root
    for name in ("opt", "nanami"):
        destination = destination / name
        if destination.is_symlink():
            raise ValueError(f"Linux payload destination traverses a symlink: {destination}")
        destination.mkdir(exist_ok=True)
    installed, links = {}, {}

    def copy_tree(directory, target_directory):
        for path in sorted(directory.iterdir()):
            relative = str(path.relative_to(source))
            target = target_directory / path.name
            if target.exists() or target.is_symlink():
                raise ValueError(f"duplicate shared Linux destination: {relative}")
            if path.is_symlink():
                link = path.readlink()
                target.symlink_to(link)
                links[relative] = str(link)
            elif path.is_dir():
                target.mkdir()
                copy_tree(path, target)
                target.chmod(stat.S_IMODE(path.stat().st_mode) & 0o777)
            elif path.is_file():
                data = path.read_bytes()
                if data.startswith(b"\x7fELF"):
                    if len(data) < 20 or data[:6] != b"\x7fELF\x02\x01":
                        raise ValueError(f"Linux payload must use little-endian ELF64: {path}")
                    if int.from_bytes(data[18:20], "little") != 62:
                        raise ValueError(f"Linux payload must use x86-64: {path}")
                target.write_bytes(data)
                target.chmod(stat.S_IMODE(path.stat().st_mode) & 0o777)
                installed[relative] = {"path": "/" + str(target.relative_to(root)),
                                       "sha256": hashlib.sha256(data).hexdigest()}
            else:
                raise ValueError(f"Linux payload must be a file, directory or symlink: {path}")

    copy_tree(source, destination)
    return {"files": installed, "symlinks": links}


def assemble(archive, rebuild=False, graphical=False, offline=False, output=None, shared_linux_dir=None):
    import io
    entries = archive_entries(io.BytesIO(archive))
    release = entries.get("etc/os-release")
    if release is None or f"VERSION_ID={VERSION}".encode() not in release.data:
        raise ValueError("unexpected Tiny Core release")
    output = Path(output) if output is not None else HERE / ("build-desktop" if graphical else "build")
    if output.resolve() in (Path("/"), Path.home().resolve(), REPO.resolve(), HERE.resolve()):
        raise ValueError("output must be a dedicated generated build directory")
    if output.is_symlink():
        raise ValueError("build/ must not be a symlink")
    if output.exists() and not rebuild:
        raise ValueError("build/ already exists; use --rebuild to replace generated files")
    if output.exists() and not (output / "manifest.json").is_file():
        raise ValueError("refusing to replace an unrecognized build directory")
    output.parent.mkdir(parents=True, exist_ok=True)
    staging = Path(tempfile.mkdtemp(prefix=".tinycore-", dir=output.parent))
    try:
        upstream = staging / "upstream"
        skipped = unpack(entries, upstream)
        overlay = staging / "overlay"
        bundle = overlay / "tinycore"
        bundle.mkdir(parents=True)
        guest = bundle / "rootfs"
        shutil.copytree(upstream, guest, symlinks=True)
        # The upstream init normally populates this empty file using DHCP.
        # Alter supplies DNS through its resolver fallback instead.
        resolver = guest / "etc/resolv.conf"
        if resolver.is_file() and not resolver.is_symlink() and resolver.stat().st_size == 0:
            resolver.unlink()
        desktop_lock = None
        profile_links = {}
        profile_helpers = {}
        if graphical:
            import desktop
            desktop_lock = desktop.install(guest, offline)
            profile_links = desktop.configure_links(guest)
            profile_helpers = desktop.build_readiness(guest)
        profile = HERE / "profile"
        changes = []
        for source in sorted(profile.rglob("*")):
            if source.is_file():
                relative = source.relative_to(profile)
                target = guest / relative
                target.parent.mkdir(parents=True, exist_ok=True)
                if target.is_symlink():
                    raise ValueError(f"profile would overwrite a symlink: {relative}")
                shutil.copyfile(source, target)
                mode = 0o644
                if source.read_bytes().startswith(b"#!"):
                    mode = 0o755
                target.chmod(mode)
                changes.append(str(relative))
        shared_linux = None
        if shared_linux_dir is not None:
            shared_linux = install_shared_linux(guest, shared_linux_dir)
        for name, smoke in [("tinycore", False), ("tinycore-smoke", True)]:
            directory = overlay / name
            directory.mkdir(exist_ok=True)
            (directory / "config.json").write_text(json.dumps(configuration(smoke), indent=2) + "\n")
        if graphical:
            loader_caches = desktop.build_loader_cache(guest)
            font_caches = desktop.build_font_cache(guest)
            directory = overlay / "tinycore-desktop"
            directory.mkdir()
            (directory / "config.json").write_text(json.dumps(configuration(graphical=True), indent=2) + "\n")
        manifest = {"version": VERSION, "url": URL, "sha256": SHA256,
                    "profile": "alter-console-v1", "overlaid_files": changes,
                    "omitted_device_nodes": skipped,
                    "entry": ["/bin/busybox", "sh", "/init"]}
        if shared_linux is not None:
            manifest["shared_linux"] = shared_linux
        if desktop_lock is not None:
            manifest["loader_caches"] = loader_caches
            manifest["font_caches"] = font_caches
            manifest["desktop"] = desktop_lock
            manifest["profile_symlinks"] = profile_links
            manifest["profile_helpers"] = profile_helpers
        (staging / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
        if output.exists():
            shutil.rmtree(output)
        staging.rename(output)
    finally:
        if staging.exists():
            shutil.rmtree(staging)
    print(f"Tiny Core {VERSION} assembled at {output}", flush=True)
    return output


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--archive", type=Path, help="use a local checksum-pinned rootfs64.gz")
    parser.add_argument("--rebuild", action="store_true", help="replace only this generated build/")
    parser.add_argument("--image", action="store_true", help="also build a separate Nanami boot disk")
    parser.add_argument("--desktop", action="store_true", help="include the pinned Xfbdev/FLWM desktop in build-desktop/")
    parser.add_argument("--with-tests", action="store_true", help="with --image, include the native integration probe")
    parser.add_argument("--with-launch-rtt", action="store_true",
                        help="with desktop tests, include post-ping raw/Xlib round-trip diagnostics")
    parser.add_argument("--offline", action="store_true", help="use cached/local archive and Cargo dependencies only")
    parser.add_argument("--output-dir", type=Path, help="assemble a separate build without replacing an existing disk")
    parser.add_argument("--size-mib", type=int, help="rootfs capacity (desktop: 256 MiB; console: 128 MiB)")
    linux = parser.add_mutually_exclusive_group()
    linux.add_argument("--shared-linux-dir", "--linux-bin-dir", type=Path,
                       help="tree for /opt/nanami (default: repository shared-linux/)")
    linux.add_argument("--no-shared-linux", "--no-linux-bins", action="store_true", help="omit the shared Linux tree")
    args = parser.parse_args()
    if args.with_launch_rtt and not (args.desktop and args.image and args.with_tests):
        parser.error("--with-launch-rtt requires --desktop --image --with-tests")
    if args.with_tests and not args.image:
        parser.error("--with-tests requires --image")
    size_mib = args.size_mib
    if size_mib is None:
        size_mib = 128
        if args.desktop:
            size_mib = 256
    if size_mib < 32:
        parser.error("--size-mib must be at least 32")
    if args.offline and args.archive is None and not (HERE / "downloads" / f"rootfs64-{VERSION}.gz").is_file():
        parser.error("--offline requires --archive or a cached download")
    shared_linux_dir = None
    if not args.no_shared_linux:
        shared_linux_dir = args.shared_linux_dir
        if shared_linux_dir is None:
            shared_linux_dir = Path(os.environ.get("LINUX_BIN_DIR", str(REPO / "shared-linux")))
            if "LINUX_BIN_DIR" not in os.environ and not shared_linux_dir.exists():
                shared_linux_dir = None
    output = assemble(acquire(args.archive), args.rebuild, args.desktop, args.offline,
                      args.output_dir, shared_linux_dir=shared_linux_dir)
    if args.image:
        cargo = os.environ.get("CARGO", "cargo")
        extra = ["--offline"] if args.offline else []
        payload = []
        if args.with_tests:
            shared_test = output / "overlay/tinycore/rootfs/usr/local/bin/nanami-shared-toolchain-test"
            shutil.copyfile(REPO / "tests/alter-linux/shared-toolchain.sh", shared_test)
            shared_test.chmod(0o755)
            config = configuration()
            config["process"]["args"] = ["/bin/busybox", "sh", "/usr/local/bin/nanami-shared-toolchain-test"]
            bundle = output / "overlay/tinycore-shared-test"
            bundle.mkdir()
            (bundle / "config.json").write_text(json.dumps(config, indent=2) + "\n")
            if args.desktop:
                import desktop
                if args.with_launch_rtt:
                    desktop.build_window_observer(output / "overlay/tinycore/rootfs", steady_rtt=True)
                else:
                    desktop.build_window_observer(output / "overlay/tinycore/rootfs")
                # Check before any desktop client can regenerate a missing or
                # invalid cache. This helper and entry wrapper are test-only.
                desktop.build_xlib_tool(
                    output / "overlay/tinycore/rootfs", HERE / "tools/check-font-cache.c",
                    "usr/local/bin/nanami-check-font-cache",
                    runtime_libraries=("usr/local/lib/libfontconfig.so.1", "lib/libc.so.6"))
                config_path = output / "overlay/tinycore-desktop/config.json"
                config = json.loads(config_path.read_text())
                config["process"]["args"] = ["/bin/busybox", "sh", "-c",
                    "LD_LIBRARY_PATH=/usr/local/lib:/lib /usr/local/bin/nanami-check-font-cache "
                    "&& exec /bin/busybox sh /init --desktop"]
                config_path.write_text(json.dumps(config, indent=2) + "\n")
                for name, source in [("nanami-desktop-test", "desktop-apps.sh"),
                                     ("nanami-desktop-links-test", "desktop-links.sh")]:
                    script = output / "overlay/tinycore/rootfs/usr/local/bin" / name
                    shutil.copyfile(REPO / "tests/alter-linux" / source, script)
                    script.chmod(0o755)
            for name, define, source in [("nanami-chmod", [], "chmod.c"),
                                         ("nanami-drm", [], "drm.c"),
                                         ("nanami-chmod-readonly", ["-DCHMOD_READONLY"], "chmod.c"),
                                         ("nanami-procfs", [], "procfs.c"),
                                         ("nanami-desktop-syscalls", [], "desktop-syscalls.c"),
                                         ("nanami-desktop-performance", [], "desktop-performance.c"),
                                         ("nanami-desktop-pointer", [], "desktop-pointer.c"),
                                         ("nanami-namespace", [], "namespace.c"),
                                         ("nanami-process-performance", [], "process-performance.c"),
                                         ("nanami-cap-seal", [], "capability-sealing.c"),
                                         ("nanami-exec-cache", [], "exec-cache.c"),
                                         ("nanami-file-mapping", [], "file-mapping.c"),
                                         ("nanami-syscall-scope", [], "syscall-scope.c")]:
                binary = output / "overlay/tinycore/rootfs/bin" / name
                extra_sources = []
                if source == "desktop-syscalls.c":
                    extra_sources.append(str(REPO / "tests/alter-linux/desktop-syscalls-x86_64.S"))
                elif source == "capability-sealing.c":
                    extra_sources.append(str(REPO / "tests/alter-linux/capability-sealing-x86_64.S"))
                elif source == "file-mapping.c":
                    extra_sources.append(str(REPO / "tests/alter-linux/threads-x86_64.S"))
                subprocess.run([os.environ.get("CC", "clang"), "--target=x86_64-unknown-linux-gnu",
                                "-fuse-ld=lld", "-nostdlib", "-static", "-ffreestanding", "-fno-builtin",
                                "-fno-stack-protector", "-mno-sse", "-mno-sse2", "-mno-red-zone",
                                "-O2", "-Wall", "-Wextra", "-Werror", "-Wl,-e,_start,--image-base=0x400000",
                                *define, str(REPO / "tests/alter-linux" / source),
                                str(REPO / "tests/alter-linux/signals-x86_64.S"),
                                *extra_sources,
                                "-o", str(binary)], check=True)
                config = configuration(graphical=source == "drm.c")
                config["process"]["args"] = [f"/bin/{name}"]
                config["root"]["readonly"] = bool(define)
                bundle = output / "overlay" / name
                bundle.mkdir()
                (bundle / "config.json").write_text(json.dumps(config, indent=2) + "\n")
            network = configuration()
            network["process"]["args"] = ["/bin/busybox", "sh", "-ec",
                "cat /etc/resolv.conf > /tmp/network-resolver; "
                "/bin/ping -c 1 -W 5 10.0.2.2 > /tmp/network-ping; "
                "/usr/bin/nslookup example.com > /tmp/network-dns"]
            bundle = output / "overlay/nanami-network"
            bundle.mkdir()
            (bundle / "config.json").write_text(json.dumps(network, indent=2) + "\n")
            target = REPO / "nanami/servers/targets/x86_64/x86_64-unknown-a9n.json"
            environment = os.environ.copy()
            environment["CARGO_TARGET_DIR"] = str(output / "probe-target")
            environment.pop("RUSTFLAGS", None)
            environment["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join([
                "-C", f"link-arg=-T{target.parent / 'linker/nanami_user.ld'}"])
            subprocess.run([cargo, "build", "--manifest-path", str(REPO / "tests/negoto/guest/Cargo.toml"),
                            "--target", str(target), "-Zjson-target-spec",
                            "-Zbuild-std=core,alloc,compiler_builtins",
                            "-Zbuild-std-features=compiler-builtins-mem", "--release", *extra],
                           cwd=REPO, env=environment, check=True)
            payload = ["--linux-bin", str(output / "probe-target/x86_64-unknown-a9n/release/negoto-smoke")]
            # Keep the RAM-lifetime regression separate from frozen performance
            # probes when assembling a private before/after test image.
            native_tests = output / "overlay/bin"
            native_tests.mkdir(exist_ok=True)
            shutil.copyfile(output / "probe-target/x86_64-unknown-a9n/release/negoto-smoke",
                            native_tests / "ram-share-smoke")
            (native_tests / "ram-share-smoke").chmod(0o755)
        subprocess.run([cargo, "xtask", "build", "--skip-cpp", "--no-linux-bins", *payload,
                        "--linux-rootfs-dir", str(output / "overlay"), "--size-mib", str(size_mib),
                        "--rootfs", str(output / "rootfs.img"),
                        "--output-image", str(output / "nanami-tinycore.img"), *extra],
                       cwd=REPO, check=True)


if __name__ == "__main__":
    main()
