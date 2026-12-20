#!/usr/bin/env python3
"""Build a Debian trixie userspace with mmdebstrap, then package it for negoto.

Bootstrap runs natively on Linux or in a disposable amd64 Docker container on
macOS. Archive import and Nanami disk packaging run on the host in both cases.
"""
import argparse
import copy
import hashlib
import importlib.util
import json
import os
from pathlib import Path, PurePosixPath
import platform
import shlex
import shutil
import subprocess
import sys
import tarfile
import tempfile
import uuid
import xml.etree.ElementTree as ET

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
SUITE = "trixie"
DEFAULT_MIRROR = "https://deb.debian.org/debian"
PACKAGES = ["systemd-sysv", "xserver-xorg", "xinit", "xfce4", "xfce4-terminal",
            "dbus-x11", "xserver-xorg-input-evdev", "iputils-ping", "ca-certificates", "curl",
            "openssh-client", "inetutils-telnet", "iproute2", "bind9-dnsutils",
            "netcat-openbsd", "wget"]
MAX_UNPACKED = 3 * 1024 ** 3
DOCKER_IMAGE = "debian:trixie-slim"
DOCKER_SETUP = """\
set -eu
export DEBIAN_FRONTEND=noninteractive LC_ALL=C
apt-get update >&2
apt-get install --yes --no-install-recommends mmdebstrap debian-archive-keyring ca-certificates >&2
# Rosetta can make mmdebstrap's apt hook descriptor exceed 9. dash cannot
# parse its numeric redirection. Change only this disposable container's shell;
# the target rootfs keeps Debian's own /bin/sh and package configuration.
ln -sf /bin/bash /bin/sh
exec "$@"
"""


def bootstrap_command(archive, mirror, mode="auto"):
    # An explicit mirror suppresses mmdebstrap's automatic security source.
    # Keep custom mirrors (including snapshots) self-contained.
    sources = [mirror]
    if mirror.rstrip("/") == DEFAULT_MIRROR:
        sources.append(f"deb {DEFAULT_MIRROR}-security {SUITE}-security main")
    return ["mmdebstrap", f"--mode={mode}", "--architectures=amd64", "--variant=minbase",
            "--aptopt=Apt::Install-Recommends=false", "--include=" + ",".join(PACKAGES),
            SUITE, str(archive), *sources]


def bootstrap_backend(backend):
    if backend == "auto":
        return "docker" if platform.system() == "Darwin" else "native"
    return backend


def docker_bootstrap_command(mirror, mode="auto", image=DOCKER_IMAGE, name=None):
    if mode not in ("auto", "root"):
        raise ValueError("Docker bootstrap uses root mode; --mode unshare is native-only")
    command = ["docker", "run", "--rm", "--platform", "linux/amd64",
               "--cap-add", "SYS_ADMIN"]
    if name is not None:
        command.extend(["--name", name])
    # No host mounts, Docker socket, privileged mode, build cache or host chroot.
    # Only the resulting tar is streamed back through stdout. Diagnostics stay
    # on stderr so apt output cannot corrupt the archive.
    return [*command, image, "/bin/sh", "-ec", DOCKER_SETUP, "nanami-debian",
            *bootstrap_command("-", mirror, "root")]


def bootstrap(archive, mirror, mode="auto", backend="auto", image=DOCKER_IMAGE):
    backend = bootstrap_backend(backend)
    if archive.exists() or archive.is_symlink():
        raise ValueError("refusing to overwrite an existing rootfs archive")
    if backend == "native":
        if platform.system() != "Linux" or shutil.which("mmdebstrap") is None:
            raise ValueError("native bootstrap requires Linux and mmdebstrap; use --bootstrap-backend docker")
    elif shutil.which("docker") is None:
        raise ValueError("Docker bootstrap requires Docker; install and start Docker Desktop first")
    # Validate the mode before creating output directories or starting Docker.
    if backend == "docker":
        docker_bootstrap_command(mirror, mode, image)
    archive.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=".bootstrap-", dir=archive.parent) as temporary:
        staging = Path(temporary) / "rootfs.tar"
        if backend == "native":
            subprocess.run(bootstrap_command(staging, mirror, mode), check=True)
        else:
            name = "nanami-debian-" + uuid.uuid4().hex
            try:
                with staging.open("xb") as output:
                    subprocess.run(docker_bootstrap_command(mirror, mode, image, name),
                                   stdin=subprocess.DEVNULL, stdout=output, check=True)
            finally:
                # --rm handles normal completion. Explicit removal also covers
                # interruption/disconnection of the Docker client. Never prune
                # unrelated containers, images or volumes.
                try:
                    subprocess.run(["docker", "rm", "--force", name], check=False,
                                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=20)
                except (OSError, subprocess.TimeoutExpired) as error:
                    print(f"Warning: could not clean container {name}: {error}", file=sys.stderr)
        if not tarfile.is_tarfile(staging):
            raise ValueError("bootstrap did not produce a valid rootfs tar archive")
        # Publish without replacing a file created by another build. The
        # temporary link is removed with its directory after successful export.
        os.link(staging, archive)


