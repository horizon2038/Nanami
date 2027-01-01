#!/usr/bin/env python3
"""Build Debian trixie for Nanami. Use 'disk' for a complete x86_64 UEFI
image, or 'update' to refresh Nanami on a stopped disk without rebuilding Debian."""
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
            "netcat-openbsd", "wget", "sudo"]
GRAPHICS_PACKAGES = ["mesa-vulkan-drivers", "libgl1-mesa-dri", "libegl-mesa0",
                     "vulkan-tools", "mesa-utils", "x11-utils"]
BROWSER_PACKAGES = ["python3", "chromium", "chromium-sandbox", "surf", "suckless-tools", "x11-utils",
                    "fonts-droid-fallback", "gstreamer1.0-plugins-base", "gstreamer1.0-plugins-good",
                    "gstreamer1.0-plugins-bad", "gstreamer1.0-libav", "gstreamer1.0-gl", "gstreamer1.0-tools"]
BROWSER_CACHE_SUFFIX = "-browsers-media"
BROWSER_PROGRAMS = ("usr/bin/chromium", "usr/lib/chromium/chromium", "usr/lib/chromium/chrome-sandbox",
                    "usr/bin/surf", "usr/bin/dmenu", "usr/bin/xprop", "usr/bin/gst-inspect-1.0")
GST_DIR = "usr/lib/x86_64-linux-gnu/gstreamer-1.0"
GST_ALSA = f"{GST_DIR}/libgstalsa.so"
# WebKitGTK needs the actual GL elements in addition to libgstreamer-gl.
GST_VIDEO = ("matroska", "vpx", "opus", "isomp4", "audioparsers", "videoparsersbad", "libav", "opengl")
GPU_CHECK = REPO / "tests/graphics/nanami-gpu-check"
VENUS_ICD = "usr/share/vulkan/icd.d/virtio_icd.json"
# Chromium's pre-sandbox hooks dlopen these names directly, even when
# VK_DRIVER_FILES selects Venus. Alter exposes a virtio render node and
# neither native driver can service it. Keep Mesa's Venus and Lavapipe.
NATIVE_ICDS = tuple((f"usr/lib/x86_64-linux-gnu/libvulkan_{name}.so",
                     f"usr/share/vulkan/icd.d/{name}_icd.json")
                    for name in ("intel", "radeon"))
PRIVATE_ICD = "usr/lib/nanami/venus/icd.json"
PRIVATE_LIBRARY = "usr/lib/nanami/venus/libvulkan_virtio.so"
SURF_DIR = "usr/lib/nanami/surf"
ZINK_LIBRARIES = ("libGLX_nanami.so.0", "libEGL_nanami.so.0", "libgallium_nanami.so")
DRI3_DRIVER = "usr/lib/nanami/dri3/drivers/modesetting_drv.so"
ZINK_GLX_PROFILE = "usr/share/drirc.d/98-nanami-zink.conf"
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


def bootstrap_packages(graphics=False, browsers=False, audio=False):
    # Both the graphics tools and Surf's URL prompt use x11-utils.
    packages = PACKAGES + (GRAPHICS_PACKAGES if graphics else []) + (BROWSER_PACKAGES if browsers else [])
    if audio:
        packages.append("alsa-utils")
        if browsers:
            # WebKitGTK renders through GStreamer. Without a usable audio
            # sink autoaudiosink can fall back to silent playback.
            packages.append("gstreamer1.0-alsa")
    return list(dict.fromkeys(packages))


def bootstrap_command(archive, mirror, mode="auto", graphics=False, browsers=False, audio=False):
    # An explicit mirror suppresses mmdebstrap's automatic security source.
    # Keep custom mirrors (including snapshots) self-contained.
    sources = [mirror]
    if mirror.rstrip("/") == DEFAULT_MIRROR:
        sources.append(f"deb {DEFAULT_MIRROR}-security {SUITE}-security main")
    packages = bootstrap_packages(graphics, browsers, audio)
    filters = []
    if graphics and browsers:
        filters = [f"--dpkgopt=path-exclude=/{path}" for pair in NATIVE_ICDS for path in pair]
    return ["mmdebstrap", f"--mode={mode}", "--architectures=amd64", "--variant=minbase",
            "--aptopt=Apt::Install-Recommends=false", "--include=" + ",".join(packages),
            *filters, SUITE, str(archive), *sources]


def bootstrap_backend(backend):
    if backend == "auto":
        return "docker" if platform.system() == "Darwin" else "native"
    return backend


def docker_bootstrap_command(mirror, mode="auto", image=DOCKER_IMAGE, name=None, graphics=False, browsers=False, audio=False):
    if mode not in ("auto", "root"):
        raise ValueError("Docker bootstrap uses root mode; --mode unshare is native-only")
    command = ["docker", "run", "--rm", "--platform", "linux/amd64"]
    bootstrap = bootstrap_command("-", mirror, "root", graphics, browsers, audio)
    if platform.system() == "Linux":
        # The package set needs no mounted /proc, /sys or /dev in the chroot.
        bootstrap.insert(1, "--skip=chroot/mount")
    else:
        # Preserve the Docker Desktop bootstrap used with Rosetta.
        command.extend(["--cap-add", "SYS_ADMIN"])
    if name is not None:
        command.extend(["--name", name])
    # No host mounts, Docker socket, privileged mode, build cache or host chroot.
    # Only the resulting tar is streamed back through stdout. Diagnostics stay
    # on stderr so apt output cannot corrupt the archive.
    return [*command, image, "/bin/sh", "-ec", DOCKER_SETUP, "nanami-debian", *bootstrap]


