"""Debian import validation; no downloads, chroot, mmdebstrap or VM required."""
import hashlib
import io
import json
import os
from pathlib import Path
import platform
import shutil
import tarfile
import tempfile
import unittest
import xml.etree.ElementTree as ET
from unittest import mock
import subprocess

import build


def archive(path, extra=()):
    shell = bytearray(20)
    shell[:6] = b"\x7fELF\x02\x01"
    shell[18:20] = (62).to_bytes(2, "little")
    entries = [("etc/debian_version", b"13.2\n", None), ("usr/bin/dash", bytes(shell), None),
               ("etc/resolv.conf", b"nameserver 192.0.2.1\n", None),
               ("bin", b"", (tarfile.SYMTYPE, "usr/bin")), *extra]
    with tarfile.open(path, "w") as output:
        for name, data, link in entries:
            entry = tarfile.TarInfo(name)
            entry.mode = 0o4755
            if link is not None:
                entry.type, entry.linkname = link
            else:
                entry.size = len(data)
            output.addfile(entry, io.BytesIO(data))


class DebianBuild(unittest.TestCase):
    def test_audio_tools_are_optional_and_checked_in_reused_archives(self):
        for audio in (False, True):
            for browsers in (False, True):
                for command in (build.bootstrap_command("-", build.DEFAULT_MIRROR, audio=audio, browsers=browsers),
                                build.docker_bootstrap_command(build.DEFAULT_MIRROR, audio=audio, browsers=browsers)):
                    packages, = [arg.removeprefix("--include=").split(",") for arg in command if arg.startswith("--include=")]
                    self.assertEqual("alsa-utils" in packages, audio)
                    self.assertEqual("gstreamer1.0-alsa" in packages, audio and browsers)
                    self.assertEqual("chromium" in packages, browsers)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            archive(root / "base.tar")
            with self.assertRaisesRegex(ValueError, "usr/bin/aplay"):
                build.assemble(root / "base.tar", root / "missing", audio=True)
            self.assertFalse((root / "missing").exists())
            archive(root / "audio.tar", [("usr/bin/aplay", b"test", None)])
            with self.assertRaisesRegex(ValueError, "gstreamer1.0-alsa"):
                build.assemble(root / "audio.tar", root / "missing", audio=True, browsers=True)
            build.main(["--with-audio", "--offline", "--no-shared-linux",
                        "--rootfs-tar", str(root / "audio.tar"), "--output", str(root / "result")])
            manifest = json.loads((root / "result/manifest.json").read_text())
            self.assertIn("alsa-utils", manifest["bootstrap_include"])
            self.assertNotIn("gstreamer1.0-alsa", manifest["bootstrap_include"])

    def test_check_command_propagates_failure_through_the_report_pipe(self):
        # Exercise only the shell command's error handling and options.
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for name in ("vk-check", "gl-check"):
                path = root / name
                path.write_text('#!/bin/sh\necho "${0##*/} $*"\n'
                                'case "$2" in x11|glx) test "$NANAMI_CHECK_X11" = 1 || exit 8 ;; esac\n'
                                'case "$2" in\n'
                                '  external-map|external-queue) test -z "$NANAMI_CHECK_ENGINE" || exit 5 ;;\n'
                                '  *) test "$NANAMI_CHECK_ENGINE" = "$EXPECT" || exit 6 ;;\n'
                                'esac\n'
                                'if [ "$NANAMI_VENUS_PROFILE" != 1 ]; then exit 7; fi\n'
                                'if [ "${0##*/} $*" = "$FAIL" ]; then exit 9; fi\n')
                path.chmod(0o755)
            expected = ["vk-check venus-intel x11", "gl-check venus-intel x11",
                        "gl-check venus-intel glx", "vk-check venus-intel record", "vk-check venus-intel timeline",
                        "vk-check venus-intel transfer", "vk-check venus-intel timestamp",
                        "vk-check venus-intel future",
                        "vk-check venus-intel external-map", "vk-check venus-intel external",
                        "vk-check venus-intel external-queue", "vk-check venus-intel external-sync",
                        "vk-check venus-intel external-fence"]
            for index, fail in enumerate(expected + [""]):
                env = dict(os.environ, TMPDIR=tmp, PATH=tmp + os.pathsep + os.environ["PATH"], FAIL=fail)
                env.pop("NANAMI_CHECK_ENGINE", None)
                env["EXPECT"] = ("", "local", "forwarded")[index % 3]
                mode = ["--" + env["EXPECT"]] if env["EXPECT"] else []
                result = subprocess.run(["bash", build.GPU_CHECK, "--glx", "--timeline",
                                         "--record", "--transfer", "--timestamp", "--sharing", "--sync", "--profile", *mode],
                                        env=env, capture_output=True, text=True)
                self.assertEqual(result.returncode, 9 if fail else 0)
                report = Path(result.stdout.splitlines()[0].removeprefix("GPU report "))
                self.assertEqual(report.parent, root)
                text = report.read_text()
                self.assertEqual([line for line in text.splitlines() if "-check " in line],
                                 expected[:index + 1])
                self.assertEqual("checks passed" in text, not fail)

    def test_browser_packages_are_optional_for_both_bootstrap_backends(self):
        browsers = {"python3", "chromium", "chromium-sandbox", "surf", "suckless-tools", "fonts-droid-fallback",
                    "gstreamer1.0-plugins-base", "gstreamer1.0-plugins-good", "gstreamer1.0-plugins-bad",
                    "gstreamer1.0-gl", "gstreamer1.0-libav", "gstreamer1.0-tools"}
        for graphics in (False, True):
            for enabled in (False, True):
                commands = [
                    build.bootstrap_command("-", build.DEFAULT_MIRROR, graphics=graphics, browsers=enabled),
                    build.docker_bootstrap_command(build.DEFAULT_MIRROR, graphics=graphics, browsers=enabled),
                ]
                for command in commands:
                    include, = [arg for arg in command if arg.startswith("--include=")]
                    packages = include.removeprefix("--include=").split(",")
                    self.assertEqual(len(packages), len(set(packages)))
                    self.assertEqual(browsers.intersection(packages), browsers if enabled else set())
                    self.assertEqual("x11-utils" in packages, enabled or graphics)
                    self.assertEqual("mesa-vulkan-drivers" in packages, graphics)
                    excluded = {a for a in command if a.startswith("--dpkgopt=path-exclude=")}
                    expected = {"--dpkgopt=path-exclude=/" + p for pair in build.NATIVE_ICDS for p in pair}
                    self.assertEqual(excluded, expected if graphics and enabled else set())

    def test_browser_archive_has_a_regular_desktop_and_the_url_prompt(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            source = root / "source.tar"
            accounts = [("etc/passwd", b"root:x:0:0::/root:/bin/sh\n", None),
                        ("etc/group", b"root:x:0:\n", None)]
            programs = [("usr/bin/" + name, b"test", None)
                        for name in ("chromium", "surf", "xprop", "dmenu", "gst-inspect-1.0")]
            programs += [("usr/lib/chromium/" + name, b"test", None)
                         for name in ("chromium", "chrome-sandbox")]
            plugins = [(f"usr/lib/x86_64-linux-gnu/gstreamer-1.0/libgst{plugin}.so", b"plugin", None)
                       for plugin in ("matroska", "vpx", "opus", "isomp4", "audioparsers",
                                      "videoparsersbad", "libav", "opengl")]
            programs += plugins
            for omitted in programs:
                archive(source, accounts + [p for p in programs if p != omitted])
                with self.assertRaisesRegex(ValueError, omitted[0]):
                    build.assemble(source, root / "missing", browsers=True)
                self.assertFalse((root / "missing").exists())
            for link in (None, (tarfile.SYMTYPE, "missing.so")):
                preview = programs[:-1] + [(programs[-1][0], b"", link)]
                archive(source, accounts + preview)
                with self.assertRaisesRegex(ValueError, "libgstopengl.so"):
                    build.assemble(source, root / "missing", browsers=True)
            archive(source, accounts + programs)
            output = root / "result"
            build.main(["--with-browsers", "--rootfs-tar", str(source), "--output", str(output),
                        "--offline", "--no-shared-linux"])
            manifest = json.loads((output / "manifest.json").read_text())
            self.assertIn("debian-desktop-user", manifest["profiles"])
            self.assertIn("suckless-tools", manifest["bootstrap_include"])
            self.assertIn("python3", manifest["bootstrap_include"])
            self.assertIn("gstreamer1.0-gl", manifest["bootstrap_include"])
            self.assertNotIn("gstreamer1.0-alsa", manifest["bootstrap_include"])
            with tarfile.open(output / "overlay.tar") as image:
                config = json.load(image.extractfile("debian-desktop-user/config.json"))
                self.assertEqual(config["process"]["user"]["uid"], 1000)
                check = "debian/rootfs/usr/local/bin/nanami-youtube-check"
                webgl = "debian/rootfs/usr/local/share/nanami/browser-webgl.html"
                self.assertNotIn(check, image.getnames())
                self.assertNotIn(webgl, image.getnames())
                for path, _, _ in programs:
                    member = image.getmember("debian/rootfs/" + path)
                    self.assertEqual(member.mode & 0o6001, 1)
            archive(source, accounts + programs + [("usr/bin/python3", b"", (tarfile.SYMTYPE, "python3.13")),
                                                   ("usr/bin/aplay", b"test", None),
                                                   (build.GST_ALSA, b"plugin", None)])
            combined = build.assemble(source, root / "combined", audio=True, browsers=True)
            with tarfile.open(combined / "overlay.tar") as image:
                self.assertEqual(image.extractfile("debian/rootfs/" + build.GST_ALSA).read(), b"plugin")
                self.assertEqual(image.getmember(check).mode, 0o755)
                self.assertEqual(image.extractfile(check).read(),
                                 (build.REPO / "tests/alter-linux/chromium-youtube.py").read_bytes())
                self.assertEqual(image.getmember(webgl).mode, 0o644)
                self.assertEqual(image.extractfile(webgl).read(),
                                 (build.REPO / "tests/alter-linux/browser-webgl.html").read_bytes())

    def test_openal_defaults_match_native_pcm_and_preserve_local_settings(self):
        name = "etc/xdg/alsoft.conf"
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            base = root / "base.tar"
            for i, custom in enumerate((None, b"[ALSA Default]\nperiods = 6\n")):
                archive(base, [] if custom is None else [(name, custom, None)])
                result = build.assemble(base, root / str(i))
                with tarfile.open(result / "overlay.tar") as image:
                    path = "debian/rootfs/" + name
                    if custom is None:
                        text = image.extractfile(path).read().decode()
                        self.assertIn("[ALSA Default]", text)
                        self.assertIn("periods = 5", text)
                        self.assertIn("sample-type = int16", text)
                    else:
                        self.assertEqual(image.extractfile(path).read(), custom)

    def test_user_profiles_get_private_directories_and_no_host_ownership(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            base = root / "source.tar"
            archive(base, [("etc/passwd", b"root:x:0:0::/root:/bin/sh\n", None),
                           ("etc/group", b"root:x:0:\n", None), ("etc/machine-id", b"", None)])
            output = build.assemble(base, root / "result", user_profiles=True)
            with tarfile.open(output / "overlay.tar") as image:
                def read(path):
                    return image.extractfile("debian/rootfs/" + path).read()
                for desktop in [False, True]:
                    name = "debian-desktop" if desktop else "debian"
                    config = json.loads(image.extractfile(name + "-user/config.json").read())
                    self.assertEqual(config["root"], build.configuration(desktop)["root"])
                    process = config["process"]
                    self.assertEqual(process["user"], {"uid": 1000, "gid": 1000})
                    self.assertEqual(process["args"][-1], "--user")
                    self.assertIn("HOME=/home/nanami", process["env"])
                    self.assertNotIn("HOME=/root", process["env"])
                    self.assertNotIn("--no-sandbox", str(config))
                    admin = json.loads(image.extractfile(name + "/config.json").read())
                    self.assertEqual(admin, build.configuration(desktop))
                    for guest in (admin["process"], process):
                        path = next(s for s in guest["env"] if s.startswith("PATH="))
                        self.assertIn("/usr/games", path.split(":"))
                        self.assertIn(f"export {path}\n", read("init").decode())
                self.assertIn(b"nanami:!:1000:1000:Nanami:/home/nanami:/bin/bash\n", read("etc/passwd"))
                self.assertIn(b"nanami:!:1000:\n", read("etc/group"))
                self.assertRegex(read("etc/machine-id"), b"^[0-9a-f]{32}\\n$")
                self.assertEqual(image.getmember("debian/rootfs/tmp").mode, 0o1777)
                for name in ("home/nanami", "run/user/1000"):
                    directory = image.getmember("debian/rootfs/" + name)
                    self.assertTrue(directory.isdir())
                    self.assertEqual((directory.uid, directory.gid, directory.mode), (1000, 1000, 0o700))
                for name in ("debian/rootfs/init", "debian/rootfs/etc/passwd", "debian-user/config.json"):
                    entry = image.getmember(name)
                    self.assertEqual((entry.uid, entry.gid), (0, 0))

    def test_user_passwords_and_setuid_are_limited_to_the_session_tools(self):
        self.assertIn("sudo", build.bootstrap_packages())
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            for index, password in enumerate((b"*", b"!", b"$6$custom$already_set")):
                source = directory / f"{index}.tar"
                day = (b"20000", b"0", b"")[index]
                archive(source, [
                    ("etc/passwd", b"root:x:0:0::/root:/bin/sh\n", None),
                    ("etc/group", b"root:x:0:\n", None),
                    ("etc/shadow", b"root:" + password + b":" + day + b":0:99999:7:::\n", None),
                    ("etc/sudoers", b"@includedir /etc/sudoers.d\n", None),
                    ("etc/hosts", b"127.0.0.1 localhost\n" + (b"127.0.1.2 custom nanami\n" if index else b""), None),
                    ("usr/bin/sudo", b"sudo", None),
                    ("usr/bin/passwd", b"passwd", None),
                    ("usr/lib/chromium/chrome-sandbox", b"helper", None),
                ])
                output = build.assemble(source, directory / str(index), user_profiles=True)
                with tarfile.open(output / "overlay.tar") as image:
                    def read(path):
                        return image.extractfile("debian/rootfs/" + path).read()
                    hashes = read("etc/shadow")
                    initial = build.INITIAL_ROOT_HASH if index < 2 else password
                    self.assertIn(b"root:" + initial + b":" + day + b":0:99999:7:::\n", hashes)
                    session_day = b"20000" if index == 0 else b"1"
                    self.assertIn(b"nanami::" + session_day + b":0:99999:7:::\n", hashes)
                    self.assertIn(b"nanami:x:1000:1000:", read("etc/passwd"))
                    policy = read("etc/sudoers.d/nanami")
                    self.assertIn(b"nanami ALL=(ALL:ALL) ALL", policy)
                    self.assertIn(b"noninteractive_auth, !fqdn", policy)
                    self.assertNotIn(b"NOPASSWD", policy)
                    self.assertNotIn(b"rootpw", policy)
                    hosts = read("etc/hosts")
                    self.assertEqual(hosts.count(b"nanami"), 1)
                    self.assertIn(b"127.0.1.2 custom nanami" if index else b"127.0.1.1\tnanami", hosts)
                    for path, mode in (("etc/shadow", 0o600), ("etc/sudoers.d/nanami", 0o440),
                                       ("usr/bin/sudo", 0o4755), ("usr/bin/passwd", 0o4755),
                                       ("usr/lib/chromium/chrome-sandbox", 0o755)):
                        member = image.getmember("debian/rootfs/" + path)
                        self.assertEqual((member.uid, member.mode), (0, mode))

    def test_user_profiles_leave_existing_accounts_and_directories_alone(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for index, (account, extra) in enumerate([
                (b"alice:x:1000:2000::/home/alice:/bin/bash\n", []),
                (b"alice:x:2000:1000::/home/alice:/bin/bash\n", []),
                (b"alice:x:001000:2000::/home/alice:/bin/bash\n", []),
                (b"", [("home/nanami/.profile", b"existing", None)]),
                (b"", [("run/user/1000/cache", b"existing", None)]),
                (b"nanami:x:1234:1234::/srv:/bin/bash\n", []),
                (b"", [("home", b"", (tarfile.SYMTYPE, "etc"))]),
                (b"", [("run/user/1000", b"", (tarfile.DIRTYPE, ""))]),
            ]):
                source = root / f"source{index}.tar"
                archive(source, [("etc/passwd", account, None), ("etc/group", b"root:x:0:\n", None), *extra])
                output = build.assemble(source, root / f"out{index}", user_profiles=True)
                with tarfile.open(output / "overlay.tar") as image:
                    self.assertNotIn("debian-desktop-user/config.json", image.getnames())
                    self.assertEqual(image.extractfile("debian/rootfs/etc/passwd").read(), account)

    def test_gpu_accounting_modes_are_exclusive(self):
        command = ["bash", build.GPU_CHECK, "--forwarded", "--local"]
        result = subprocess.run(command, capture_output=True, text=True)
        self.assertEqual(result.returncode, 2)
        self.assertIn("only one GPU accounting source", result.stderr)

    def test_gpu_bootstrap_is_optional_and_reused_archives_are_checked(self):
        for docker in [False, True]:
            def command(graphics):
                if docker:
                    return build.docker_bootstrap_command(build.DEFAULT_MIRROR, graphics=graphics)
                return build.bootstrap_command("-", build.DEFAULT_MIRROR, graphics=graphics)
            for package in build.GRAPHICS_PACKAGES:
                self.assertIn(package, next(arg for arg in command(True) if arg.startswith("--include=")).split(","))
                self.assertNotIn(package, " ".join(command(False)))
        with tempfile.TemporaryDirectory() as tmp:
            path, output = Path(tmp) / "debian.tar", Path(tmp) / "image"
            archive(path)
            with self.assertRaisesRegex(ValueError, "requires --with-graphics"):
                build.assemble(path, output, venus_build=Path(tmp))
            with self.assertRaisesRegex(ValueError, "requires --with-graphics"):
                build.assemble(path, output, xorg_build=Path(tmp))
            with self.assertRaisesRegex(ValueError, "virtio_icd"):
                build.assemble(path, output, graphics=True)
            self.assertFalse(output.exists())

    def test_only_desktop_launchers_opt_into_native_pointer_placement(self):
        for desktop in (False, True):
            for graphics in (False, True):
                config = build.configuration(desktop=desktop, graphics=graphics)
                choices = [v for v in config["process"]["env"] if v.startswith("NANAMI_WINDOW_CURSOR=")]
                self.assertEqual(choices, ["NANAMI_WINDOW_CURSOR=1"] if desktop else [])

    def test_graphics_settings_follow_the_render_node_for_the_console_and_xfce(self):
        init = (build.HERE / "profile/init").read_text()
        selection = init[init.index('if [ "${GALLIUM_DRIVER:-}"'):init.index("cd /")]
        with tempfile.TemporaryDirectory() as tmp:
            regular = Path(tmp) / "regular"
            regular.touch()
            for desktop in (False, True):
                process = build.configuration(desktop, graphics=True, private_icd=True)["process"]
                env = dict(entry.split("=", 1) for entry in process["env"])
                for node, present in [(Path("/dev/null"), True), (regular, False),
                                      (Path(tmp) / "missing", False)]:
                    with self.subTest(desktop=desktop, node=node):
                        script = selection.replace("/dev/dri/renderD128", '"$NODE"')
                        output = subprocess.check_output(
                            ["/bin/sh", "-eu", "-c", script + "\n/usr/bin/env"],
                            env={**env, "NODE": str(node)}, text=True)
                        for name in ("VK_DRIVER_FILES", "VK_ICD_FILENAMES", "GALLIUM_DRIVER",
                                     "MESA_LOADER_DRIVER_OVERRIDE", "LIBGL_KOPPER_DRI2"):
                            self.assertEqual(any(line.startswith(name + "=") for line in output.splitlines()),
                                             present and name in env)
                        self.assertEqual("NANAMI_XORG_GLX=1" in output.splitlines(), desktop)

    def test_graphics_desktop_keeps_glx_but_only_selects_dri3_with_a_render_node(self):
        init = (build.HERE / "profile/init").read_text()
        selection = init[init.index('if [ "${GALLIUM_DRIVER:-}"'):init.index("cd /")]
        xorg = init[init.index("    modules="):init.index("    exec /usr/bin/xinit")]
        script = (selection + xorg).replace("/dev/dri/renderD128", '"$NODE"').replace("/etc/X11", '"$X11"')
        process = build.configuration(desktop=True, graphics=True)["process"]
        env = dict(entry.split("=", 1) for entry in process["env"])
        with tempfile.TemporaryDirectory() as tmp:
            dri3 = Path(tmp) / "xorg-nanami-dri3.conf"
            for installed in (False, True):
                if installed:
                    dri3.touch()
                for node in ("/dev/null", tmp + "/missing"):
                    with self.subTest(node=node, installed=installed):
                        selected = subprocess.check_output(
                            ["/bin/sh", "-eu", "-c", script + 'echo "$modules $config"'],
                            env={**env, "NODE": node, "X11": tmp}, text=True).splitlines()[-1]
                        config = dri3 if installed and node == "/dev/null" else Path(tmp) / "xorg-nanami.conf"
                        self.assertEqual(selected, f"{tmp}/nanami-graphics.d {config}")

    def test_only_affected_zink_builds_get_the_scoped_extension_overrides(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for case, (version, gpu, expected) in enumerate([
                ("25.0.7-2+deb13u1", True, True),
                ("25.0.7-2+deb13u1", False, False),
                ("25.0.70-1", True, False),
                ("26.0.3-1", True, False),
            ]):
                with self.subTest(version=version, gpu=gpu):
                    path, output = root / "debian.tar", root / str(case)
                    archive(path, [(name, b"test", None) for name in [
                        build.VENUS_ICD, "usr/lib/x86_64-linux-gnu/libvulkan_virtio.so",
                        "usr/lib/x86_64-linux-gnu/dri/zink_dri.so", "usr/bin/vulkaninfo",
                        f"usr/lib/x86_64-linux-gnu/libgallium-{version}.so"]])
                    build.assemble(path, output, graphics=gpu)
                    with tarfile.open(output / "overlay.tar") as overlay:
                        name = "debian/rootfs/" + build.ZINK_GLX_PROFILE
                        self.assertEqual(name in overlay.getnames(), expected)
                        if expected:
                            config = ET.parse(overlay.extractfile(name))
                            self.assertEqual([d.attrib for d in config.findall("device")],
                                             [{"driver": "zink"}])
                            apps = config.findall("device/application")
                            self.assertEqual([app.attrib for app in apps], [
                                {"name": "Nanami X11"},
                                {"name": "WebKitGTK", "executable": "WebKitWebProcess"},
                            ])
                            self.assertEqual([[o.attrib for o in app.findall("option")] for app in apps], [
                                [{"name": "glx_extension_override", "value": "-GLX_OML_sync_control"}],
                                [{"name": "mesa_extension_override", "value": "-GL_EXT_multisampled_render_to_texture"}],
                            ])

    def test_browser_venus_only_omits_unused_native_drivers_from_reused_images(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            path = root / "debian.tar"
            entries = [(p, b"test", None) for p in (
                *build.BROWSER_PROGRAMS, "usr/bin/vulkaninfo", "usr/lib/x86_64-linux-gnu/dri/zink_dri.so",
                "usr/lib/x86_64-linux-gnu/libLLVM.so.19.1",
                *(f"{build.GST_DIR}/libgst{name}.so" for name in build.GST_VIDEO))]
            entries += [("etc/passwd", b"root:x:0:0::/root:/bin/sh\\n", None),
                        ("etc/group", b"root:x:0:\\n", None)]
            native = set()
            for name in ("intel", "radeon", "intel_hasvk", "lvp", "virtio"):
                base = f"libvulkan_{name}.so"
                library = "usr/lib/x86_64-linux-gnu/" + base
                icd = f"usr/share/vulkan/icd.d/{name}_icd.json"
                descriptor = json.dumps({"ICD": {"library_path": "/" + library if name == "intel" else base}})
                entries.extend(((library, b"driver", None), (icd, descriptor.encode(), None)))
                if name in ("intel", "radeon"):
                    native.update((library, icd))
            archive(path, entries)
            digest = hashlib.sha256(path.read_bytes()).hexdigest()
            for gpu in (False, True):
                for browser in (False, True):
                    output = root / f"image-{gpu}-{browser}"
                    build.assemble(path, output, graphics=gpu, browsers=browser)
                    with tarfile.open(output / "overlay.tar") as overlay:
                        files = {p.removeprefix("debian/rootfs/") for p in overlay.getnames()}
                    self.assertEqual({p for p, _, _ in entries} - files, native if gpu and browser else set())
            self.assertEqual(hashlib.sha256(path.read_bytes()).hexdigest(), digest)

    def test_cached_icds_preserve_links_and_custom_descriptors(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "debian.tar"
            library, icd = build.NATIVE_ICDS[0]
            descriptor = b'{"ICD":{"library_path":"libvulkan_intel.so"}}'
            for extra in (
                [(icd, descriptor, None), ("usr/share/alias", b"", (tarfile.LNKTYPE, "./" + library))],
                [(icd, descriptor, None), ("usr/share/alias", b"", (tarfile.LNKTYPE, icd))],
                [(icd, b"", (tarfile.SYMTYPE, "other.json"))],
                [(icd, b'{"ICD":{"library_path":"/opt/vendor/custom.so"}}', None)],
                [(icd, b"invalid", None)], [],
            ):
                archive(path, [(library, b"driver", None), *extra])
                with tarfile.open(path) as source:
                    self.assertEqual(list(build.cached_native_icds(source, build.archive_entries(source))), [])

    def test_manual_graphics_build_selects_the_private_venus_icd_on_standard_bundles(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            path, output = root / "debian.tar", root / "image"
            archive(path, [(name, b"test", None) for name in [
                build.VENUS_ICD, "usr/lib/x86_64-linux-gnu/libvulkan_virtio.so",
                "usr/lib/x86_64-linux-gnu/dri/zink_dri.so", "usr/bin/vulkaninfo"]])
            directory = root / "build/src/virtio/vulkan"
            directory.mkdir(parents=True)
            header = b"\x7fELF\x02\x01" + bytes(12) + b"\x3e\0"
            (directory / "libvulkan_virtio.so").write_bytes(header)
            (directory / "virtio_icd.x86_64.json").write_text('{"ICD":{"library_path":"/build/path"}}')
            def compile_check(command, check):
                self.assertTrue(check)
                self.assertEqual(command[0], "sh")
                name = {"build.sh": "vk-check", "build-zink.sh": "gl-check"}[Path(command[1]).name]
                (Path(command[-1]) / name).write_bytes(header)
            with mock.patch.object(build.subprocess, "run", side_effect=compile_check):
                build.assemble(path, output, graphics=True, venus_build=root, graphics_checks=True)
            with tarfile.open(output / "overlay.tar") as overlay:
                self.assertEqual({n for n in overlay.getnames() if n.count("/") == 1 and n.endswith("/config.json")},
                                 {"debian/config.json", "debian-desktop/config.json"})
                for name, desktop in [("debian", False), ("debian-desktop", True)]:
                    plain = build.configuration(desktop)
                    gpu = json.load(overlay.extractfile(name + "/config.json"))
                    self.assertEqual(gpu["annotations"]["io.nanami.graphics"], "true")
                    self.assertEqual(gpu["annotations"].get("io.nanami.graphics.render-only"),
                                     None if desktop else "true")
                    self.assertEqual(gpu["process"]["args"], plain["process"]["args"])
                    for var in ("VK_DRIVER_FILES", "VK_ICD_FILENAMES"):
                        self.assertIn(f"{var}=/{build.PRIVATE_ICD}", gpu["process"]["env"])
                        self.assertIn(f"{var}=/{build.VENUS_ICD}",
                                      build.configuration(desktop, graphics=True)["process"]["env"])
                    self.assertIn("GALLIUM_DRIVER=zink", gpu["process"]["env"])
                    self.assertEqual("LIBGL_KOPPER_DRI2=true" in gpu["process"]["env"], desktop)
                    self.assertNotIn("LIBGL_KOPPER_DRI2=true", plain["process"]["env"])
                    self.assertEqual("NANAMI_XORG_GLX=1" in gpu["process"]["env"], desktop)
                    self.assertNotIn("NANAMI_XORG_GLX=1", plain["process"]["env"])
                manifest = json.load(overlay.extractfile("debian/rootfs/" + build.PRIVATE_ICD))
                self.assertEqual(manifest["ICD"]["library_path"], "/" + build.PRIVATE_LIBRARY)
                self.assertEqual(overlay.extractfile("debian/rootfs/" + build.VENUS_ICD).read(), b"test")
                self.assertNotIn("debian/rootfs/usr/local/bin/nanami-gpu", overlay.getnames())
                self.assertNotIn("debian/rootfs/" + build.DRI3_DRIVER, overlay.getnames())
                for name in ("vk-check", "gl-check", "nanami-gpu-check"):
                    self.assertEqual(overlay.getmember("debian/rootfs/usr/local/bin/" + name).mode, 0o755)
                self.assertFalse(any("nanami-desktop-test" in name for name in overlay.getnames()))

    @unittest.skipUnless(platform.system() == "Linux" and platform.machine() == "x86_64"
                         and shutil.which("cc") and shutil.which("readelf"), "needs Linux ELF tools")
    def test_dri3_uses_private_module_path_and_keeps_debian_mesa(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            path, output = root / "debian.tar", root / "image"
            packaged = "usr/lib/xorg/modules/drivers/modesetting_drv.so"
            archive(path, [(name, b"debian", None) for name in [
                packaged, build.VENUS_ICD, "usr/lib/x86_64-linux-gnu/libvulkan_virtio.so",
                "usr/lib/x86_64-linux-gnu/dri/zink_dri.so", "usr/bin/vulkaninfo"]])
            driver = root / "build/hw/xfree86/drivers/modesetting/modesetting_drv.so"
            driver.parent.mkdir(parents=True)
            subprocess.run(["cc", "-shared", "-fPIC", "-nostdlib", "-o", str(driver), "-x", "c", "-"],
                           input=b"int test_module;", check=True)
            build.assemble(path, output, graphics=True, xorg_build=root)
            manifest = json.loads((output / "manifest.json").read_text())
            self.assertEqual(manifest["dri3_driver_sha256"], hashlib.sha256(driver.read_bytes()).hexdigest())
            self.assertNotIn("venus_sha256", manifest)
            with tarfile.open(output / "overlay.tar") as overlay:
                def read(name):
                    return overlay.extractfile("debian/rootfs/" + name).read()
                self.assertEqual(read(packaged), b"debian")
                self.assertEqual(read(build.VENUS_ICD), b"debian")
                self.assertEqual(read(build.DRI3_DRIVER), driver.read_bytes())
                config = read("etc/X11/xorg-nanami-dri3.conf").decode()
                self.assertLess(config.index("/usr/lib/nanami/dri3"), config.index("/usr/lib/xorg/modules"))
                self.assertEqual(config.count('Option "NanamiRenderNode" "/dev/dri/renderD128"'), 1)
                self.assertNotIn(b"NanamiRenderNode", read("etc/X11/xorg-nanami.conf"))

    def test_observer_is_opt_in_and_reserved_for_test_images(self):
        for args in (["--intel-observer"], ["--with-graphics-checks"], ["--xorg-build", "xorg"],
                     ["--with-graphics", "--image", "--venus-build", "icd", "--intel-observer"]):
            with self.subTest(args=args), mock.patch("sys.argv", ["build.py", *args]), \
                    mock.patch("sys.stderr", io.StringIO()) as stderr, self.assertRaises(SystemExit):
                try:
                    build.main()
                finally:
                    self.assertIn("require", stderr.getvalue())

    def test_backend_auto_selects_docker_on_mac_and_native_on_linux(self):
        for system, expected in [("Darwin", "docker"), ("Linux", "native")]:
            with self.subTest(system=system), mock.patch.object(build.platform, "system", return_value=system):
                self.assertEqual(build.bootstrap_backend("auto"), expected)
                self.assertEqual(build.bootstrap_backend("docker"), "docker")
                self.assertEqual(build.bootstrap_backend("native"), "native")

    def test_docker_uses_amd64_streaming_without_host_mounts_or_privileged_mode(self):
        mirror = "https://example.invalid/debian; not-a-shell-command"
        command = build.docker_bootstrap_command(mirror, name="nanami-debian-test")
        self.assertEqual(command[:3], ["docker", "run", "--rm"])
        self.assertEqual(command[command.index("--platform") + 1], "linux/amd64")
        for forbidden in ["--privileged", "--mount", "--volume", "-v", "--network=host"]:
            self.assertNotIn(forbidden, command)
        self.assertEqual(command[-3:], ["trixie", "-", mirror])
        self.assertIn("--mode=root", command)
        self.assertIn(build.DOCKER_SETUP, command)
        self.assertIn('exec "$@"', build.DOCKER_SETUP)
        self.assertIn("apt-get update >&2", build.DOCKER_SETUP)
        self.assertNotIn(mirror, build.DOCKER_SETUP)
        with self.assertRaisesRegex(ValueError, "native-only"):
            build.docker_bootstrap_command(mirror, mode="unshare")

    def test_linux_skips_chroot_mounts_and_mac_keeps_the_desktop_setup(self):
        with mock.patch.object(build.platform, "system", return_value="Linux"):
            command = build.docker_bootstrap_command(build.DEFAULT_MIRROR, graphics=True)
            self.assertNotIn("--cap-add", command)
            self.assertIn("--skip=chroot/mount", command)
        with mock.patch.object(build.platform, "system", return_value="Darwin"):
            command = build.docker_bootstrap_command(build.DEFAULT_MIRROR)
            self.assertEqual(command[command.index("--cap-add") + 1], "SYS_ADMIN")
            self.assertNotIn("--skip=chroot/mount", command)

    def test_docker_export_publishes_archive_and_cleans_only_its_container(self):
        with tempfile.TemporaryDirectory() as temporary:
            temporary = Path(temporary)
            destination = temporary / "rootfs.tar"
            calls = []

            def run(command, **kwargs):
                calls.append(command)
                if command[1] == "run":
                    kwargs["stdout"].write(bytes(10240))  # valid empty tar
                return subprocess.CompletedProcess(command, 0)

            with mock.patch.object(build.shutil, "which", return_value="/usr/local/bin/docker"), \
                    mock.patch.object(build.subprocess, "run", side_effect=run):
                build.bootstrap(destination, "https://example.invalid", backend="docker")
            self.assertEqual(destination.read_bytes(), bytes(10240))
            self.assertEqual(sorted(path.name for path in temporary.iterdir()), ["rootfs.tar"])
            name = calls[0][calls[0].index("--name") + 1]
            self.assertTrue(name.startswith("nanami-debian-"))
            self.assertEqual(calls[1], ["docker", "rm", "--force", name])

    def test_failed_or_interrupted_docker_export_leaves_no_partial_archive(self):
        for error in [subprocess.CalledProcessError(1, ["docker"]), KeyboardInterrupt()]:
            with self.subTest(error=type(error).__name__), tempfile.TemporaryDirectory() as temporary:
                temporary = Path(temporary)
                destination = temporary / "rootfs.tar"
                calls = []

                def run(command, **kwargs):
                    calls.append(command)
                    if command[1] == "run":
                        kwargs["stdout"].write(b"partial")
                        raise error
                    return subprocess.CompletedProcess(command, 0)

                with mock.patch.object(build.shutil, "which", return_value="docker"), \
                        mock.patch.object(build.subprocess, "run", side_effect=run):
                    with self.assertRaises(type(error)):
                        build.bootstrap(destination, "https://example.invalid", backend="docker")
                self.assertEqual(list(temporary.iterdir()), [])
                self.assertEqual(calls[1][:3], ["docker", "rm", "--force"])

    def test_bootstrap_preserves_existing_or_concurrently_created_archive(self):
        with tempfile.TemporaryDirectory() as temporary:
            temporary = Path(temporary)
            destination = temporary / "rootfs.tar"
            destination.write_bytes(b"original")
            with mock.patch.object(build.subprocess, "run") as run:
                with self.assertRaisesRegex(ValueError, "overwrite"):
                    build.bootstrap(destination, "https://example.invalid", backend="docker")
                run.assert_not_called()
            self.assertEqual(destination.read_bytes(), b"original")
            destination.unlink()

            def run(command, **kwargs):
                if command[1] == "run":
                    kwargs["stdout"].write(bytes(10240))
                    destination.write_bytes(b"concurrent")
                return subprocess.CompletedProcess(command, 0)

            with mock.patch.object(build.shutil, "which", return_value="docker"), \
                    mock.patch.object(build.subprocess, "run", side_effect=run):
                with self.assertRaises(FileExistsError):
                    build.bootstrap(destination, "https://example.invalid", backend="docker")
            self.assertEqual(destination.read_bytes(), b"concurrent")
            self.assertEqual(sorted(path.name for path in temporary.iterdir()), ["rootfs.tar"])

    def test_docker_rejects_non_archive_output_even_with_success_status(self):
        with tempfile.TemporaryDirectory() as temporary:
            temporary = Path(temporary)

            def run(command, **kwargs):
                if command[1] == "run":
                    kwargs["stdout"].write(b"not a tar archive")
                return subprocess.CompletedProcess(command, 0)

            with mock.patch.object(build.shutil, "which", return_value="docker"), \
                    mock.patch.object(build.subprocess, "run", side_effect=run):
                with self.assertRaisesRegex(ValueError, "valid rootfs tar"):
                    build.bootstrap(temporary / "rootfs.tar", "https://example.invalid", backend="docker")
            self.assertEqual(list(temporary.iterdir()), [])

    def test_native_bootstrap_keeps_linux_mode_and_does_not_invoke_docker(self):
        with tempfile.TemporaryDirectory() as temporary:
            temporary = Path(temporary)
            destination = temporary / "rootfs.tar"
            calls = []

            def run(command, **kwargs):
                calls.append(command)
                Path(command[-2]).write_bytes(bytes(10240))
                return subprocess.CompletedProcess(command, 0)

            with mock.patch.object(build.platform, "system", return_value="Linux"), \
                    mock.patch.object(build.shutil, "which", return_value="mmdebstrap"), \
                    mock.patch.object(build.subprocess, "run", side_effect=run):
                build.bootstrap(destination, "https://example.invalid", mode="unshare")
            self.assertEqual(len(calls), 1)
            self.assertEqual(calls[0][0], "mmdebstrap")
            self.assertIn("--mode=unshare", calls[0])
            self.assertEqual(destination.read_bytes(), bytes(10240))
            self.assertEqual(sorted(path.name for path in temporary.iterdir()), ["rootfs.tar"])

    def test_bootstrap_selects_trixie_amd64_and_requested_packages(self):
        command = build.bootstrap_command(Path("rootfs.tar"), "https://deb.debian.org/debian")
        self.assertIn("--architectures=amd64", command)
        self.assertEqual(command[-4:], ["trixie", "rootfs.tar", "https://deb.debian.org/debian",
                                       "deb https://deb.debian.org/debian-security trixie-security main"])
        for package in ["systemd-sysv", "xserver-xorg", "xinit", "xfce4", "xfce4-terminal", "dbus-x11"]:
            self.assertIn(package, build.PACKAGES)

    def test_security_updates_follow_the_default_mirror_only(self):
        mirror = "https://deb.debian.org/debian/"
        security = "deb https://deb.debian.org/debian-security trixie-security main"
        self.assertEqual(build.docker_bootstrap_command(mirror)[-4:], ["trixie", "-", mirror, security])
        snapshot = "https://snapshot.debian.org/archive/debian/20261001T000000Z/"
        command = build.bootstrap_command("rootfs.tar", snapshot)
        self.assertEqual(command[-3:], ["trixie", "rootfs.tar", snapshot])
        self.assertNotIn(security, command)

    def test_bootstrap_includes_network_clients_without_enabling_remote_servers(self):
        packages = ["openssh-client", "inetutils-telnet", "iproute2", "bind9-dnsutils",
                    "netcat-openbsd", "wget", "curl", "iputils-ping", "ca-certificates"]
        command = build.bootstrap_command(Path("rootfs.tar"), "https://deb.debian.org/debian")
        included = next(argument.removeprefix("--include=") for argument in command
                        if argument.startswith("--include=")).split(",")
        for package in packages:
            self.assertIn(package, included)
        self.assertEqual(len(included), len(set(included)))
        self.assertNotIn("openssh-server", included)
        self.assertNotIn("inetutils-telnetd", included)

    def test_desktop_uses_the_packaged_wallpaper_on_the_virtual_output(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / "debian.tar"
            archive(source, [(build.XFCE_WALLPAPER, b"jpeg", None)])
            result = build.assemble(source, root / "image")
            path = "debian/rootfs/" + build.XFDESKTOP_PROFILE
            with tarfile.open(result / "overlay.tar") as image:
                channel = ET.fromstring(image.extractfile(path).read())
                self.assertEqual(channel.get("name"), "xfce4-desktop")
                setting = channel
                for key in ("backdrop", "screen0", "monitorVirtual-1", "workspace0", "last-image"):
                    setting = setting.find(f"property[@name='{key}']")
                    self.assertIsNotNone(setting, key)
                self.assertEqual(setting.get("type"), "string")
                self.assertEqual(setting.get("value"), "/" + build.XFCE_WALLPAPER)
                self.assertEqual(image.extractfile("debian/rootfs" + setting.get("value")).read(), b"jpeg")
                self.assertNotIn("debian/rootfs/" + build.XFDESKTOP_USER, image.getnames())

    def test_wallpaper_preserves_existing_settings_and_requires_a_regular_file(self):
        photo = (build.XFCE_WALLPAPER, b"jpeg", None)
        svg = "usr/lib/x86_64-linux-gnu/gdk-pixbuf-2.0/2.10.0/loaders/libpixbufloader-svg.so"
        for entries in ([], [(build.XFCE_WALLPAPER, b"", None)],
                        [(build.XFCE_WALLPAPER, b"", (tarfile.SYMTYPE, "missing.jpg"))],
                        [photo, (svg, b"loader", None)],
                        [photo, (build.XFDESKTOP_PROFILE, b"system", None)],
                        [photo, (build.XFDESKTOP_USER, b"user", None)]):
            with self.subTest(entries=entries), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                source = root / "debian.tar"
                archive(source, entries)
                result = build.assemble(source, root / "image")
                with tarfile.open(result / "overlay.tar") as image:
                    for channel in (build.XFDESKTOP_PROFILE, build.XFDESKTOP_USER):
                        path = "debian/rootfs/" + channel
                        expected = [data for name, data, _ in entries if name == channel]
                        self.assertEqual(image.getnames().count(path), len(expected))
                        if expected:
                            self.assertEqual(image.extractfile(path).read(), expected[0])

    def test_xfwm_first_login_defaults_come_from_the_package(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / "debian.tar"
            defaults = (b'theme=Light & Dark\ntitle_font=Sans Bold 11\neasy_click=Super\n'
                        b'frame_opacity=92\nshow_frame_shadow=false\n'
                        b'use_compositing=true\nworkspace_count=7\n'
                        b'button_layout=bad\xff\ntitle_alignment=a\0b\ninactive_opacity=101\n'
                        b'popup_opacity=invalid\nshow_popup_shadow=invalid\n')
            archive(source, [("usr/share/xfwm4/defaults", defaults, None)])
            result = build.assemble(source, root / "image")
            path = "debian/rootfs/" + build.XFWM_PROFILE
            with tarfile.open(result / "overlay.tar") as image:
                data = image.extractfile(path).read()
                self.assertEqual(data, (result / "overlay" / path).read_bytes())
                self.assertEqual(image.extractfile("debian/rootfs/usr/share/xfwm4/defaults").read(),
                                 defaults)
            entries = ET.fromstring(data).find("property[@name='general']")
            settings = {e.get("name"): (e.get("type"), e.get("value")) for e in entries}
            self.assertEqual(len(entries), len(settings))
            self.assertEqual(settings, {
                "use_compositing": ("bool", "false"),
                "theme": ("string", "Light & Dark"),
                "title_font": ("string", "Sans Bold 11"),
                "easy_click": ("string", "Super"),
                "frame_opacity": ("int", "92"),
                "show_frame_shadow": ("bool", "false"),
            })

    def test_fresh_panel_uses_vendor_layout_once_in_a_private_directory(self):
        vendor = "etc/xdg/xfce4/panel/default.xml"
        channel = "xfce4/xfconf/xfce-perchannel-xml/xfce4-panel.xml"
        personal = "root/.config/" + channel
        defaults = (b'<channel name="xfce4-panel"><property name="configver" type="int" value="2"/>'
                    b'<property name="panels" type="array"/></channel>')
        home = ("root", b"", (tarfile.DIRTYPE, ""))
        for label, extra, layout in [
            ("fresh", [], defaults),
            ("custom", [(personal, b"previous", None)], defaults),
            ("system", [("etc/xdg/" + channel, b"custom", None)], defaults),
            ("symlink", [("root/.config", b"", (tarfile.SYMTYPE, "../etc"))], defaults),
            ("invalid", [], b"not xml"),
        ]:
            with self.subTest(label=label), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                source = root / "debian.tar"
                archive(source, [home, (vendor, layout, None), *extra])
                result = build.assemble(source, root / "image")
                with tarfile.open(result / "overlay.tar") as image:
                    path = "debian/rootfs/" + personal
                    self.assertEqual(image.extractfile("debian/rootfs/" + vendor).read(), layout)
                    if label == "fresh":
                        self.assertEqual(image.extractfile(path).read(), defaults)
                        self.assertEqual(image.getmember(path).mode, 0o600)
                        self.assertEqual(image.getmember("debian/rootfs/root/.config").mode, 0o700)
                    elif label == "custom":
                        self.assertEqual(image.extractfile(path).read(), b"previous")
                    else:
                        self.assertNotIn(path, image.getnames())

    def test_merged_usr_profiles_dns_and_shared_payload(self):
        with tempfile.TemporaryDirectory() as temporary:
            temporary = Path(temporary)
            source = temporary / "rootfs.tar"
            archive(source)
            shared = temporary / "shared"
            (shared / "lib").mkdir(parents=True)
            (shared / "lib/crt1.o").write_bytes(b"object")
            output = build.assemble(source, temporary / "image", shared)
            guest = output / "overlay/debian/rootfs"
            self.assertFalse((guest / "etc/resolv.conf").exists())
            self.assertEqual((guest / "opt/nanami/lib/crt1.o").read_bytes(), b"object")
            with tarfile.open(output / "overlay.tar") as image:
                self.assertEqual(image.getmember("debian/rootfs/bin").linkname, "usr/bin")
                self.assertEqual(image.getmember("debian/rootfs/usr/bin/dash").mode, 0o755)
                self.assertNotIn("debian/rootfs/etc/resolv.conf", image.getnames())
            config = json.loads((output / "overlay/debian-desktop/config.json").read_text())
            self.assertEqual(config["root"]["path"], "../debian/rootfs")
            self.assertEqual(config["annotations"]["io.nanami.graphics"], "true")
            self.assertIn("--desktop", config["process"]["args"])
            self.assertIn("NANAMI_WINDOW_CURSOR=1", config["process"]["env"])
            xorg = (guest / "etc/X11/xorg-nanami.conf").read_text()
            self.assertIn('/dev/dri/card0', xorg)
            modules = guest / "etc/X11"
            kms = (modules / "nanami-kms.d/10-modules.conf").read_text()
            graphics = (modules / "nanami-graphics.d/10-modules.conf").read_text()
            self.assertIn('Disable "glx"', kms)
            self.assertIn('Load "glx"', graphics)
            self.assertNotIn('"glx"', xorg)
            self.assertIn('Option "AccelMethod" "none"', xorg)
            self.assertIn('Option "Device" "/dev/input/event0"', xorg)
            self.assertIn('Option "Device" "/dev/input/event1"', xorg)
            self.assertIn('Option "AccelerationScheme" "none"', xorg)
            init = (guest / "init").read_text()
            self.assertIn('/usr/bin/dbus-uuidgen > /etc/machine-id', init)
            self.assertIn('/usr/bin/dbus-run-session /usr/bin/xfce4-session', init)
            self.assertIn('export GSETTINGS_BACKEND=keyfile', init)
            self.assertIn('-configdir "$modules"', init)
            select = init[init.index("    modules="):init.index("    exec /usr/bin/xinit")]
            for env, expected in [({}, "nanami-kms.d"), ({"NANAMI_XORG_GLX": "1"}, "nanami-graphics.d")]:
                path = subprocess.check_output(
                    ["/bin/sh", "-eu", "-c", select + 'printf %s "$modules"'], env=env, text=True)
                self.assertEqual(path, "/etc/X11/" + expected)
            # Evaluate only the packaged export. Leave /init's filesystem
            # setup and Xorg startup to the guest.
            desktop = init.split('if [ "${1:-}" = "--desktop" ]', 1)[1]
            settings, launch = desktop.split('exec /usr/bin/xinit ', 1)
            self.assertIn('/usr/bin/Xorg :0 -nolisten tcp -noreset -keeptty -dumbSched "$@"', launch)
            for env, expected in [({}, "-nocursor"), ({"NANAMI_WINDOW_CURSOR": "0"}, "-nocursor"),
                                  ({"NANAMI_WINDOW_CURSOR": "1"}, "")]:
                for user, server_args in [
                    ("root", ["-config", "/etc/X11/xorg-nanami.conf", "-configdir", "/etc/X11/nanami-kms.d",
                              "-logfile", "/tmp/Xorg.0.log"]),
                    ("nanami", ["-config", "xorg-nanami.conf", "-configdir", "nanami-kms.d"]),
                ]:
                    options = subprocess.check_output(
                        ["/bin/sh", "-eu", "-c", select + 'printf "%s\\n" "$@"', "init", "--desktop"],
                        env={**env, "USER": user}, text=True)
                    self.assertEqual(options.splitlines(), expected.split() + server_args)
            variable = 'MESA_DISK_CACHE_DATABASE_NUM_PARTS'
            setting, = [line for line in settings.splitlines()
                        if line.strip().startswith('export ' + variable + '=')]
            for env, expected in [({}, '1'), ({variable: '50'}, '50')]:
                exported = subprocess.check_output(
                    ['/bin/sh', '-eu', '-c', setting + '\n/usr/bin/env'], env=env, text=True)
                self.assertIn(f'{variable}={expected}', exported.splitlines())
            self.assertFalse((guest / "etc/apt/apt.conf.d/99nanami").exists())
            xfwm = (guest / "etc/xdg/xfce4/xfconf/xfce-perchannel-xml/xfwm4.xml").read_text()
            self.assertIn('name="use_compositing" type="bool" value="false"', xfwm)
            self.assertFalse((guest / "etc/xdg/autostart/nanami-desktop-test.desktop").exists())
            with self.assertRaisesRegex(ValueError, "already exists"):
                build.assemble(source, output)

    def test_rejects_escaping_paths_and_symlink_parent_without_host_writes(self):
        for extra in [[("../escape", b"bad", None)],
                      [("outside", b"", (tarfile.SYMTYPE, "/tmp")), ("outside/escape", b"bad", None)]]:
            with self.subTest(extra=extra), tempfile.TemporaryDirectory() as temporary:
                temporary = Path(temporary)
                source = temporary / "rootfs.tar"
                archive(source, extra)
                with self.assertRaises(ValueError):
                    build.assemble(source, temporary / "output")
                self.assertFalse((temporary / "output").exists())
                self.assertEqual(sorted(path.name for path in temporary.iterdir()), ["rootfs.tar"])

    def test_hardlinks_and_guest_absolute_symlinks_are_preserved(self):
        with tempfile.TemporaryDirectory() as temporary:
            temporary = Path(temporary)
            source = temporary / "rootfs.tar"
            archive(source, [("usr/bin/sh", b"", (tarfile.LNKTYPE, "./usr/bin/dash")),
                             ("absolute", b"", (tarfile.SYMTYPE, "/guest-only/path"))])
            output = build.assemble(source, temporary / "output")
            with tarfile.open(output / "overlay.tar") as image:
                self.assertEqual(image.getmember("debian/rootfs/usr/bin/sh").linkname, "debian/rootfs/usr/bin/dash")
                self.assertEqual(image.getmember("debian/rootfs/absolute").linkname, "/guest-only/path")

    def test_case_distinct_linux_names_do_not_need_case_sensitive_host_storage(self):
        with tempfile.TemporaryDirectory() as temporary:
            temporary = Path(temporary)
            source = temporary / "rootfs.tar"
            archive(source, [("usr/bin/thunar", b"binary", None),
                             ("usr/bin/Thunar", b"", (tarfile.SYMTYPE, "thunar"))])
            output = build.assemble(source, temporary / "output")
            with tarfile.open(output / "overlay.tar") as image:
                self.assertEqual(image.extractfile("debian/rootfs/usr/bin/thunar").read(), b"binary")
                self.assertEqual(image.getmember("debian/rootfs/usr/bin/Thunar").linkname, "thunar")

    def test_refuses_non_trixie_without_publishing_partial_output(self):
        with tempfile.TemporaryDirectory() as temporary:
            temporary = Path(temporary)
            source = temporary / "rootfs.tar"
            with tarfile.open(source, "w") as output:
                entry = tarfile.TarInfo("etc/debian_version")
                entry.size = 3
                output.addfile(entry, io.BytesIO(b"12\n"))
            with self.assertRaisesRegex(ValueError, "trixie"):
                build.assemble(source, temporary / "output")
            self.assertFalse((temporary / "output").exists())


if __name__ == "__main__":
    unittest.main()