def archive_name(name):
    path = PurePosixPath(name)
    if path.is_absolute() or ".." in path.parts or "\0" in name:
        raise ValueError(f"unsafe archive pathname: {name!r}")
    return str(path)


def archive_entries(source):
    """Validate guest paths and links without extracting onto the host FS."""
    entries = {}
    total = 0
    for member in source.getmembers():
        name = archive_name(member.name)
        if name == ".":
            continue
        if name in entries:
            raise ValueError(f"duplicate archive pathname: {name}")
        if member.isfile():
            total += member.size
            if total > MAX_UNPACKED:
                raise ValueError("rootfs exceeds the 3 GiB unpacked size limit")
        elif not (member.isdir() or member.issym() or member.islnk()):
            if name == "dev" or name.startswith("dev/"):
                continue
            raise ValueError(f"unsupported special archive member: {name}")
        if member.islnk():
            archive_name(member.linkname)
        if member.issym() and (not member.linkname or chr(0) in member.linkname):
            raise ValueError(f"invalid symlink: {name}")
        entries[name] = member
    for name, member in entries.items():
        for parent in PurePosixPath(name).parents:
            if str(parent) in entries and not entries[str(parent)].isdir():
                raise ValueError(f"archive traverses a non-directory: {name}")
        if member.islnk():
            visited = {name}
            target = archive_name(member.linkname)
            while target in entries and entries[target].islnk():
                if target in visited:
                    raise ValueError("cyclic hardlink target")
                visited.add(target)
                target = archive_name(entries[target].linkname)
            if target not in entries or not entries[target].isfile():
                raise ValueError(f"hardlink is not a regular file: {name}")
    return entries


def configuration(desktop=False):
    return {
        "ociVersion": "1.3.0",
        "root": {"path": "../debian/rootfs", "readonly": False},
        "process": {
            "terminal": False, "user": {"uid": 0, "gid": 0},
            "args": ["/bin/sh", "/init", "--desktop" if desktop else "--console"],
            "env": ["PATH=/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin:/opt/nanami:/opt/nanami/bin",
                    "HOME=/root", "USER=root", "LOGNAME=root", "TERM=nanami-256color", "LANG=C.UTF-8"],
            "cwd": "/",
        },
        "annotations": {"io.nanami.graphics": str(desktop).lower(),
                        "io.nanami.debian.suite": SUITE},
    }


XFDESKTOP_PROFILE = "etc/xdg/xfce4/xfconf/xfce-perchannel-xml/xfce4-desktop.xml"
XFDESKTOP_USER = "root/.config/xfce4/xfconf/xfce-perchannel-xml/xfce4-desktop.xml"
XFCE_WALLPAPER = "usr/share/backgrounds/xfce/xfce-blue.jpg"
XFWM_PROFILE = "etc/xdg/xfce4/xfconf/xfce-perchannel-xml/xfwm4.xml"


def seed_window_manager(profile, defaults):
    # xfwm4 4.20 loads the theme and grabs the shortcuts again on each
    # change to these properties, including its own first-login writes.
    # Take the values from the installed package, preserving profile policy.
    types = {
        "string": ("button_layout", "double_click_action", "easy_click", "theme",
                   "title_alignment", "title_font"),
        "int": ("frame_opacity", "inactive_opacity", "popup_opacity"),
        "bool": ("borderless_maximize", "titleless_maximize", "show_dock_shadow",
                 "show_frame_shadow", "show_popup_shadow"),
    }
    values = {}
    for line in defaults.splitlines():
        key, sep, value = line.partition("=")
        # Leave malformed entries for xfwm4 to handle. In particular, do
        # not introduce invalid XML into the system Xfconf profile.
        value = value.strip()
        if sep and value and value.isprintable():
            values[key.strip()] = value
    tree = ET.parse(profile)
    general = tree.find("property[@name='general']")
    existing = {entry.get("name") for entry in general}
    for kind, keys in types.items():
        for key in keys:
            if key in existing or key not in values:
                continue
            value = values[key]
            if kind == "bool" and value not in ("true", "false"):
                continue
            if kind == "int" and not (value.isascii() and value.isdigit() and len(value) <= 3
                                      and int(value) <= 100):
                continue
            ET.SubElement(general, "property", name=key, type=kind, value=value)
    ET.indent(tree)
    tree.write(profile, encoding="utf-8", xml_declaration=True)