def bootstrap(archive, mirror, mode="auto", backend="auto", image=DOCKER_IMAGE, graphics=False, browsers=False, audio=False):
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
        docker_bootstrap_command(mirror, mode, image, graphics=graphics, browsers=browsers, audio=audio)
    archive.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=".bootstrap-", dir=archive.parent) as temporary:
        staging = Path(temporary) / "rootfs.tar"
        if backend == "native":
            subprocess.run(bootstrap_command(staging, mirror, mode, graphics, browsers, audio), check=True)
        else:
            name = "nanami-debian-" + uuid.uuid4().hex
            try:
                with staging.open("xb") as output:
                    subprocess.run(docker_bootstrap_command(mirror, mode, image, name, graphics, browsers, audio),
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


def configuration(desktop=False, graphics=False, private_icd=False, user=False):
    account, home, uid = ("nanami", "/home/nanami", 1000) if user else ("root", "/root", 0)
    config = {
        "ociVersion": "1.3.0",
        "root": {"path": "../debian/rootfs", "readonly": False},
        "process": {
            "terminal": False, "user": {"uid": uid, "gid": uid},
            "args": ["/bin/sh", "/init", "--desktop" if desktop else "--console"],
            "env": ["PATH=/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin:/opt/nanami:/opt/nanami/bin:/usr/local/games:/usr/games",
                    f"HOME={home}", f"USER={account}", f"LOGNAME={account}", "TERM=nanami-256color", "LANG=C.UTF-8"],
            "cwd": "/",
        },
        "annotations": {"io.nanami.graphics": str(desktop or graphics).lower(),
                        "io.nanami.debian.suite": SUITE},
    }
    if user:
        config["process"]["args"].append("--user")
    if desktop:
        config["process"]["env"].append("NANAMI_WINDOW_CURSOR=1")
    if graphics:
        if not desktop:
            config["annotations"]["io.nanami.graphics.render-only"] = "true"
        # Both profiles start /init directly. Select a Mesa client through
        # the Vulkan loader. Alter owns discovery and all GPU connections.
        icd = "/" + (PRIVATE_ICD if private_icd else VENUS_ICD)
        config["process"]["env"] += [
            f"VK_DRIVER_FILES={icd}", f"VK_ICD_FILENAMES={icd}",
            "MESA_LOADER_DRIVER_OVERRIDE=zink", "GALLIUM_DRIVER=zink",
        ]
        if desktop:
            # Load Kopper's X11 Vulkan WSI for EGL and GLX. The DRI3
            # module imports linear images. Keep working with the stock
            # modesetting driver when no render node is available.
            config["process"]["env"] += ["LIBGL_KOPPER_DRI2=true", "NANAMI_XORG_GLX=1"]
    return config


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


def check_amd64(path):
    with path.open("rb") as binary:
        header = binary.read(20)
    if header[:6] != b"\x7fELF\x02\x01" or header[18:20] != b"\x3e\x00":
        raise ValueError(f"expected an amd64 Linux ELF binary at {path}")


def cached_native_icds(source, entries):
    """Match complete Debian ICD pairs in archives built before path-exclude."""
    targets = {archive_name(m.linkname) for m in entries.values() if m.islnk()}
    for library, icd in NATIVE_ICDS:
        if any(p in targets or p not in entries or not entries[p].isfile() for p in (library, icd)):
            continue
        if entries[icd].size > 4096:
            continue
        with source.extractfile(entries[icd]) as stream:
            try:
                path = json.load(stream)["ICD"]["library_path"]
            except (KeyError, TypeError, ValueError, RecursionError):
                continue
        if path in (PurePosixPath(library).name, "/" + library):
            yield library
            yield icd


def install_graphics(entries, root, venus_build):
    for name in (VENUS_ICD, "usr/lib/x86_64-linux-gnu/libvulkan_virtio.so",
                 "usr/lib/x86_64-linux-gnu/dri/zink_dri.so", "usr/bin/vulkaninfo"):
        if name not in entries or entries[name].isdir():
            raise ValueError(f"missing {name} in Debian archive, bootstrap with --with-graphics")
    if venus_build is not None:
        # Leave Debian's package-managed driver and default loader search
        # path intact. The session selects the ICD through its environment.
        source = venus_build / "build/src/virtio/vulkan"
        library = source / "libvulkan_virtio.so"
        check_amd64(library)
        metadata = json.loads((source / "virtio_icd.x86_64.json").read_text())
        metadata["ICD"]["library_path"] = "/" + PRIVATE_LIBRARY
        (root / PRIVATE_LIBRARY).parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(library, root / PRIVATE_LIBRARY)
        (root / PRIVATE_ICD).write_text(json.dumps(metadata, indent=2) + "\n")


def install_zink(entries, root, binaries, profile_paths):
    libraries = {name: f"usr/lib/x86_64-linux-gnu/{name}" for name in ZINK_LIBRARIES}
    libraries["dri_gbm.so"] = "usr/lib/nanami/venus/gbm/dri_gbm.so"
    descriptor = "usr/lib/nanami/venus/zink.json"
    for relative in (*libraries.values(), descriptor):
        if relative in entries:
            raise ValueError(f"private GLVND vendor conflicts with packaged /{relative}")
    for name in libraries:
        check_amd64(binaries / name)
    metadata = json.loads((binaries / "zink.json").read_text())
    icd = metadata.get("ICD") if isinstance(metadata, dict) else None
    if not isinstance(icd, dict) or icd.get("library_path") != "libEGL_nanami.so.0":
        raise ValueError("unexpected private EGL vendor")

    for name, relative in (*libraries.items(), ("zink.json", descriptor)):
        path = root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(binaries / name, path)
        path.chmod(0o644)
        profile_paths.add(relative)
    # Debian sources /etc/chromium.d/* before starting the browser. Use
    # the same per-process environment for Surf without replacing either
    # package-owned launcher or changing the desktop GLVND defaults.
    vendor = (HERE / "browser-zink").read_bytes()
    hook = root / "etc/chromium.d/nanami-zink"
    hook.parent.mkdir(parents=True, exist_ok=True)
    hook.write_bytes(vendor + (HERE / "chromium-vulkan").read_bytes())
    hook.chmod(0o644)
    profile_paths.add(hook.relative_to(root).as_posix())
    launcher = root / SURF_DIR / "bin/surf"
    launcher.parent.mkdir(parents=True, exist_ok=True)
    upload = (HERE / "surf-gstreamer").read_bytes()
    launcher.write_bytes(b'#!/bin/sh\n' + vendor + upload + b'exec /usr/lib/nanami/surf/libexec/surf "$@"\n')
    launcher.chmod(0o755)
    profile_paths.add(launcher.relative_to(root).as_posix())


def install_xorg(entries, root, binaries, profile_paths):
    config = "etc/X11/xorg-nanami-dri3.conf"
    paths = (DRI3_DRIVER, config, "usr/lib/nanami/dri3/COPYING")
    for name in paths:
        if name in entries:
            raise ValueError(f"private Xorg driver conflicts with packaged /{name}")
    if (binaries / DRI3_DRIVER).is_file():
        # The disk recipe already staged the module and checked its dynamic
        # paths in Debian. The host can be macOS without Linux ELF tools.
        check_amd64(binaries / DRI3_DRIVER)
        for name in paths:
            target = root / name
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(binaries / name, target)
            target.chmod(0o644)
            profile_paths.add(name)
    else:
        # --xorg-build accepts the uninstalled Meson tree on Linux.
        check_amd64(binaries / "build/hw/xfree86/drivers/modesetting/modesetting_drv.so")
        subprocess.run(["bash", str(HERE / "xorg/stage-dri3.sh"), str(root),
                        str(binaries / "build")], check=True)
        profile_paths.update((DRI3_DRIVER, config))


def install_surf(root, binaries, profile_paths, executable):
    # Keep Debian's package-owned /usr/bin/surf and its extension intact.
    for name, target, mode in (("surf", executable, 0o755),
                               ("webext-surf.so", "extensions/webext-surf.so", 0o644),
                               ("libgstopengl.so", "gstreamer-1.0/libgstopengl.so", 0o644),
                               ("COPYING", "COPYING.gst", 0o644),
                               ("LICENSE", "LICENSE", 0o644)):
        if name not in ("LICENSE", "COPYING"):
            check_amd64(binaries / name)
        path = root / SURF_DIR / target
        path.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(binaries / name, path)
        path.chmod(mode)
        profile_paths.add(path.relative_to(root).as_posix())


def install_graphics_checks(root, binaries=None):
    """Install manual pixel checks without the destructive desktop test autostart."""
    directory = root / "usr/local/bin"
    directory.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=".gpu-checks-", dir=root.parent) as temporary:
        for script, binary in (("build.sh", "vk-check"), ("build-zink.sh", "gl-check")):
            if binaries is None:
                subprocess.run(["sh", str(REPO / "tests/graphics" / script), temporary], check=True)
            path = (binaries or Path(temporary)) / binary
            check_amd64(path)
            shutil.copyfile(path, directory / binary)
            (directory / binary).chmod(0o755)
    check = directory / GPU_CHECK.name
    shutil.copyfile(GPU_CHECK, check)
    check.chmod(0o755)


