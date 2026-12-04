"""Local Linux payload assembly; never execute guest binaries on the host."""
import contextlib
import hashlib
import io
import json
from pathlib import Path
import stat
import sys
import tempfile
import unittest
from unittest import mock

import build
import desktop
from test_build import archive, elf_library


def elf(osabi=0, machine=62):
    data = bytearray(elf_library("fixture"))
    data[7] = osabi
    data[18:20] = machine.to_bytes(2, "little")
    return bytes(data)


class SharedLinuxTests(unittest.TestCase):
    def test_commands_and_assets_are_unchanged_and_do_not_replace_tinycore_busybox(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary) / "root"
            (root / "bin").mkdir(parents=True)
            (root / "bin/busybox").write_bytes(b"official Tiny Core BusyBox")
            source = Path(temporary) / "payload"
            (source / "nested").mkdir(parents=True)
            (source / "empty").mkdir()
            inputs = {"busybox": elf(), "nested/bash.elf": elf(3),
                      "doom1.wad": b"IWAD data", "hello.wasm": b"\0asm\x01\0\0\0",
                      "hello-freebsd": elf(9), ".DS_Store": b"Finder metadata",
                      "._bash": b"AppleDouble metadata"}
            for name, data in inputs.items():
                (source / name).write_bytes(data)
            (source / "busybox").chmod(0o755)
            (source / "nested/bash.elf").chmod(0o750)
            result = build.install_shared_linux(root, source)
            self.assertEqual((root / "bin/busybox").read_bytes(), b"official Tiny Core BusyBox")
            for name in inputs:
                record = result["files"][name]
                target = root / record["path"].lstrip("/")
                self.assertEqual(target.read_bytes(), inputs[name])
                self.assertEqual(record["sha256"], hashlib.sha256(inputs[name]).hexdigest())
                self.assertEqual(record["path"], "/opt/nanami/" + name)
                mode = (source / name).stat().st_mode & 0o777
                self.assertEqual(target.stat().st_mode & 0o7777, mode)
            self.assertNotIn("omitted", result)
            self.assertEqual(len(result["files"]), len(inputs))
            self.assertTrue((root / "opt/nanami/empty").is_dir())
            for name, data in inputs.items():
                self.assertEqual((source / name).read_bytes(), data)

    def test_malformed_wrong_architecture_and_destination_collisions_fail(self):
        for contents in [b"\x7fELF", elf(machine=183), b"\x7fELF\x01\x01" + b"\0" * 32]:
            with self.subTest(contents=contents[:20]), tempfile.TemporaryDirectory() as temporary:
                root, source = Path(temporary) / "root", Path(temporary) / "bin"
                root.mkdir()
                source.mkdir()
                (source / "wrong").write_bytes(contents)
                with self.assertRaises(ValueError):
                    build.install_shared_linux(root, source)
        with tempfile.TemporaryDirectory() as temporary:
            root, source = Path(temporary) / "root", Path(temporary) / "bin"
            root.mkdir()
            source.mkdir()
            (source / "app").write_bytes(elf())
            (source / "app.elf").write_bytes(elf())
            build.install_shared_linux(root, source)
            self.assertEqual((root / "opt/nanami/app").read_bytes(), elf())
            self.assertEqual((root / "opt/nanami/app.elf").read_bytes(), elf())
            with self.assertRaisesRegex(ValueError, "duplicate"):
                build.install_shared_linux(root, source)

    def test_source_links_are_preserved_and_destination_aliases_are_not_followed(self):
        for relative in [None, "opt", "opt/nanami"]:
            with self.subTest(relative=relative), tempfile.TemporaryDirectory() as temporary:
                parent = Path(temporary)
                source, outside = parent / "bin", parent / "outside"
                source.mkdir()
                outside.mkdir()
                (source / "bash").write_bytes(elf())
                root = parent / "root"
                if relative is None:
                    root.symlink_to(outside)
                else:
                    alias = root / relative
                    alias.parent.mkdir(parents=True)
                    alias.symlink_to(outside)
                with self.assertRaises(ValueError):
                    build.install_shared_linux(root, source)
                self.assertEqual(list(outside.iterdir()), [])
        with tempfile.TemporaryDirectory() as temporary:
            root, source = Path(temporary) / "root", Path(temporary) / "bin"
            root.mkdir()
            source.mkdir()
            (source / "escape").symlink_to(root)
            (source / "dangling").symlink_to("missing")
            (source / "loop").symlink_to(".")
            result = build.install_shared_linux(root, source)
            self.assertEqual(result["files"], {})
            self.assertEqual(result["symlinks"], {"dangling": "missing", "escape": str(root), "loop": "."})
            for name in ["escape", "dangling", "loop"]:
                self.assertEqual((root / "opt/nanami" / name).readlink(), (source / name).readlink())
            with self.assertRaises(ValueError):
                build.install_shared_linux(root, source / "escape")

    def test_both_profiles_record_payloads_and_preserve_previous_output_on_failure(self):
        archive_data = archive([("etc/os-release", stat.S_IFREG | 0o644, b"VERSION_ID=17.1\n"),
                                ("bin/busybox", stat.S_IFREG | 0o755, b"official BusyBox")])
        for graphical in [False, True]:
            with self.subTest(graphical=graphical), tempfile.TemporaryDirectory() as temporary:
                parent = Path(temporary)
                source, output = parent / "bin", parent / "build"
                source.mkdir()
                (source / "bash").write_bytes(elf())
                with mock.patch.object(desktop, "install", return_value={"packages": {}}), \
                        mock.patch.object(desktop, "build_readiness", return_value={}), \
                        mock.patch.object(desktop, "build_loader_cache", return_value={}), \
                        mock.patch.object(desktop, "build_font_cache", return_value={}):
                    build.assemble(archive_data, graphical=graphical, output=output, shared_linux_dir=source)
                    guest = output / "overlay/tinycore/rootfs"
                    self.assertEqual((guest / "bin/busybox").read_bytes(), b"official BusyBox")
                    self.assertEqual((guest / "opt/nanami/bash").read_bytes(), elf())
                    manifest = json.loads((output / "manifest.json").read_text())
                    self.assertEqual(manifest["shared_linux"]["files"]["bash"]["path"], "/opt/nanami/bash")
                    (output / "saved-data").write_bytes(b"keep")
                    (source / "wrong").write_bytes(elf(machine=183))
                    with self.assertRaises(ValueError):
                        build.assemble(archive_data, rebuild=True, graphical=graphical,
                                       output=output, shared_linux_dir=source)
                self.assertEqual((output / "saved-data").read_bytes(), b"keep")
                self.assertEqual(sorted(path.name for path in parent.iterdir()), ["bin", "build"])

    def test_cli_default_override_environment_and_opt_out(self):
        cases = [([], {}, build.REPO / "shared-linux"),
                 ([], {"LINUX_BIN_DIR": "/custom/bin"}, Path("/custom/bin")),
                 (["--linux-bin-dir", "/explicit/bin"], {"LINUX_BIN_DIR": "/custom/bin"}, Path("/explicit/bin")),
                 (["--shared-linux-dir", "/explicit/tree"], {}, Path("/explicit/tree")),
                 (["--no-shared-linux"], {}, None),
                 (["--no-linux-bins"], {"LINUX_BIN_DIR": "/custom/bin"}, None)]
        for arguments, environment, expected in cases:
            with self.subTest(arguments=arguments, environment=environment), \
                    mock.patch.dict(build.os.environ, environment, clear=True), \
                    mock.patch.object(sys, "argv", ["build.py", *arguments]), \
                    mock.patch.object(build, "acquire", return_value=b"archive"), \
                    mock.patch.object(build, "assemble") as assemble, \
                    mock.patch.object(Path, "exists", return_value=True):
                build.main()
                self.assertEqual(assemble.call_args.kwargs["shared_linux_dir"], expected)
        with mock.patch.object(sys, "argv", ["build.py", "--no-linux-bins", "--linux-bin-dir", "bin"]), \
                contextlib.redirect_stderr(io.StringIO()):
            with self.assertRaises(SystemExit) as error:
                build.main()
            self.assertEqual(error.exception.code, 2)

    def test_payload_search_path_follows_distribution_commands_in_console_and_desktop(self):
        env = build.configuration()["process"]["env"]
        self.assertIn("PATH=/bin:/sbin:/usr/bin:/usr/sbin:/opt/nanami:/opt/nanami/bin", env)
        for name in ["init", "usr/local/bin/nanami-desktop"]:
            script = (build.HERE / "profile" / name).read_text()
            path = next(line.removeprefix("export PATH=") for line in script.splitlines()
                        if line.startswith("export PATH="))
            self.assertEqual(path.split(":")[-1], "/opt/nanami/bin")
            self.assertEqual(path.split(":")[-2], "/opt/nanami")
            self.assertLess(path.split(":").index("/bin"), path.split(":").index("/opt/nanami/bin"))


if __name__ == "__main__":
    unittest.main()