def needs_wallpaper_default(entries):
    # The minimal image ships xfce-x.svg without the GdkPixbuf SVG loader.
    # Let existing channels and SVG-capable images choose their own backdrop.
    if XFDESKTOP_PROFILE in entries or XFDESKTOP_USER in entries:
        return False
    wallpaper = entries.get(XFCE_WALLPAPER)
    if wallpaper is None or not wallpaper.isfile() or not wallpaper.size:
        return False
    return not any(path.endswith("/loaders/libpixbufloader-svg.so")
                   and "/gdk-pixbuf-2.0/" in path for path in entries)


def seed_panel(source, entries):
    # On a fresh desktop xfce4-panel would synchronously run migrate to
    # import this same layout. Seed the user's channel once, leaving panel
    # launchers editable and avoiding any system-wide overrides.
    layout = "etc/xdg/xfce4/panel/default.xml"
    channel = "xfce4/xfconf/xfce-perchannel-xml/xfce4-panel.xml"
    target = PurePosixPath("root/.config") / channel
    if (layout not in entries or not entries[layout].isfile()
            or entries[layout].size > 64 * 1024
            or "etc/xdg/" + channel in entries
            or "root" not in entries or not entries["root"].isdir()
            or any(path == "root/.config/xfce4" or path.startswith("root/.config/xfce4/")
                   for path in entries)):
        return
    if "root/.config" in entries and not entries["root/.config"].isdir():
        return
    try:
        with source.extractfile(entries[layout]) as stream:
            channel_xml = ET.parse(stream).getroot()
    except (ET.ParseError, ValueError, LookupError):
        return
    if (channel_xml.tag != "channel" or channel_xml.get("name") != "xfce4-panel"
            or channel_xml.find("property[@name='configver'][@type='int']") is None
            or channel_xml.find("property[@name='panels'][@type='array']") is None):
        return
    # The importer streams the archive into a second tar. Refer back to
    # the regular vendor member without extracting a guest home on the host.
    for parent in target.parents:
        if str(parent) != "." and str(parent) not in entries:
            directory = tarfile.TarInfo(str(parent))
            directory.type = tarfile.DIRTYPE
            directory.mode = 0o700
            entries[str(parent)] = directory
    config = copy.copy(entries[layout])
    config.name = str(target)
    # The new file must not inherit e.g. a pax path or owner override.
    config.pax_headers = {}
    config.uname = config.gname = "root"
    config.mode = 0o600
    config.uid = config.gid = 0
    entries[config.name] = config