USER_DIRECTORIES = ("home/nanami", "run/user/1000")
# SHA512-crypt of the public initial password "admin". Apply it only to
# the locked root entry in the new image, never to a configured password.
INITIAL_ROOT_HASH = (b"$6$wpAOfyaBSP0SvHQz$/vd6AWz51tcnBwvO.TyM.E3bP/MYeAhraTUb7zE5W2hzNTY9/"
                     b"Oe1tuNYlTA5aRuATgm0VWoIhdI5fk2XM5xEJ/")
SESSION_SETUID = {"usr/bin/sudo", "usr/bin/passwd"}


def session_shadow(source, member):
    if not member.isfile() or member.size > 1024 * 1024:
        return None
    with source.extractfile(member) as stream:
        records = stream.read().splitlines()
    root_day = None
    for index, line in enumerate(records):
        fields = line.split(b":")
        if fields[0] == b"nanami":
            return None
        if fields[0] != b"root":
            continue
        if root_day is not None or len(fields) != 9:
            return None
        root_day = fields[2]
        if fields[1] in (b"*", b"!"):
            fields[1] = INITIAL_ROOT_HASH
            records[index] = b":".join(fields)
    if root_day is None:
        return None
    # Use the bootstrap account date so passwd -S is reproducible. A zero
    # last-change day in a custom archive would force an immediate reset.
    day = root_day if root_day.isdigit() and root_day.strip(b"0") else b"1"
    records.append(b"nanami::" + day + b":0:99999:7:::")
    return b"\n".join(records) + b"\n"


