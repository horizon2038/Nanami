"""Exercise the complete disk interface without network access or a hypervisor."""
from concurrent.futures import ThreadPoolExecutor
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import subprocess
import tarfile
import tempfile
import threading
import unittest
from unittest import mock

import build
from test_build import archive


spec = importlib.util.spec_from_file_location("foreign", build.REPO / "xtask/foreign.py")
foreign = importlib.util.module_from_spec(spec)
spec.loader.exec_module(foreign)
GUEST = build.HERE / "graphics.toml"


class RecipeTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.cache = self.root / "cache"
        self.output = self.root / "disk"
        self.options = ["disk", "--cache-dir", str(self.cache), "--output", str(self.output)]

    def test_same_target_and_inputs_on_apple_silicon_and_linux(self):
        for system, arch in (("Darwin", "arm64"), ("Linux", "x86_64")):
            with self.subTest(system=system), mock.patch("platform.system", return_value=system), \
                    mock.patch("platform.machine", return_value=arch), mock.patch("shutil.which", return_value="docker"):
                args = build.arguments(self.options)
                self.assertEqual(args.bootstrap_backend, "docker")
                self.assertEqual(args.rootfs_tar, self.cache / "trixie-amd64-graphics-sudo.tar")
                self.assertEqual(args.size_mib, 2048)
                self.assertTrue(args.image and args.bootstrap and args.with_graphics and args.with_graphics_checks)
                self.assertFalse(args.with_tests)
                self.assertIsNone(args.shared_linux_dir)
                cmd = build.docker_bootstrap_command(args.mirror, graphics=args.with_graphics)
                self.assertEqual(cmd[cmd.index("--platform") + 1], "linux/amd64")
                self.assertIn("--architectures=amd64", cmd)
                self.assertTrue(any("mesa-vulkan-drivers" in x for x in cmd))
        with mock.patch("platform.system", return_value="Linux"), mock.patch("platform.machine", return_value="x86_64"):
            args = build.arguments([*self.options, "--mode", "unshare"])
            self.assertEqual(args.bootstrap_backend, "native")
        with mock.patch("platform.system", return_value="Darwin"), mock.patch("platform.machine", return_value="arm64"), \
                mock.patch("sys.stderr", io.StringIO()), self.assertRaises(SystemExit):
            build.arguments([*self.options, "--builder", "native"])

    def test_audio_disk_caches_are_separate_with_and_without_browsers(self):
        self.cache.mkdir()
        for browsers in (False, True):
            options = self.options + (["--with-browsers"] if browsers else [])
            source = build.arguments(options).rootfs_tar
            source.write_bytes(b"original")
            options.append("--with-audio")
            fresh = build.arguments(options)
            self.assertTrue(fresh.bootstrap)
            self.assertEqual(fresh.rootfs_tar, source.with_name(source.stem + "-audio.tar"))
            with mock.patch("sys.stderr", io.StringIO()), self.assertRaises(SystemExit):
                build.arguments([*options, "--offline"])
            fresh.rootfs_tar.touch()
            self.assertFalse(build.arguments([*options, "--offline"]).bootstrap)
            self.assertEqual(source.read_bytes(), b"original")

    def test_browser_disk_has_a_separate_archive_and_offline_cache(self):
        self.cache.mkdir()
        original = self.cache / "trixie-amd64-graphics-sudo.tar"
        original.write_bytes(b"keep")
        legacy = self.cache / "trixie-amd64-graphics-browsers.tar"
        legacy.write_bytes(b"without GStreamer GL")
        options = [*self.options, "--with-browsers"]
        self.assertEqual(build.arguments(self.options).rootfs_tar, original)
        fresh = build.arguments(options)
        self.assertTrue(fresh.bootstrap)
        self.assertEqual(fresh.size_mib, 4096)
        self.assertEqual(build.arguments([*options, "--size-mib", "5100"]).size_mib, 5100)
        self.assertEqual(fresh.rootfs_tar, self.cache / "trixie-amd64-graphics-browsers-media-sudo.tar")
        with mock.patch("sys.stderr", io.StringIO()), self.assertRaises(SystemExit):
            build.arguments([*options, "--offline"])
        fresh.rootfs_tar.touch()
        cached = build.arguments([*options, "--offline"])
        self.assertEqual(cached.rootfs_tar, fresh.rootfs_tar)
        self.assertFalse(cached.bootstrap)
        self.assertEqual(original.read_bytes(), b"keep")
        self.assertEqual(legacy.read_bytes(), b"without GStreamer GL")
        manual = ["--with-browsers", "--cache-dir", str(self.cache), "--print-bootstrap-command"]
        self.assertEqual(build.arguments(manual).rootfs_tar, self.cache / "trixie-amd64-browsers-media-sudo.tar")
        self.assertEqual(build.arguments([*manual, "--with-graphics"]).rootfs_tar, fresh.rootfs_tar)
        self.assertEqual(build.arguments([*options, "--rootfs-tar", str(original)]).rootfs_tar, original)

    def test_disk_leaves_server_dependencies_to_cargo(self):
        with mock.patch.dict(os.environ, {"NANAMI_INTEL_TEST_OBSERVER": "1"}, clear=True):
            args = build.arguments([*self.options, "--builder", "docker"])
            env = build.build_environment(args)
        self.assertEqual(env["NANAMI_BUILD_BACKEND"], "docker")
        self.assertEqual(env["NANAMI_BUILD_CACHE"], str(self.cache))
        self.assertFalse(any(k.startswith(("NANAMI_INTEL_", "NANAMI_VENUS_")) for k in env))
        recipe = foreign.tomllib.loads(GUEST.read_text())
        paths = [p.relative_to(build.REPO).as_posix() for p in foreign.inputs(GUEST, recipe)]
        self.assertFalse(any("intel-graphics-server" in p or "nanami-venus/native" in p for p in paths))
        self.assertEqual(recipe["sources"], ["mesa"])
        self.assertFalse(any(k.endswith(".a") for k in recipe["outputs"]))

    def test_reject_conflicts_before_network_or_build(self):
        for options in (["--offline"], ["--size-mib", "511"], ["--intel-observer"], ["--venus-build", "custom"],
                        ["--rootfs-tar", str(self.root / "missing")], ["--builder", "docker", "--mode", "unshare"]):
            with self.subTest(options=options), mock.patch("sys.stderr", io.StringIO()), self.assertRaises(SystemExit):
                build.arguments([*self.options, *options])
        self.output.mkdir()
        with mock.patch.object(build, "bootstrap") as bootstrap, mock.patch("sys.stderr", io.StringIO()):
            with self.assertRaises(SystemExit):
                build.main(self.options)
            bootstrap.assert_not_called()

    def test_manual_observer_still_needs_both_custom_drivers(self):
        options = ["--image", "--with-graphics", "--with-tests", "--intel-observer", "--bootstrap",
                   "--output", str(self.output)]
        with mock.patch.dict(os.environ, {}, clear=True), mock.patch("sys.stderr", io.StringIO()):
            with self.assertRaises(SystemExit):
                build.arguments([*options, "--venus-build", "guest"])
            os.environ["NANAMI_INTEL_MESA"] = "private"
            with self.assertRaises(SystemExit):
                build.arguments(options)
            self.assertTrue(build.arguments([*options, "--venus-build", "guest"]).intel_observer)

    def test_cached_sources_must_match_pins_before_reuse(self):
        url = "https://example.invalid/source.tar"
        checksum = hashlib.sha256(b"release").hexdigest()
        with mock.patch.object(foreign.subprocess, "run") as run:
            with self.assertRaisesRegex(ValueError, "offline"):
                foreign.fetch(self.root, url, checksum, True)
            path = self.root / "source.tar"
            path.write_bytes(b"release")
            self.assertEqual(foreign.fetch(self.root, url, checksum, True), path)
            path.write_bytes(b"corrupt")
            with self.assertRaisesRegex(ValueError, "SHA-256"):
                foreign.fetch(self.root, url, checksum, False)
            self.assertEqual(path.read_bytes(), b"corrupt")
            run.assert_not_called()

    def test_container_output_must_match_requested_regular_files(self):
        for i, entry in enumerate(("../outside", "other", "vk-check", "symlink")):
            path = self.root / "export.tar"
            with tarfile.open(path, "w") as output:
                item = tarfile.TarInfo("vk-check" if entry == "symlink" else entry)
                if entry == "symlink":
                    item.type, item.linkname = tarfile.SYMTYPE, "../outside"
                else:
                    item.size = 1
                output.addfile(item, io.BytesIO(b"x"))
            with self.subTest(entry=entry), self.assertRaises(ValueError):
                foreign.unpack(path, self.root / str(i), ("vk-check", "gl-check"))
            self.assertFalse((self.root / "outside").exists())

    def test_portable_outputs_are_checked_before_offline_reuse(self):
        def compiler(manifest, recipe, paths, sources, work, result, image):
            result.mkdir()
            for name in recipe["outputs"]:
                (result / name).parent.mkdir(parents=True, exist_ok=True)
                (result / name).write_bytes(name.encode())

        options = (GUEST, self.cache, "docker", build.DOCKER_IMAGE)
        with mock.patch.object(foreign, "container_build", side_effect=compiler) as compile_, \
                mock.patch.object(foreign, "fetch") as fetch, mock.patch("sys.stderr", io.StringIO()):
            with self.assertRaisesRegex(ValueError, "offline"):
                foreign.prepare(*options, offline=True)
            fetch.assert_not_called()
            cached = foreign.prepare(*options, offline=False)
            with mock.patch("platform.system", return_value="Darwin"), mock.patch("platform.machine", return_value="arm64"):
                self.assertEqual(foreign.prepare(*options, offline=True), cached)
            registry = self.root / "test.toml"
            pins = foreign.REGISTRY.read_text()
            with mock.patch.object(foreign, "REGISTRY", registry):
                registry.write_text(pins + '\n[unrelated]\nurl = "other"\n')
                self.assertEqual(foreign.prepare(*options, offline=True), cached)
                registry.write_text(pins.replace("[mesa]", '[mesa]\nrevision = "new"'))
                with self.assertRaisesRegex(ValueError, "offline"):
                    foreign.prepare(*options, offline=True)
            compile_.assert_called_once()
            (cached / "gl-check").write_bytes(b"damaged")
            with self.assertRaisesRegex(ValueError, "damaged"):
                foreign.prepare(*options, offline=True)

    def test_concurrent_publication_preserves_one_complete_artifact(self):
        ready = threading.Barrier(2, timeout=10)

        def compiler(manifest, recipe, paths, sources, work, result, image):
            result.mkdir()
            for name in recipe["outputs"]:
                (result / name).parent.mkdir(parents=True, exist_ok=True)
                (result / name).write_bytes(name.encode())
            ready.wait()

        args = (GUEST, self.cache, "docker", build.DOCKER_IMAGE)
        with mock.patch.object(foreign, "container_build", side_effect=compiler), \
                mock.patch.object(foreign, "fetch"), ThreadPoolExecutor(max_workers=2) as pool:
            builds = [pool.submit(foreign.prepare, *args, offline=False) for _ in range(2)]
            first, second = (job.result() for job in builds)
        self.assertEqual(first, second)
        self.assertEqual(list(first.parent.iterdir()), [first])
        self.assertEqual((first / "vk-check").read_bytes(), b"vk-check")

    def cached_graphics(self):
        self.cache.mkdir()
        tar = self.cache / "trixie-amd64-graphics-sudo.tar"
        archive(tar, [(name, b"test", None) for name in [
            build.VENUS_ICD, "usr/lib/x86_64-linux-gnu/libvulkan_virtio.so",
            "usr/lib/x86_64-linux-gnu/dri/zink_dri.so", "usr/bin/vulkaninfo"]])
        artifact = self.cache / "amd64"
        for name in foreign.tomllib.loads(GUEST.read_text())["outputs"]:
            (artifact / name).parent.mkdir(parents=True, exist_ok=True)
            data = b'{"ICD":{"library_path":"test"}}' if name.endswith(".json") else b"\x7fELF\x02\x01" + bytes(12) + b"\x3e\x00"
            (artifact / name).write_bytes(data)
        (artifact / "checksums.json").write_text("{}")
        return artifact

    def test_observer_uses_server_recipes_only_for_explicit_negative_tests(self):
        artifact = self.cached_graphics()
        for observe in (True, False):
            output = self.root / ("observer" if observe else "smoke")
            args = ["disk", "--cache-dir", str(self.cache), "--output", str(output),
                    "--builder", "docker", "--offline", "--with-tests"]
            if observe:
                args.append("--intel-observer")
            helpers = []

            def cargo(command, **kwargs):
                env = kwargs["env"]
                self.assertEqual(env["NANAMI_BUILD_BACKEND"], "docker")
                self.assertEqual(env["NANAMI_BUILD_CACHE"], str(self.cache))
                self.assertIn("--offline", command)
                if "--bin" in command:
                    self.assertNotIn("NANAMI_INTEL_TEST_OBSERVER", env)
                    binary = command[command.index("--bin") + 1]
                    helpers.append(binary)
                    if binary == "intel-icd-check":
                        features = command[command.index("--features") + 1]
                        self.assertEqual(set(features.split(",")), {"graphics", "guest-observer"})
                    return
                self.assertIn("--graphics", command)
                self.assertEqual(env.get("NANAMI_INTEL_TEST_OBSERVER"), "1" if observe else None)
                self.assertEqual([Path(command[i + 1]).name for i, arg in enumerate(command)
                                  if arg == "--linux-bin"], helpers)
                Path(command[command.index("--output-image") + 1]).write_bytes(b"disk")

            with self.subTest(observer=observe), mock.patch.dict(
                    os.environ, {"NANAMI_INTEL_TEST_OBSERVER": "1"}, clear=True), \
                    mock.patch.object(build, "desktop_probe"), mock.patch("sys.stdout", io.StringIO()), \
                    mock.patch.object(build.subprocess, "check_output", return_value=str(artifact)), \
                    mock.patch.object(build.subprocess, "run", side_effect=cargo):
                build.main(args)
                self.assertEqual(helpers, ["negoto-smoke", "intel-icd-check"] if observe else ["negoto-smoke"])
                manifest = json.loads((output / "manifest.json").read_text())
                self.assertTrue(manifest["test_autostart"])
                self.assertEqual(manifest["graphics"], "intel-observer" if observe else "auto")

    def test_browsers_select_the_private_vendor_only_with_zink(self):
        script = (build.HERE / "browser-zink").read_text()
        probe = script + """\nprintf '%s\\n' "${__GLX_VENDOR_LIBRARY_NAME:-}" "${__EGL_VENDOR_LIBRARY_FILENAMES:-}" "$@" """
        for env, expected in (
                ({}, ["", ""]),
                ({"GALLIUM_DRIVER": "llvmpipe"}, ["", ""]),
                ({"GALLIUM_DRIVER": "zink"}, ["nanami", "/usr/lib/nanami/venus/zink.json"]),
                ({"GALLIUM_DRIVER": "zink", "__GLX_VENDOR_LIBRARY_NAME": "mesa",
                  "__EGL_VENDOR_LIBRARY_FILENAMES": "/override"}, ["mesa", "/override"])):
            args = ["-F", "file:///a b"]
            output = subprocess.check_output(["/bin/sh", "-eu", "-c", probe, "browser", *args], env=env, text=True)
            self.assertEqual(output.splitlines(), expected + args)

    def test_browser_gbm_uses_only_the_matching_private_backend(self):
        script = (build.HERE / "browser-zink").read_text()
        probe = script + '\nprintf "%s\\n" "${GBM_BACKENDS_PATH-unset}" "${GBM_BACKEND-unset}"'
        gpu = {"GALLIUM_DRIVER": "zink"}
        for env, expected in (
                ({}, "unset"),
                ({"GALLIUM_DRIVER": "llvmpipe"}, "unset"),
                (gpu, "/usr/lib/nanami/venus/gbm"),
                (dict(gpu, __GLX_VENDOR_LIBRARY_NAME="mesa"), "unset"),
                (dict(gpu, __EGL_VENDOR_LIBRARY_FILENAMES="/override"), "unset"),
                (dict(gpu, GBM_BACKENDS_PATH="/custom path"), "/custom path"),
                (dict(gpu, GBM_BACKENDS_PATH=""), ""),
                (dict(gpu, GBM_BACKEND="custom"), "unset")):
            with self.subTest(env=env):
                output = subprocess.check_output(["/bin/sh", "-eu", "-c", probe], env=env, text=True)
                self.assertEqual(output.splitlines(), [expected, env.get("GBM_BACKEND", "unset")])

    def test_chromium_gpu_defaults_preserve_overrides_and_browser_arguments(self):
        script = "".join((build.HERE / name).read_text() for name in ("browser-zink", "chromium-vulkan"))
        probe = script + """\nprintf '%s\\n' "${CHROMIUM_FLAGS:-}" "$@" """
        flags = "--enable-gpu-rasterization"
        defaults = flags + " --use-vulkan=native --use-angle=vulkan --enable-features=SyncPointGraphValidation,Vulkan"
        gpu = {"GALLIUM_DRIVER": "zink"}
        for env, explicit, expected in (
                ({}, [], flags), ({"GALLIUM_DRIVER": "llvmpipe"}, [], flags),
                (gpu, [], defaults),
                (dict(gpu, DISPLAY=":0", XDG_SESSION_TYPE="x11"), [], defaults),
                (dict(gpu, WAYLAND_DISPLAY="wayland-1"), [], flags),
                (dict(gpu, DISPLAY=":0", XDG_SESSION_TYPE="wayland"), [], flags),
                (dict(gpu, CHROMIUM_FLAGS="--ozone-platform=wayland"), [], "--ozone-platform=wayland"),
                (gpu, ["--ozone-platform=wayland"], flags),
                (gpu, ["--ozone-platform=x11"], defaults),
                (dict(gpu, NANAMI_CHROMIUM_VULKAN="0"), [], flags),
                (dict(gpu, __GLX_VENDOR_LIBRARY_NAME="mesa"), [], flags),
                (dict(gpu, __EGL_VENDOR_LIBRARY_FILENAMES="/override"), [], flags),
                (dict(gpu, CHROMIUM_FLAGS="--use-angle=gl"), [], "--use-angle=gl"),
                (dict(gpu, CHROMIUM_FLAGS=defaults), [], defaults),
                (gpu, ["--disable-gpu"], flags),
                (gpu, ["--disable-features=Vulkan"], flags),
                (gpu, ["--enable-features=Foo"], flags),
                (gpu, ["--use-angle=gl"], flags),
                (gpu, ["--use-gl=desktop"], flags),
                (gpu, ["--use-vulkan=swiftshader"], flags)):
            args = ["--user-data-dir=/tmp/two words", *explicit, "file:///a b?x=--use-gl=gl"]
            with self.subTest(env=env, explicit=explicit):
                output = subprocess.check_output(["/bin/sh", "-eu", "-c", probe, "chromium", *args],
                                                 env={"CHROMIUM_FLAGS": flags, **env}, text=True)
                self.assertEqual(output.splitlines(), [expected, *args])

    def test_private_xorg_driver_does_not_replace_packaged_files(self):
        root = self.root / "dest"
        for path in (build.DRI3_DRIVER, "etc/X11/xorg-nanami-dri3.conf", "usr/lib/nanami/dri3/COPYING"):
            with self.subTest(path=path), self.assertRaisesRegex(ValueError, "private Xorg driver"):
                build.install_xorg({path: object()}, root, self.cache, set())
        self.assertFalse(root.exists())

    def test_private_zink_refuses_replacements(self):
        vendor = self.cache / "zink"
        vendor.mkdir(parents=True)
        root = self.cache / "root"
        first = build.ZINK_LIBRARIES[0]
        for name in (*build.ZINK_LIBRARIES, "dri_gbm.so"):
            (vendor / name).write_bytes(b"\x7fELF\x02\x01" + bytes(12) + b"\x3e\x00")
        (vendor / "zink.json").write_text('{"ICD":{"library_path":"libEGL_mesa.so.0"}}')
        with self.assertRaisesRegex(ValueError, "conflicts with packaged"):
            build.install_zink({"usr/lib/x86_64-linux-gnu/" + first: None}, root, vendor, set())
        with self.assertRaisesRegex(ValueError, "private GLVND vendor conflicts"):
            build.install_zink({"usr/lib/nanami/venus/gbm/dri_gbm.so": None}, root, vendor, set())
        with self.assertRaisesRegex(ValueError, "unexpected private EGL vendor"):
            build.install_zink({}, root, vendor, set())
        self.assertFalse((root / build.SURF_DIR / "bin/surf").exists())

    def test_surf_upload_respects_browser_and_gstreamer_overrides(self):
        hook = (build.HERE / "browser-zink").read_text() + (build.HERE / "surf-gstreamer").read_text()

        def env(**changes):
            values = {"HOME": "/home/test", "GALLIUM_DRIVER": "zink", **changes}
            output = subprocess.check_output(["sh", "-eu", "-c", hook + "env"], env=values, text=True)
            return dict(line.split("=", 1) for line in output.splitlines() if line.startswith("GST_"))

        plugin = "/usr/lib/nanami/surf/gstreamer-1.0"
        registry = "/gstreamer-1.0/registry.nanami-surf.x86_64.bin"
        self.assertEqual(env(), {"GST_PLUGIN_PATH_1_0": plugin,
                                 "GST_REGISTRY_1_0": "/home/test/.cache" + registry})
        self.assertEqual(env(XDG_CACHE_HOME="/home/test/my cache")["GST_REGISTRY_1_0"],
                         "/home/test/my cache" + registry)
        self.assertFalse(env(HOME=""))
        self.assertFalse(env(GALLIUM_DRIVER="llvmpipe"))
        self.assertFalse(env(__GLX_VENDOR_LIBRARY_NAME="mesa"))
        self.assertFalse(env(__EGL_VENDOR_LIBRARY_FILENAMES="/tmp/explicit.json"))
        for name in ("GST_PLUGIN_PATH", "GST_PLUGIN_SYSTEM_PATH", "GST_REGISTRY"):
            for suffix in ("", "_1_0"):
                for value in ("", "/tmp/explicit"):
                    settings = {name + suffix: value}
                    self.assertEqual(env(**settings), settings)

    def test_gpu_browser_disk_builds_private_surf_without_replacing_debian(self):
        graphics = self.cached_graphics()
        recipe = build.HERE / "surf.toml"
        surf = self.cache / "gpu-browser"
        surf.mkdir()
        binary = (graphics / "vk-check").read_bytes()
        for name in ("surf", "webext-surf.so", "libgstopengl.so"):
            (surf / name).write_bytes(binary)
        (surf / "LICENSE").write_text("license")
        (surf / "COPYING").write_text("plugin license")
        zink = self.cache / "zink"
        zink.mkdir()
        checksums = {}
        for name in (*build.ZINK_LIBRARIES, "dri_gbm.so"):
            (zink / name).write_bytes(binary)
            checksums[name] = hashlib.sha256(binary).hexdigest()
        (zink / "zink.json").write_text('{"ICD":{"library_path":"libEGL_nanami.so.0"}}')
        checksums["zink.json"] = hashlib.sha256((zink / "zink.json").read_bytes()).hexdigest()
        (zink / "checksums.json").write_text(json.dumps(checksums))
        vendor = build.HERE / "zink.toml"
        xorg = build.HERE / "xorg.toml"
        display = self.cache / "display"
        modules = {
            build.DRI3_DRIVER: binary,
            "etc/X11/xorg-nanami-dri3.conf": b"DRI3 config",
            "usr/lib/nanami/dri3/COPYING": b"Xorg license",
        }
        for name, data in modules.items():
            (display / name).parent.mkdir(parents=True, exist_ok=True)
            (display / name).write_bytes(data)
        source = self.cache / "trixie-amd64-graphics-browsers-media-sudo.tar"
        programs = list(build.BROWSER_PROGRAMS) + [
            build.VENUS_ICD, "usr/lib/x86_64-linux-gnu/libvulkan_virtio.so",
            "usr/lib/x86_64-linux-gnu/dri/zink_dri.so", "usr/bin/vulkaninfo",
            *(f"{build.GST_DIR}/libgst{p}.so" for p in build.GST_VIDEO)]
        archive(source, [(name, b"packaged", None) for name in programs] + [
            ("etc/passwd", b"root:x:0:0::/root:/bin/sh\n", None),
            ("etc/group", b"root:x:0:\n", None)])
        calls = []

        def prepare(command, **kwargs):
            self.assertEqual(kwargs["env"]["NANAMI_BUILD_BACKEND"], "docker")
            self.assertEqual(kwargs["env"]["CARGO_NET_OFFLINE"], "true")
            calls.append(command[-1])
            return str({GUEST: graphics, recipe: surf, vendor: zink, xorg: display}[command[-1]])

        def xtask(command, **kwargs):
            with tarfile.open(command[command.index("--linux-rootfs-tar") + 1]) as overlay:
                base = "debian/rootfs/"
                private = base + "usr/lib/nanami/surf/"
                for name, data in modules.items():
                    member = overlay.getmember(base + name)
                    self.assertEqual(overlay.extractfile(member).read(), data)
                    self.assertEqual((member.uid, member.gid, member.mode & 0o777), (0, 0, 0o644))
                self.assertEqual(overlay.extractfile(base + "usr/bin/surf").read(), b"packaged")
                system = base + build.GST_DIR + "/libgstopengl.so"
                self.assertEqual(overlay.extractfile(system).read(), b"packaged")
                self.assertEqual(overlay.extractfile(private + "COPYING.gst").read(), b"plugin license")
                for name in ("libexec/surf", "extensions/webext-surf.so", "gstreamer-1.0/libgstopengl.so"):
                    member = overlay.getmember(private + name)
                    self.assertEqual(overlay.extractfile(member).read(), binary)
                    self.assertEqual((member.uid, member.gid), (0, 0))
                    self.assertFalse(member.mode & 0o022)
                for name in ("bin/surf", "libexec/surf"):
                    self.assertTrue(overlay.getmember(private + name).mode & 1)
                launcher = overlay.extractfile(private + "bin/surf").read()
                hook = overlay.getmember(base + "etc/chromium.d/nanami-zink")
                self.assertEqual(hook.mode & 0o777, 0o644)
                vendor = (build.HERE / "browser-zink").read_bytes()
                self.assertEqual(overlay.extractfile(hook).read(), vendor + (build.HERE / "chromium-vulkan").read_bytes())
                upload = (build.HERE / "surf-gstreamer").read_bytes()
                self.assertEqual(launcher, b'#!/bin/sh\n' + vendor + upload +
                                 b'exec /usr/lib/nanami/surf/libexec/surf "$@"\n')
                for lib in build.ZINK_LIBRARIES:
                    member = overlay.getmember(base + "usr/lib/x86_64-linux-gnu/" + lib)
                    self.assertEqual(overlay.extractfile(member).read(), binary)
                    self.assertFalse(member.mode & 0o022)
                backend = overlay.getmember(base + "usr/lib/nanami/venus/gbm/dri_gbm.so")
                self.assertEqual(overlay.extractfile(backend).read(), binary)
                self.assertFalse(backend.mode & 0o022)
                self.assertNotIn(base + "usr/lib/x86_64-linux-gnu/gbm/dri_gbm.so", overlay.getnames())
                egl = overlay.extractfile(base + "usr/lib/nanami/venus/zink.json")
                self.assertEqual(hashlib.sha256(egl.read()).hexdigest(), checksums["zink.json"])
                self.assertNotIn(base + "usr/share/glvnd/egl_vendor.d/50_nanami.json", overlay.getnames())
                bundles = {n for n in overlay.getnames() if n.count("/") == 1 and n.endswith("/config.json")}
                self.assertEqual(bundles, {name + "/config.json" for name in profiles})
                for name in profiles:
                    config = json.load(overlay.extractfile(name + "/config.json"))
                    self.assertEqual(config, build.configuration("desktop" in name, True, True, user=name.endswith("-user")))
                env = json.load(overlay.extractfile("debian-desktop-user/config.json"))["process"]["env"]
                self.assertFalse(any(var.startswith(("__GLX_", "__EGL_")) for var in env))
                self.assertEqual(overlay.extractfile(private + "LICENSE").read(), b"license")
            Path(command[command.index("--output-image") + 1]).write_bytes(b"disk")

        profiles = ["debian", "debian-desktop", "debian-user", "debian-desktop-user"]
        args = [*self.options, "--with-browsers", "--builder", "docker", "--offline"]
        with mock.patch.object(build.subprocess, "check_output", side_effect=prepare), \
                mock.patch.object(build.subprocess, "run", side_effect=xtask), mock.patch("sys.stdout", io.StringIO()):
            build.main(args)
        self.assertEqual(calls, [GUEST, recipe, vendor, xorg])
        module_recipe = foreign.tomllib.loads(xorg.read_text())
        self.assertEqual(module_recipe["sources"], ["xorg_server"])
        self.assertEqual(set(module_recipe["outputs"]), set(modules))
        self.assertEqual(set(foreign.tomllib.loads(vendor.read_text())["outputs"]), set(checksums))
        manifest = json.loads((self.output / "manifest.json").read_text())
        self.assertEqual(manifest["profiles"], profiles)
        self.assertEqual(manifest["zink_sha256"], checksums)
        self.assertEqual(manifest["dri3_driver_sha256"], hashlib.sha256(binary).hexdigest())
        self.assertEqual(manifest["surf_webgl_sha256"], hashlib.sha256(binary).hexdigest())
        self.assertEqual(manifest["surf_gst_sha256"], hashlib.sha256(binary).hexdigest())
        pins = foreign.tomllib.loads(foreign.REGISTRY.read_text())
        spec = foreign.tomllib.loads(recipe.read_text())
        self.assertEqual(spec["sources"], ["surf", "surf_debian", "gst_base", "gst_base_debian"])
        self.assertIn("libgstopengl.so", spec["outputs"])
        for name in spec["sources"]:
            self.assertIn("1.26.2" if name.startswith("gst_") else "2.1+git20250419", pins[name]["url"])
            self.assertRegex(pins[name]["sha256"], "^[0-9a-f]{64}$")

    def test_automatic_profiles_share_one_disk_without_duplicate_bundles(self):
        artifact = self.cached_graphics()

        def xtask(command, **kwargs):
            self.assertIn("--offline", command)
            self.assertIn("--graphics", command)
            self.assertEqual(command[command.index("--size-mib") + 1], "4096")
            self.assertEqual(kwargs["env"]["CARGO_NET_OFFLINE"], "true")
            with tarfile.open(command[command.index("--linux-rootfs-tar") + 1]) as overlay:
                for name in ("vk-check", "gl-check", "nanami-gpu-check"):
                    self.assertTrue(overlay.getmember("debian/rootfs/usr/local/bin/" + name).mode & 0o111)
                for name, desktop in (("debian", False), ("debian-desktop", True)):
                    config = json.load(overlay.extractfile(name + "/config.json"))
                    self.assertEqual(config, build.configuration(desktop, True, True))
                self.assertIn("debian/rootfs/" + build.PRIVATE_ICD, overlay.getnames())
            Path(command[command.index("--output-image") + 1]).write_bytes(b"disk")

        args = [*self.options, "--offline", "--builder", "docker", "--size-mib", "4096"]
        with mock.patch.object(build.subprocess, "check_output", return_value=str(artifact)), \
                mock.patch("sys.stdout", io.StringIO()):
            with mock.patch.object(build.subprocess, "run", side_effect=subprocess.CalledProcessError(1, "cargo")):
                with self.assertRaises(subprocess.CalledProcessError):
                    build.main(args)
            self.assertFalse(self.output.exists())
            self.assertFalse(list(self.root.glob(".debian-*")))
            with mock.patch.object(build.subprocess, "run", side_effect=xtask):
                build.main(args)
        self.assertEqual(sorted(p.name for p in self.output.iterdir()), ["SHA256SUMS", "manifest.json", "nanami-debian.img"])
        self.assertEqual((self.output / "SHA256SUMS").read_text().split()[0], hashlib.sha256(b"disk").hexdigest())
        manifest = json.loads((self.output / "manifest.json").read_text())
        self.assertEqual(manifest["profiles"], ["debian", "debian-desktop"])
        self.assertEqual(manifest["graphics"], "auto")
        self.assertNotIn("test_autostart", manifest)
        self.assertEqual(manifest["rootfs_size_mib"], 4096)
        self.assertEqual(manifest["disk_size_bytes"], (self.output / "nanami-debian.img").stat().st_size)