def assemble(archive, output, shared_linux=None):
    if output.exists() or output.is_symlink():
        raise ValueError("output already exists; choose a new build directory to preserve guest data")
    output.parent.mkdir(parents=True, exist_ok=True)
    with tarfile.open(archive, "r:*") as source, tempfile.TemporaryDirectory(prefix=".debian-", dir=output.parent) as temporary:
        entries = archive_entries(source)
        release = entries.get("etc/debian_version")
        shell = entries.get("usr/bin/dash")
        if release is None or not release.isfile():
            raise ValueError("expected a Debian trixie (13) rootfs")
        with source.extractfile(release) as stream:
            if not stream.read(64).strip().startswith(b"13"):
                raise ValueError("expected a Debian trixie (13) rootfs")
        if shell is None or not shell.isfile():
            raise ValueError("Debian rootfs is missing /usr/bin/dash")
        with source.extractfile(shell) as stream:
            header = stream.read(20)
        if header[:6] != bytes([127, 69, 76, 70, 2, 1]) or len(header) < 20 or int.from_bytes(header[18:20], "little") != 62:
            raise ValueError("Debian rootfs must use amd64 ELF64 binaries")
        staging = Path(temporary)
        overlay = staging / "overlay"
        root = overlay / "debian/rootfs"
        root.mkdir(parents=True)
        profile_paths = set()
        for entry in sorted((HERE / "profile").rglob("*")):
            if not entry.is_file():
                continue
            relative = entry.relative_to(HERE / "profile")
            if relative.as_posix() == XFDESKTOP_PROFILE and not needs_wallpaper_default(entries):
                continue
            destination = root / relative
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(entry, destination)
            destination.chmod(0o755 if entry.read_bytes().startswith(b"#!") else 0o644)
            profile_paths.add(relative.as_posix())
        defaults = entries.get("usr/share/xfwm4/defaults")
        if defaults is not None and defaults.isfile() and defaults.size <= 64 * 1024:
            with source.extractfile(defaults) as stream:
                seed_window_manager(root / XFWM_PROFILE, stream.read().decode("utf-8", errors="surrogateescape"))
        seed_panel(source, entries)
        payload = None
        if shared_linux is not None:
            specification = importlib.util.spec_from_file_location("nanami_tinycore_build", HERE.parent / "tinycore/build.py")
            module = importlib.util.module_from_spec(specification)
            sys.modules[specification.name] = module
            specification.loader.exec_module(module)
            payload = module.install_shared_linux(root, shared_linux)
        for name, desktop in [("debian", False), ("debian-desktop", True)]:
            directory = overlay / name
            directory.mkdir(exist_ok=True)
            (directory / "config.json").write_text(json.dumps(configuration(desktop), indent=2) + "\n")
        # Keep Linux's case-sensitive namespace in tar, even on standard APFS.
        # Native ext2 import reads it directly; Thunar/thunar never collide on
        # the host, and no extra case-sensitive disk image or mount is needed.
        with tarfile.open(staging / "overlay.tar", "w") as destination:
            for name, member in sorted(entries.items(), key=lambda item: (item[0].count("/"), item[0])):
                if name == "etc/resolv.conf" or name in profile_paths:
                    continue
                target = copy.copy(member)
                target.name = "debian/rootfs/" + name
                target.mode &= 0o1777
                if member.isfile():
                    target.mode |= 0o400
                if member.islnk():
                    target.linkname = "debian/rootfs/" + archive_name(member.linkname)
                if member.isfile():
                    with source.extractfile(member) as data:
                        destination.addfile(target, data)
                else:
                    destination.addfile(target)
            for path in sorted(overlay.rglob("*")):
                destination.add(path, arcname=path.relative_to(overlay).as_posix(), recursive=False)
        with archive.open("rb") as stream:
            checksum = hashlib.file_digest(stream, "sha256").hexdigest()
        manifest = {"suite": SUITE, "architecture": "amd64", "bootstrap_include": PACKAGES,
                    "archive_sha256": checksum, "shared_linux": payload, "overlay_format": "tar"}
        (staging / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
        staging.rename(output)
    return output


def desktop_probe(archive, output):
    """Link the test client against this Debian archive, without a host chroot."""
    with tempfile.TemporaryDirectory(prefix=".desktop-probe-", dir=output) as temporary, tarfile.open(archive) as source:
        temporary = Path(temporary)
        libraries = []
        for stem in ["libc.so.6", "libX11.so.6.", "libgio-2.0.so.0."]:
            member = next(entry for entry in source.getmembers()
                          if entry.isfile() and entry.name.removeprefix("./").startswith("usr/lib/x86_64-linux-gnu/" + stem))
            library = temporary / Path(member.name).name
            with source.extractfile(member) as data, library.open("wb") as destination:
                shutil.copyfileobj(data, destination)
            libraries.append(str(library))
        probe = temporary / "nanami-desktop-probe"
        subprocess.run([os.environ.get("CC", "clang"), "--target=x86_64-unknown-linux-gnu", "-fuse-ld=lld",
                        "-nostdlib", "-ffreestanding", "-fno-builtin", "-fno-stack-protector", "-fno-pie", "-no-pie",
                        "-mno-sse", "-mno-sse2", "-mno-red-zone", "-O2", "-Wall", "-Wextra", "-Werror",
                        "-Wl,-e,_start,--image-base=0x400000,--dynamic-linker=/lib64/ld-linux-x86-64.so.2,--allow-shlib-undefined",
                        str(REPO / "tests/alter-linux/debian-desktop.c"),
                        str(HERE.parent / "tinycore/tools/start-x86_64.S"), *libraries, "-o", str(probe)], check=True)
        probe.chmod(0o755)
        with tarfile.open(output / "overlay.tar", "a") as overlay:
            overlay.add(probe, "debian/rootfs/usr/local/bin/nanami-desktop-probe")
            overlay.add(REPO / "tests/alter-linux/debian-desktop.desktop",
                        "debian/rootfs/etc/xdg/autostart/nanami-desktop-test.desktop")
            overlay.add(REPO / "tests/alter-linux/debian-tools.sh",
                        "debian/rootfs/usr/local/bin/nanami-debian-tools")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bootstrap", action="store_true", help="generate the archive (macOS: Docker; Linux: native mmdebstrap)")
    parser.add_argument("--bootstrap-backend", choices=["auto", "native", "docker"], default="auto")
    parser.add_argument("--docker-image", default=DOCKER_IMAGE, help="amd64 Debian image used for Docker bootstrap")
    parser.add_argument("--rootfs-tar", type=Path, default=HERE / "downloads/trixie-amd64.tar")
    parser.add_argument("--mirror", default=DEFAULT_MIRROR)
    parser.add_argument("--mode", choices=["auto", "unshare", "root"], default="auto")
    parser.add_argument("--print-bootstrap-command", action="store_true")
    parser.add_argument("--output", type=Path, default=HERE / "build")
    parser.add_argument("--image", action="store_true", help="also build a bootable Nanami disk")
    parser.add_argument("--with-tests", action="store_true", help="include the native negoto smoke helper (requires --image)")
    parser.add_argument("--size-mib", type=int, default=2048)
    parser.add_argument("--offline", action="store_true", help="disable bootstrap and Cargo network access")
    parser.add_argument("--shared-linux-dir", type=Path, default=REPO / "shared-linux")
    parser.add_argument("--no-shared-linux", action="store_true")
    args = parser.parse_args()
    if args.print_bootstrap_command:
        if bootstrap_backend(args.bootstrap_backend) == "docker":
            command = docker_bootstrap_command(args.mirror, args.mode, args.docker_image)
            print(shlex.join(command) + " > " + shlex.quote(str(args.rootfs_tar)))
        else:
            print(shlex.join(bootstrap_command(args.rootfs_tar, args.mirror, args.mode)))
        return
    if args.size_mib < 512:
        parser.error("--size-mib must be at least 512")
    if args.with_tests and not args.image:
        parser.error("--with-tests requires --image")
    if args.bootstrap:
        if args.offline:
            parser.error("--bootstrap cannot be combined with --offline")
        if args.output.exists() or args.output.is_symlink():
            parser.error("output already exists; choose --output before bootstrapping")
        bootstrap(args.rootfs_tar, args.mirror, args.mode, args.bootstrap_backend, args.docker_image)
    if not args.rootfs_tar.is_file():
        parser.error("rootfs archive is missing; use --bootstrap or --rootfs-tar")
    shared = None if args.no_shared_linux or not args.shared_linux_dir.exists() else args.shared_linux_dir
    output = assemble(args.rootfs_tar, args.output.absolute(), shared)
    if args.image:
        cargo = os.environ.get("CARGO", "cargo")
        payload = []
        if args.with_tests:
            desktop_probe(args.rootfs_tar, output)
            target = REPO / "nanami/servers/targets/x86_64/x86_64-unknown-a9n.json"
            environment = os.environ.copy()
            environment["CARGO_TARGET_DIR"] = str(REPO / "nanami/servers/target")
            environment.pop("RUSTFLAGS", None)
            environment["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join([
                "-C", f"link-arg=-T{target.parent / 'linker/nanami_user.ld'}"])
            subprocess.run([cargo, "build", "--manifest-path", str(REPO / "tests/negoto/guest/Cargo.toml"),
                            "--target", str(target), "-Zjson-target-spec",
                            "-Zbuild-std=core,alloc,compiler_builtins",
                            "-Zbuild-std-features=compiler-builtins-mem", "--release",
                            *(["--offline"] if args.offline else [])], cwd=REPO, env=environment, check=True)
            payload = ["--linux-bin", str(REPO / "nanami/servers/target/x86_64-unknown-a9n/release/negoto-smoke")]
        subprocess.run([cargo, "xtask", "build", "--skip-cpp", "--no-linux-bins", "--no-freebsd-bins",
                        *payload, "--linux-rootfs-tar", str(output / "overlay.tar"), "--rootfs-block-size", "4096", "--size-mib", str(args.size_mib),
                        "--rootfs", str(output / "rootfs.img"), "--output-image", str(output / "nanami-debian.img"),
                        *(["--offline"] if args.offline else [])], cwd=REPO, check=True)


if __name__ == "__main__":
    main()