def install_session_user(source, entries, root, profile_paths):
    """Add the UID 1000 desktop account to a fresh Debian filesystem."""
    # Leave custom archives alone when they already assign the identity or
    # contain an existing home. Never write below an archive symlink.
    for name in ("etc", "home", "run", "run/user", "tmp"):
        if name in entries and not entries[name].isdir():
            return False
    # A tar archive can omit a parent directory header.
    beneath = tuple(name + "/" for name in USER_DIRECTORIES)
    if any(name in USER_DIRECTORIES or name.startswith(beneath) for name in entries):
        return False
    if any(member.uid == 1000 or member.gid == 1000 for member in entries.values()):
        return False
    values = {}
    for name, line in (("etc/passwd", b"nanami:!:1000:1000:Nanami:/home/nanami:/bin/bash"),
                       ("etc/group", b"nanami:!:1000:")):
        member = entries.get(name)
        if member is None or not member.isfile() or member.size > 1024 * 1024:
            return False
        with source.extractfile(member) as stream:
            original = stream.read()
        for record in original.splitlines():
            fields = record.split(b":")
            ids = fields[2:4] if name == "etc/passwd" else fields[2:3]
            if fields[0] == b"nanami" or any(value.lstrip(b"0") == b"1000" for value in ids):
                return False
            if name == "etc/group" and len(fields) >= 4 and b"nanami" in fields[3].split(b","):
                return False
        values[name] = original.rstrip(b"\n") + b"\n" + line + b"\n"
    if "etc/shadow" in entries:
        shadow = session_shadow(source, entries["etc/shadow"])
        if shadow is None:
            return False
        values["etc/shadow"] = shadow
        values["etc/passwd"] = values["etc/passwd"].replace(b"\nnanami:!:", b"\nnanami:x:")
        sudoers = "etc/sudoers.d/nanami"
        if "usr/bin/sudo" in entries and "etc/sudoers" in entries and sudoers not in entries:
            if "etc/sudoers.d" in entries and not entries["etc/sudoers.d"].isdir():
                return False
            # All hosts share this local rule. Avoid DNS lookups on an
            # offline desktop. sudo -n may authenticate through pam_unix
            # only if the current password needs no conversation.
            values[sudoers] = (b"Defaults:nanami noninteractive_auth, !fqdn\n"
                               b"nanami ALL=(ALL:ALL) ALL\n")
    # sudo resolves the kernel hostname even for local policy. Keep custom
    # host aliases intact and work with the network disconnected.
    hosts = entries.get("etc/hosts")
    if hosts and hosts.isfile() and hosts.size <= 1024 * 1024:
        with source.extractfile(hosts) as stream:
            original = stream.read()
        if not any(b"nanami" in line.partition(b"#")[0].lower().split()[1:]
                   for line in original.splitlines()):
            values["etc/hosts"] = original.rstrip(b"\n") + b"\n127.0.1.1\tnanami\n"
    machine = entries.get("etc/machine-id")
    if machine is not None and not machine.isfile():
        return False
    if machine is None or not machine.size:
        # Xfce can be the first session. A regular user cannot initialize
        # /etc/machine-id on first launch.
        values["etc/machine-id"] = uuid.uuid4().hex.encode() + b"\n"
    for name, data in values.items():
        path = root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
        path.chmod({"etc/shadow": 0o600, "etc/sudoers.d/nanami": 0o440}.get(name, 0o644))
        profile_paths.add(name)
    if "tmp" not in entries:
        (root / "tmp").mkdir(exist_ok=True)
        (root / "tmp").chmod(0o1777)
    for name in USER_DIRECTORIES:
        path = root / name
        path.mkdir(parents=True)
        path.chmod(0o700)
    return True


def guest_metadata(entry):
    # The build host's numeric IDs must never own generated guest files.
    entry.uid = entry.gid = 0
    entry.uname = entry.gname = ""
    return entry


