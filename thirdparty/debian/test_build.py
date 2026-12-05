"""Debian import validation; no downloads, chroot, mmdebstrap or VM required."""
import io
import json
from pathlib import Path
import tarfile
import tempfile
import unittest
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
        self.assertEqual(command[command.index("--cap-add") + 1], "SYS_ADMIN")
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
        self.assertEqual(command[-3:], ["trixie", "rootfs.tar", "https://deb.debian.org/debian"])
        for package in ["systemd-sysv", "xserver-xorg", "xinit", "xfce4", "xfce4-terminal", "dbus-x11"]:
            self.assertIn(package, build.PACKAGES)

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
            xorg = (guest / "etc/X11/xorg-nanami.conf").read_text()
            self.assertIn('/dev/dri/card0', xorg)
            self.assertIn('Disable "glx"', xorg)
            self.assertIn('Option "AccelMethod" "none"', xorg)
            self.assertIn('Option "Device" "/dev/input/event0"', xorg)
            self.assertIn('Option "Device" "/dev/input/event1"', xorg)
            self.assertIn('Option "AccelerationScheme" "none"', xorg)
            init = (guest / "init").read_text()
            self.assertIn('/usr/bin/dbus-uuidgen > /etc/machine-id', init)
            self.assertIn('/usr/bin/dbus-run-session /usr/bin/xfce4-session', init)
            self.assertIn('export GSETTINGS_BACKEND=keyfile', init)
            self.assertIn('APT::Sandbox::User "root";',
                          (guest / "etc/apt/apt.conf.d/99nanami").read_text())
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