def assemble(archive, output, shared_linux=None, graphics=False, venus_build=None, graphics_checks=False,
             xorg_build=None, check_binaries=None, user_profiles=False, browsers=False, audio=False,
             surf_build=None, zink_build=None):
    if zink_build is not None and (surf_build is None or venus_build is None):
        raise ValueError("private Zink requires the WebGL build of Surf and the private Venus ICD")
    if surf_build is not None and not (browsers and graphics):
        raise ValueError("installing the WebGL build of Surf requires --with-graphics and --with-browsers")
    if not graphics and (venus_build is not None or graphics_checks or xorg_build is not None):
        raise ValueError("installing GPU software requires --with-graphics")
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
        if audio:
            program = entries.get("usr/bin/aplay")
            if not program or not program.isfile() or not program.size or not program.mode & 0o001:
                raise ValueError("--with-audio requires an executable /usr/bin/aplay in the Debian rootfs")
            if browsers:
                plugin = entries.get(GST_ALSA)
                if not plugin or not plugin.isfile() or not plugin.size:
                    raise ValueError(f"--with-audio and --with-browsers require gstreamer1.0-alsa (/{GST_ALSA}) "
                                     "in the Debian rootfs")
        if browsers:
            # Also check explicitly supplied archives and offline cache hits.
            for path in BROWSER_PROGRAMS:
                program = entries.get(path)
                if not program or not program.isfile() or not program.size or not program.mode & 0o001:
                    raise ValueError(f"--with-browsers requires an executable /{path} in the Debian rootfs")
            for name in GST_VIDEO:
                path = f"{GST_DIR}/libgst{name}.so"
                plugin = entries.get(path)
                if not plugin or not plugin.isfile() or not plugin.size:
                    raise ValueError(f"--with-browsers requires /{path} in the Debian rootfs, "
                                     "rebuild the browser archive with the GStreamer plugins")
            user_profiles = True
        staging = Path(temporary)
        overlay = staging / "overlay"
        root = overlay / "debian/rootfs"
        root.mkdir(parents=True)
        profile_paths = set()
        for entry in sorted((HERE / "profile").rglob("*")):
            if not entry.is_file():
                continue
            relative = entry.relative_to(HERE / "profile")
            if relative.as_posix() == "etc/xdg/alsoft.conf" and relative.as_posix() in entries:
                continue
            if relative.as_posix() == XFDESKTOP_PROFILE and not needs_wallpaper_default(entries):
                continue
            if relative.as_posix() == ZINK_GLX_PROFILE:
                # Mesa 25.0.7 has a missing drisw getDrawableMSC callback
                # and a Zink MSAA expansion failure in WebKitWebProcess.
                if not graphics or not any(
                    name.startswith("usr/lib/x86_64-linux-gnu/libgallium-25.0.7-")
                    and name.endswith(".so") and member.isfile()
                    for name, member in entries.items()
                ):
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
        # Manual only. Existing browser archives without Python remain usable.
        if browsers and "usr/bin/python3" in entries:
            for src, dst, mode in (
                ("chromium-youtube.py", "usr/local/bin/nanami-youtube-check", 0o755),
                ("browser-webgl.html", "usr/local/share/nanami/browser-webgl.html", 0o644),
            ):
                path = root / dst
                path.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(REPO / "tests/alter-linux" / src, path)
                path.chmod(mode)
                profile_paths.add(dst)
        if graphics:
            install_graphics(entries, root, venus_build)
            if browsers:
                profile_paths.update(cached_native_icds(source, entries))
            if surf_build is not None:
                executable = "libexec/surf" if zink_build is not None else "bin/surf"
                install_surf(root, surf_build, profile_paths, executable)
                if zink_build is not None:
                    install_zink(entries, root, zink_build, profile_paths)
            if xorg_build is not None:
                install_xorg(entries, root, xorg_build, profile_paths)
            if graphics_checks:
                install_graphics_checks(root, check_binaries)
                profile_paths.update(("usr/local/bin/vk-check", "usr/local/bin/gl-check",
                                      "usr/local/bin/nanami-gpu-check"))
            if venus_build is not None:
                profile_paths.update((PRIVATE_ICD, PRIVATE_LIBRARY))
        profiles = [("debian", False), ("debian-desktop", True)]
        provisioned = user_profiles and install_session_user(source, entries, root, profile_paths)
        if provisioned:
            sudo = entries.get("usr/bin/sudo")
            if (not sudo or not sudo.isfile() or sudo.uid or not sudo.mode & 0o4000
                    or sudo.mode & 0o022 or "etc/shadow" not in profile_paths
                    or "etc/sudoers" not in entries):
                print("This archive lacks the default sudo setup for nanami. "
                      "Rebuild the Debian archive with sudo for package installation.", file=sys.stderr)
            profiles += [("debian-user", False), ("debian-desktop-user", True)]
        elif user_profiles:
            print("Skipping user profiles. Check the account files, UID/GID 1000 and home directories.", file=sys.stderr)
        for name, desktop in profiles:
            directory = overlay / name
            directory.mkdir(exist_ok=True)
            config = configuration(desktop, graphics, venus_build is not None, user=name.endswith("-user"))
            (directory / "config.json").write_text(json.dumps(config, indent=2) + "\n")
        # Keep Linux's case-sensitive namespace in tar, even on standard APFS.
        # Native ext2 import reads it directly; Thunar/thunar never collide on
        # the host, and no extra case-sensitive disk image or mount is needed.
        with tarfile.open(staging / "overlay.tar", "w") as destination:
            for name, member in sorted(entries.items(), key=lambda item: (item[0].count("/"), item[0])):
                if name == "etc/resolv.conf" or name in profile_paths:
                    continue
                target = copy.copy(member)
                target.name = "debian/rootfs/" + name
                # Retain Debian's setuid bit only for these root-owned tools.
                # The Chromium helper and all other package binaries stay nosuid.
                if (provisioned and name in SESSION_SETUID and member.isfile()
                        and member.uid == 0 and not member.mode & 0o022):
                    target.mode &= 0o4777
                else:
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
            def metadata(entry):
                guest_metadata(entry)
                if provisioned and entry.name.removeprefix("debian/rootfs/") in USER_DIRECTORIES:
                    entry.uid = entry.gid = 1000
                return entry
            for path in sorted(overlay.rglob("*")):
                destination.add(path, arcname=path.relative_to(overlay).as_posix(), recursive=False, filter=metadata)
        with archive.open("rb") as stream:
            checksum = hashlib.file_digest(stream, "sha256").hexdigest()
        manifest = {"suite": SUITE, "architecture": "amd64",
                    "bootstrap_include": bootstrap_packages(graphics, browsers, audio),
                    "profiles": [name for name, _ in profiles],
                    "archive_sha256": checksum, "shared_linux": payload, "overlay_format": "tar"}
        if venus_build is not None:
            with (root / PRIVATE_LIBRARY).open("rb") as stream:
                manifest["venus_sha256"] = hashlib.file_digest(stream, "sha256").hexdigest()
        if surf_build is not None:
            with (root / SURF_DIR / executable).open("rb") as stream:
                manifest["surf_webgl_sha256"] = hashlib.file_digest(stream, "sha256").hexdigest()
            with (root / SURF_DIR / "gstreamer-1.0/libgstopengl.so").open("rb") as stream:
                manifest["surf_gst_sha256"] = hashlib.file_digest(stream, "sha256").hexdigest()
        if graphics:
            manifest["graphics_checks"] = graphics_checks
        if xorg_build is not None:
            with (root / DRI3_DRIVER).open("rb") as stream:
                manifest["dri3_driver_sha256"] = hashlib.file_digest(stream, "sha256").hexdigest()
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
            overlay.add(probe, "debian/rootfs/usr/local/bin/nanami-desktop-probe", filter=guest_metadata)
            overlay.add(REPO / "tests/alter-linux/debian-desktop.desktop",
                        "debian/rootfs/etc/xdg/autostart/nanami-desktop-test.desktop", filter=guest_metadata)
            overlay.add(REPO / "tests/alter-linux/debian-tools.sh",
                        "debian/rootfs/usr/local/bin/nanami-debian-tools", filter=guest_metadata)


def arguments(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", nargs="?", choices=("disk", "update"),
                        help="disk creates a new Debian disk, update refreshes Nanami on an existing disk")
    parser.add_argument("--app", action="append", default=[], metavar="NAME",
                        help="update only this native /bin application, e.g. alter-linux (repeatable)")
    parser.add_argument("--checksum", action="store_true",
                        help="regenerate SHA256SUMS after update (reads the entire image)")
    parser.add_argument("--bootstrap", action="store_true", help="generate the archive (macOS: Docker; Linux: native mmdebstrap)")
    parser.add_argument("--bootstrap-backend", "--builder", choices=["auto", "native", "docker"], default="auto",
                        help="build rootfs and native dependencies (disk prefers Docker when available)")
    parser.add_argument("--docker-image", default=DOCKER_IMAGE, help="amd64 Debian image used for Docker bootstrap")
    parser.add_argument("--rootfs-tar", type=Path, help="reuse an existing trixie amd64 tar, or create it with --bootstrap")
    parser.add_argument("--cache-dir", type=Path,
                        help="cache rootfs, verified sources and compiled libraries (disk defaults to out/dependencies)")
    parser.add_argument("--mirror", default=DEFAULT_MIRROR)
    parser.add_argument("--mode", choices=["auto", "unshare", "root"], default="auto")
    parser.add_argument("--print-bootstrap-command", action="store_true")
    parser.add_argument("--output", type=Path, help="output directory (new for disk, existing for update)")
    parser.add_argument("--image", action="store_true", help="also build a bootable Nanami disk")
    parser.add_argument("--with-tests", action="store_true", help="include the native negoto smoke helper (disk or --image)")
    parser.add_argument("--with-audio", action="store_true",
                        help="include alsa-utils for PCM playback and gstreamer1.0-alsa with --with-browsers")
    parser.add_argument("--with-browsers", action="store_true",
                        help="include Chromium, Surf, GStreamer video plugins, the Surf URL prompt and non-root profiles")
    parser.add_argument("--with-graphics", action="store_true",
                        help="enable Mesa Venus and Zink in the console and Xfce and include Vulkan tools (CC targets Linux amd64)")
    parser.add_argument("--with-graphics-checks", action="store_true",
                        help="include vk-check and gl-check without enabling any automated tests")
    parser.add_argument("--intel-observer", action="store_true",
                        help="use a renderer that executes no GPU commands (requires --with-tests)")
    parser.add_argument("--venus-build", type=Path,
                        help="use the private ICD from nanami/servers/apps/alter/shared/mesa/build-mesa.sh")
    parser.add_argument("--xorg-build", type=Path,
                        help="use the DRI3 module from thirdparty/debian/xorg/build.sh when a render node is present")
    parser.add_argument("--size-mib", type=int,
                        help="ext2 root filesystem size in MiB (default 2048, or 4096 with --with-browsers). "
                             "The disk also includes the EFI partition, alignment and GPT.")
    parser.add_argument("--offline", action="store_true", help="use existing rootfs, graphics and Cargo caches only")
    parser.add_argument("--shared-linux-dir", type=Path, help="explicitly import this host directory into a recipe")
    parser.add_argument("--no-shared-linux", action="store_true")
    args = parser.parse_args(argv)
    if args.action == "update":
        if (args.bootstrap or args.print_bootstrap_command or args.rootfs_tar or args.image or
                args.with_tests or args.with_graphics or args.with_graphics_checks or args.intel_observer or
                args.venus_build or args.xorg_build or args.with_audio or args.with_browsers or
                args.size_mib is not None or args.shared_linux_dir or args.no_shared_linux):
            parser.error("update keeps the existing Debian packages, profiles and size. Omit disk creation options")
    elif args.app or args.checksum:
        parser.error("--app and --checksum require update")
    if args.size_mib is None:
        args.size_mib = 4096 if args.with_browsers else 2048
    if args.action in ("disk", "update"):
        if args.venus_build or args.xorg_build:
            parser.error("custom drivers require the individual build options without disk")
        args.image = args.with_graphics = args.with_graphics_checks = True
        args.output = args.output or REPO / "out/debian"
        args.cache_dir = (args.cache_dir or REPO / "out/dependencies").absolute()
        cross = (platform.system(), platform.machine()) != ("Linux", "x86_64")
        if args.bootstrap_backend == "auto":
            args.bootstrap_backend = "docker" if cross or (args.mode != "unshare" and shutil.which("docker")) else "native"
        if cross and args.bootstrap_backend == "native":
            parser.error("the native builder requires Linux x86_64, use --builder docker")
        if args.mode == "unshare" and args.bootstrap_backend == "docker":
            parser.error("--mode unshare is native-only")
        if args.action == "update":
            if not args.output.is_dir():
                parser.error(f"missing {args.output}, build disk once or select its directory with --output")
            return args
        if args.shared_linux_dir and not args.no_shared_linux and not args.shared_linux_dir.is_dir():
            parser.error("--shared-linux-dir must name an existing directory")
        if args.rootfs_tar is None:
            suffix = (BROWSER_CACHE_SUFFIX if args.with_browsers else "") + "-sudo"
            if args.with_audio:
                suffix += "-audio"
            args.rootfs_tar = args.cache_dir / f"trixie-amd64-graphics{suffix}.tar"
            if not args.offline and not args.rootfs_tar.exists():
                args.bootstrap = True
    else:
        suffix = ""
        if args.with_browsers:
            suffix = ("-graphics" if args.with_graphics else "") + BROWSER_CACHE_SUFFIX + "-sudo"
        if args.with_audio:
            suffix += "-audio"
        args.rootfs_tar = args.rootfs_tar or (args.cache_dir or HERE / "downloads") / f"trixie-amd64{suffix}.tar"
        args.output = args.output or HERE / "build"
        args.shared_linux_dir = args.shared_linux_dir or REPO / "shared-linux"
    if (args.venus_build is not None or args.xorg_build is not None or args.with_graphics_checks) and not args.with_graphics:
        parser.error("--venus-build, --xorg-build and --with-graphics-checks require --with-graphics")
    if args.intel_observer:
        if not args.with_tests:
            parser.error("--intel-observer requires --with-tests")
        if args.action != "disk" and not (args.venus_build and os.environ.get("NANAMI_INTEL_MESA")):
            parser.error("manual --intel-observer builds require --venus-build and NANAMI_INTEL_MESA")
    if args.size_mib < 512:
        parser.error("--size-mib must be at least 512")
    if args.with_tests and not args.image:
        parser.error("--with-tests requires --image")
    if args.bootstrap and args.offline:
        parser.error("--bootstrap cannot be combined with --offline")
    if not args.print_bootstrap_command and (args.output.exists() or args.output.is_symlink()):
        hint = "use 'update' to refresh Nanami, or " if args.action == "disk" else ""
        parser.error(f"{args.output} already exists, {hint}choose a new --output to preserve guest data")
    if not (args.bootstrap or args.print_bootstrap_command or args.rootfs_tar.is_file()):
        parser.error(f"missing {args.rootfs_tar}, use --bootstrap or --rootfs-tar")
    return args


def build_environment(args):
    system = os.environ.copy()
    system.pop("NANAMI_INTEL_TEST_OBSERVER", None)
    if args.offline:
        system["CARGO_NET_OFFLINE"] = "true"
    if args.action in ("disk", "update"):
        system.update(NANAMI_BUILD_CACHE=str(args.cache_dir), NANAMI_BUILD_BACKEND=args.bootstrap_backend,
                      NANAMI_BUILD_IMAGE=args.docker_image)
    return system


def package(args, directory, graphics_dir=None, surf_dir=None, zink_dir=None, xorg_dir=None):
    shared = args.shared_linux_dir
    if args.no_shared_linux or (shared and not shared.exists()):
        shared = None
    output = assemble(args.rootfs_tar, directory.absolute(), shared, args.with_graphics, graphics_dir or args.venus_build,
                      args.with_graphics_checks or (args.with_tests and args.with_graphics), xorg_dir or args.xorg_build,
                      graphics_dir, user_profiles=args.action == "disk",
                      browsers=args.with_browsers, audio=args.with_audio, surf_build=surf_dir,
                      zink_build=zink_dir)
    if args.image:
        cargo = os.environ.get("CARGO", "cargo")
        payload = ["--graphics"] if args.action == "disk" else []
        if (output / "overlay/debian-desktop-user/config.json").is_file():
            payload.append("--linux-rootfs-tar-owners")
        system = build_environment(args)
        if args.with_tests:
            desktop_probe(args.rootfs_tar, output)
            target = REPO / "nanami/servers/targets/x86_64/x86_64-unknown-a9n.json"
            environment = system.copy()
            environment["CARGO_TARGET_DIR"] = str(REPO / "nanami/servers/target")
            environment.pop("RUSTFLAGS", None)
            environment["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join([
                "-C", f"link-arg=-T{target.parent / 'linker/nanami_user.ld'}"])
            def build_native(manifest, binary, *options):
                subprocess.run([cargo, "build", "--manifest-path", str(REPO / manifest),
                                "--bin", binary, *options, "--target", str(target), "-Zjson-target-spec",
                                "-Zbuild-std=core,alloc,compiler_builtins",
                                "-Zbuild-std-features=compiler-builtins-mem", "--release",
                                *(["--offline"] if args.offline else [])], cwd=REPO, env=environment, check=True)
                payload.extend(["--linux-bin", str(REPO / "nanami/servers/target/x86_64-unknown-a9n/release" / binary)])
            build_native("tests/negoto/guest/Cargo.toml", "negoto-smoke")
            if args.intel_observer:
                features = "guest-observer,graphics" if args.action == "disk" else "guest-observer"
                build_native("nanami/servers/core-services/intel-graphics-server/Cargo.toml",
                             "intel-icd-check", "--features", features)
                system["NANAMI_INTEL_TEST_OBSERVER"] = "1"
        if args.action == "disk":
            print("Building Nanami for x86_64 UEFI. The first Intel driver build can take several minutes.", flush=True)
        subprocess.run([cargo, "xtask", "build", "--skip-cpp", "--no-linux-bins", "--no-freebsd-bins",
                        *payload, "--linux-rootfs-tar", str(output / "overlay.tar"), "--rootfs-block-size", "4096", "--size-mib", str(args.size_mib),
                        "--rootfs", str(output / "rootfs.img"), "--output-image", str(output / "nanami-debian.img"),
                        *(["--offline"] if args.offline else [])], cwd=REPO, env=system, check=True)
    return output


def main(argv=None):
    args = arguments(argv)
    if args.action == "update":
        if __package__:
            from .update import update_disk
        else:
            from update import update_disk
        update_disk(args.output.absolute(), args.app, args.checksum, build_environment(args))
        return
    if args.print_bootstrap_command:
        if bootstrap_backend(args.bootstrap_backend) == "docker":
            command = docker_bootstrap_command(args.mirror, args.mode, args.docker_image,
                                               graphics=args.with_graphics, browsers=args.with_browsers, audio=args.with_audio)
            print(shlex.join(command) + " > " + shlex.quote(str(args.rootfs_tar)))
        else:
            print(shlex.join(bootstrap_command(args.rootfs_tar, args.mirror, args.mode,
                                               args.with_graphics, args.with_browsers, args.with_audio)))
        return
    if args.bootstrap:
        bootstrap(args.rootfs_tar, args.mirror, args.mode, args.bootstrap_backend, args.docker_image,
                  args.with_graphics, args.with_browsers, args.with_audio)
    if args.action != "disk":
        package(args, args.output)
        return

    print("Preparing the Debian amd64 Mesa client and graphics checks", flush=True)
    def prepare(recipe):
        return Path(subprocess.check_output(
            [sys.executable, "-B", REPO / "xtask/foreign.py", "--prepare", HERE / recipe],
            cwd=REPO, env=build_environment(args), text=True).strip())

    graphics_dir = prepare("graphics.toml")
    surf_dir = prepare("surf.toml") if args.with_browsers else None
    zink_dir = prepare("zink.toml") if args.with_browsers else None
    xorg_dir = prepare("xorg.toml") if args.with_browsers else None
    # Only publish a complete disk. The overlay and the second copy of the
    # root filesystem can be discarded as soon as xtask finishes.
    args.output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=".debian-", dir=args.output.parent) as tmp:
        work = package(args, Path(tmp) / "work", graphics_dir, surf_dir, zink_dir, xorg_dir)
        result = Path(tmp) / "result"
        result.mkdir()
        disk = result / "nanami-debian.img"
        (work / disk.name).rename(disk)
        with disk.open("rb") as stream:
            sha256 = hashlib.file_digest(stream, "sha256").hexdigest()
        (result / "SHA256SUMS").write_text(f"{sha256}  {disk.name}\n")
        manifest = json.loads((work / "manifest.json").read_text())
        manifest["rootfs_size_mib"] = args.size_mib
        manifest["disk_size_bytes"] = disk.stat().st_size
        manifest["graphics"] = "intel-observer" if args.intel_observer else "auto"
        if args.with_tests:
            manifest["test_autostart"] = True
        manifest["guest_graphics_sha256"] = json.loads((graphics_dir / "checksums.json").read_text())
        if zink_dir is not None:
            manifest["zink_sha256"] = json.loads((zink_dir / "checksums.json").read_text())
        (result / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
        result.rename(args.output)
    if args.intel_observer:
        print("Test disk only. The Intel observer deliberately runs no GPU commands.")
    print(f"Image ready: {args.output / disk.name}")
    print(f"Root filesystem {args.size_mib} MiB, whole disk {manifest['disk_size_bytes']} bytes")
    print(f"SHA-256: {sha256}")


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.CalledProcessError, tarfile.TarError) as error:
        sys.exit(f"Debian build failed: {error}")
