#!/usr/bin/env python3
"""Exercise Negoto's real management service and unmodified BusyBox inside QEMU."""
import argparse
import contextlib
import hashlib
import json
import os
import pathlib
import re
import select
import shutil
import subprocess
import sys
import tempfile
import time
import host_stats
import scope_report
import scope_disk
import host_affinity
import audio_playback
import files_paint
import net_loss

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--validate-venus", action="store_true",
                    help="require host Vulkan synchronization validation for each renderer instance")
parser.add_argument("--image", type=pathlib.Path, required=True)
parser.add_argument("--virtio-venus", type=pathlib.Path, metavar="INTEL_RENDER_NODE",
                    help="exercise Venus on Debian and check host Intel render-engine activity")
parser.add_argument("--intel-observer", nargs="?", choices=("anv", "hasvk"), const="anv",
                    help="require a pixel mismatch on the separate, no-execution Intel test endpoint")
parser.add_argument("--interactive-gpu", action="store_true",
                    help="type the user commands on an interactive Debian image without test autostart")
parser.add_argument("--interactive-framebuffer", nargs="?", choices=["vga", "virtio"], const="vga",
                    help="check fallback on standard VGA (default) or a display-only VirtIO device")
parser.add_argument("--interactive-software", action="store_true",
                    help="check Lavapipe and Zink pixels in the display-only console or Xfce session")
parser.add_argument("--interactive-audio", choices=["playback", "absent"],
                    help="verify ALSA via a private QEMU WAV sink or check the no-device case")
bundles = parser.add_mutually_exclusive_group()
bundles.add_argument("--default-bundles", action="store_true",
                     help="check root sessions on a unified disk, including display-only composition")
bundles.add_argument("--user-bundles", action="store_true",
                     help="check the non-root Debian console or Xfce session on a unified disk")
parser.add_argument("--interactive-glx", action="store_true",
                    help="also check a direct GLX context, readback and visible Zink window under Xfce")
parser.add_argument("--interactive-apps", action="store_true",
                    help="verify stock glxgears and vkcube motion under Xfce with GPU or software rendering")
parser.add_argument("--interactive-fdinfo", action="store_true",
                    help="also check that the guest attributes no local GPU time to remote rendering")
parser.add_argument("--interactive-timestamp", action="store_true",
                    help="measure device time around the Vulkan draw, transfer and compute workload")
parser.add_argument("--interactive-transfer", action="store_true",
                    help="measure bidirectional Vulkan transfers by queue depth and submission grouping")
parser.add_argument("--interactive-record", action="store_true",
                    help="measure command recording and verify Vulkan buffer and pool reset")
parser.add_argument("--interactive-sharing", action="store_true",
                    help="also run the two-process PRIME checks in the interactive Debian profile")
parser.add_argument("--interactive-timeline", action="store_true",
                    help="also wait on future 64-bit points in the interactive Debian profile")
parser.add_argument("--interactive-sync", action="store_true",
                    help="also check interprocess SYNC_FD transfers on a context-fence capable renderer")
parser.add_argument("--interactive-profile", action="store_true",
                    help="include CPU intervals in the interactive sharing or sync checks")
parser.add_argument("--expect-honoka-vulkan", action="store_true",
                    help="also require independent Intel GPU progress in the resident compositor")
parser.add_argument("--smp", type=int, choices=[1, 2, 4], default=4)
parser.add_argument("--accel", choices=["tcg", "kvm", "hvf"], default="tcg")
parser.add_argument("--cpu", help="override CPU model (max for TCG, host for KVM/HVF)")
parser.add_argument("--host-process-stats", action="store_true",
                    help="Linux QEMU CPU-accounting snapshots around app launch or interactive Xfce startup")
parser.add_argument("--host-cpus",
                    help="Linux KVM host CPU list for taskset, e.g. 0,2,4,6,8 (record as a distinct baseline)")
parser.add_argument("--host-vcpu-cpus", help="diagnostic per-vCPU CPU list, e.g. 0,2,4,6; requires --host-io-cpu")
parser.add_argument("--host-io-cpu", type=int, help="diagnostic CPU for QEMU main/auxiliary threads")
parser.add_argument("--timeout", type=float, default=180)
parser.add_argument("--host-poll-ms", type=int, default=200,
                    help="host serial observation interval (1..1000 ms); native relay remains 100 ms")
parser.add_argument("--scope-disk-readout", action="store_true",
                    help="retain private qcow2 overlay and extract fixture packets after QEMU exits (diagnostic only)")
parser.add_argument("--app-syscall-scope", choices=["baseline", "off", "count", "time"],
                    help="diagnostic aw-scope owner from before observer READY to first ping, with post-VM packet extraction")
parser.add_argument("--storage", choices=("ahci", "usb"), default="ahci",
                    help="boot the same unmodified raw image from SATA or xHCI mass storage")
parser.add_argument("--normal-devices", action="store_true",
                    help="match xtask's default PS/2 and virtio-net user network")
parser.add_argument("--net", choices=["none", "user"],
                    help="override networking when isolating normal-device regressions")
parser.add_argument("--drop-tls-packet", action="store_true",
                    help="drop one apt HTTPS packet and require real TCP retransmission")
parser.add_argument("--debian-process-churn", action="store_true",
                    help="run 600 Debian pipelines before the terminal reinstall check")
parser.add_argument("--tcg-threads", choices=["single", "multi"],
                    help="explicit TCG threading for emulator-mode comparisons; otherwise use QEMU's default")
parser.add_argument("--app-launch-ready", choices=["viewable", "ping"], default="viewable",
                    help="launch completion gate: first window, or an advertised EWMH event-loop response")
parser.add_argument("--app-launch-timeline", action="store_true",
                    help="diagnostic Files screenshots and real keyboard challenge after ping; not a painted/readiness assertion")
parser.add_argument("--app-launch-rtt", action="store_true",
                    help="require post-ping raw/Xlib128 results (image built with --with-launch-rtt)")
profile = parser.add_mutually_exclusive_group()
profile.add_argument("--shared-payloads", action="store_true", help="compile and execute C with a preserved shared TCC SDK")
profile.add_argument("--syscall-scope-fixture", choices=["active", "off"],
                     help="functional native scope/standard-prctl control; requires test bundle")
profile.add_argument("--tinycore", action="store_true", help="test the Tiny Core Alter boot profile")
profile.add_argument("--debian", action="store_true", help="run the Debian bundle through negoto and interact with its shell")
profile.add_argument("--debian-desktop", action="store_true", help="check Debian Xorg/Xfwm, real X11 input and cleanup")
profile.add_argument("--kms-network", action="store_true", help="check negoto DRM/KMS, ICMP echo and DNS using the user-mode NIC")
profile.add_argument("--tinycore-desktop", action="store_true", help="test the real Xfbdev/FLWM desktop")
profile.add_argument("--tinycore-file-mapping", action="store_true",
                     help="run the desktop prelude through the real file/copyin mapping regression, without GUI assertions")
profile.add_argument("--tinycore-apps", action="store_true", help="test installed GUI applications with real X windows")
profile.add_argument("--tinycore-app-launch-perf", choices=["terminal", "files", "editor"],
                     help="measure a real dock click through an independently observed viewable X11 window")
profile.add_argument("--tinycore-perf", action="store_true", help="measure fixed AF_UNIX round-trip workloads")
profile.add_argument("--tinycore-process-perf", action="store_true", help="measure Alpha creation, Negoto prepare and Linux fork/exec separately")
profile.add_argument("--tinycore-startup-perf", action="store_true", help="measure real OCI create/start through an X11 terminal connection")
profile.add_argument("--ram-sharing-reuse", action="store_true", help="check private-page reuse while a suspended peer retains a shared mapping")
profile.add_argument("--ram-alias-retirement", action="store_true", help="check RAM reclamation when its final owner holds two aliases")
profile.add_argument("--private-readonly-fork", action="store_true", help="verify real RO-fork RAM savings and privileged-write isolation")
args = parser.parse_args()
if args.validate_venus and not args.virtio_venus:
    parser.error("--validate-venus requires --virtio-venus")
if args.debian_process_churn and not args.debian_desktop:
    parser.error("--debian-process-churn requires --debian-desktop")
if args.virtio_venus and not (args.debian or args.debian_desktop):
    parser.error("--virtio-venus requires --debian or --debian-desktop")
if args.intel_observer and (not (args.debian or args.debian_desktop) or args.virtio_venus):
    parser.error("--intel-observer requires --debian or --debian-desktop and a private test image without --virtio-venus")
if args.interactive_gpu and not args.virtio_venus:
    parser.error("--interactive-gpu requires a Debian profile and --virtio-venus")
if args.interactive_framebuffer and (args.virtio_venus or args.intel_observer
                                     or not (args.debian or args.debian_desktop)):
    parser.error("--interactive-framebuffer requires a Debian profile without a GPU provider")
interactive = args.interactive_gpu or args.interactive_framebuffer
if args.interactive_audio and not args.interactive_framebuffer:
    parser.error("--interactive-audio requires --interactive-framebuffer")
if args.default_bundles and not interactive:
    parser.error("--default-bundles requires an interactive Debian check")
user_snapshot = args.user_bundles and not interactive
if user_snapshot and (not args.debian or args.virtio_venus or args.intel_observer):
    parser.error("--user-bundles needs a plain --debian test snapshot or an interactive Debian check")
if args.interactive_software and not args.interactive_framebuffer:
    parser.error("--interactive-software requires --interactive-framebuffer")
if interactive and (args.debian_process_churn or args.drop_tls_packet):
    parser.error("Debian tool checks need the test image with desktop autostart")
if args.interactive_glx and not (args.interactive_gpu and args.debian_desktop):
    parser.error("--interactive-glx requires --interactive-gpu and --debian-desktop")
if args.interactive_apps and not (interactive and args.debian_desktop):
    parser.error("--interactive-apps requires --debian-desktop and --interactive-gpu or --interactive-framebuffer")
if args.interactive_fdinfo and not args.interactive_gpu:
    parser.error("--interactive-fdinfo requires --interactive-gpu")
if args.interactive_timestamp and not args.interactive_gpu:
    parser.error("--interactive-timestamp requires --interactive-gpu")
if args.interactive_transfer and not args.interactive_gpu:
    parser.error("--interactive-transfer requires --interactive-gpu")
if args.interactive_record and not args.interactive_gpu:
    parser.error("--interactive-record requires --interactive-gpu")
if args.interactive_sharing and not args.interactive_gpu:
    parser.error("--interactive-sharing requires --interactive-gpu")
if args.interactive_timeline and not args.interactive_gpu:
    parser.error("--interactive-timeline requires --interactive-gpu")
if args.interactive_sync and not args.interactive_gpu:
    parser.error("--interactive-sync requires --interactive-gpu")
if args.interactive_profile and not (args.interactive_sync or args.interactive_sharing):
    parser.error("--interactive-profile requires --interactive-sharing or --interactive-sync")
if args.expect_honoka_vulkan and not args.virtio_venus:
    parser.error("--expect-honoka-vulkan requires --virtio-venus")
if args.drop_tls_packet and (args.net != "user" or not args.debian_desktop):
    parser.error("--drop-tls-packet requires --net user --debian-desktop")
if args.kms_network and args.net != "user" and not args.normal_devices:
    parser.error("--kms-network requires --net user (or --normal-devices)")
if args.debian_desktop and not interactive and args.net != "user" and not args.normal_devices:
    parser.error("--debian-desktop requires --net user (or --normal-devices) for Debian tool checks")
if args.host_vcpu_cpus is not None or args.host_io_cpu is not None:
    if (args.accel != "kvm" or not hasattr(os, "sched_setaffinity") or not args.tinycore_app_launch_perf
            or args.host_cpus is not None or args.host_vcpu_cpus is None or args.host_io_cpu is None):
        parser.error("explicit CPU placement requires Linux KVM app-launch, both CPU options, and excludes --host-cpus")
    try:
        args.host_vcpu_cpus = [int(value) for value in args.host_vcpu_cpus.split(",")]
    except ValueError:
        parser.error("--host-vcpu-cpus requires comma-separated CPU numbers")
    selected = args.host_vcpu_cpus + [args.host_io_cpu]
    if (len(args.host_vcpu_cpus) != args.smp or len(set(selected)) != len(selected)
            or not set(selected).issubset(os.sched_getaffinity(0)) or shutil.which("taskset") is None):
        parser.error("explicit CPU placement requires one distinct available CPU per vCPU plus I/O, and taskset")
if args.scope_disk_readout and not args.syscall_scope_fixture:
    parser.error("--scope-disk-readout requires --syscall-scope-fixture")
if args.app_syscall_scope:
    if not args.tinycore_app_launch_perf or args.app_launch_ready != "ping" or args.app_launch_timeline:
        parser.error("--app-syscall-scope requires app-launch perf/ping and excludes timeline input")
if not 1 <= args.host_poll_ms <= 1000:
    parser.error("--host-poll-ms must be between 1 and 1000")
if args.app_launch_rtt and (not args.tinycore_app_launch_perf or args.app_launch_ready != "ping"):
    parser.error("--app-launch-rtt requires --tinycore-app-launch-perf and --app-launch-ready ping")
if args.app_launch_rtt and args.app_launch_timeline:
    parser.error("--app-launch-rtt cannot overlap timeline screenshots and keyboard input")
if args.host_process_stats and not (args.tinycore_app_launch_perf or (interactive and args.debian_desktop)):
    parser.error("--host-process-stats requires --tinycore-app-launch-perf or an interactive Debian desktop")
if args.host_cpus is not None:
    if args.accel != "kvm" or not hasattr(os, "sched_getaffinity"):
        parser.error("--host-cpus requires Linux KVM")
    try:
        host_cpus = [int(value) for value in args.host_cpus.split(",")]
    except ValueError:
        parser.error("--host-cpus requires comma-separated CPU numbers")
    if len(host_cpus) != len(set(host_cpus)) or not set(host_cpus).issubset(os.sched_getaffinity(0)):
        parser.error("--host-cpus must be distinct available CPUs")
    if shutil.which("taskset") is None:
        parser.error("--host-cpus requires taskset")
    args.host_cpus = ",".join(str(cpu) for cpu in host_cpus)
if args.tcg_threads is not None and args.accel != "tcg":
    parser.error("--tcg-threads requires --accel tcg")
if args.app_launch_ready != "viewable" and not args.tinycore_app_launch_perf:
    parser.error("--app-launch-ready requires --tinycore-app-launch-perf")
if args.app_launch_timeline and (args.tinycore_app_launch_perf != "files" or args.app_launch_ready != "ping"):
    parser.error("--app-launch-timeline requires --tinycore-app-launch-perf files --app-launch-ready ping")
if not args.image.is_file():
    parser.error("--image must be a regular test image")
repo = pathlib.Path(__file__).resolve().parents[2]
logs = pathlib.Path(tempfile.mkdtemp(prefix="nanami-negoto-qemu-"))
firmware = repo / "spencer/a9nloader-rs/tools"
shutil.copyfile(firmware / "OVMF_VARS.fd", logs / "OVMF_VARS.fd")
serial = logs / "serial.log"
print(f"Test logs: {logs}", flush=True)
cpu = args.cpu or ("max" if args.accel == "tcg" else "host")
disk = f"format=raw,snapshot=on,file={args.image.resolve()}"
if args.scope_disk_readout or args.app_syscall_scope:
    overlay = logs / "scope-overlay.qcow2"
    subprocess.run(["qemu-img", "create", "-f", "qcow2", "-F", "raw", "-b",
                    str(args.image.resolve()), str(overlay)], check=True, capture_output=True)
    disk = f"format=qcow2,file={overlay}"
command = ["qemu-system-x86_64", "-machine", "hpet=on,i8042=off", "-cpu", cpu, "-smp", str(args.smp),
           "-m", "4G", "-display", "none", "-serial", f"file:{serial}", "-monitor", "stdio", "-nic", "none",
           "-fw_cfg", "name=opt/ovmf/X-PciMmio64Mb,string=0", "-device", "qemu-xhci,id=xhci,addr=6",
           "-device", "usb-kbd,bus=xhci.0,port=1", "-device", "usb-mouse,bus=xhci.0,port=2",
           "-drive", f"if=pflash,format=raw,readonly=on,file={firmware / 'OVMF_CODE.fd'}",
           "-drive", f"if=pflash,format=raw,file={logs / 'OVMF_VARS.fd'}",
           "-drive", f"if=none,id=disk,{disk}", "-no-reboot", "-no-shutdown"]
if args.storage == "usb":
    command += ["-device", "usb-storage,drive=disk,bus=xhci.0,port=3,bootindex=1"]
else:
    command += ["-device", "ich9-ahci,id=ahci,addr=3",
                "-device", "ide-hd,drive=disk,bus=ahci.0,bootindex=1"]
if args.normal_devices:
    command[command.index("hpet=on,i8042=off")] = "hpet=on"
if args.virtio_venus or args.interactive_framebuffer:
    sys.path.insert(0, str(repo / "tests/alter-linux"))
    from interactive_gpu import check_gpu_exits
    from serial_records import display_ready
    from shell_prompt import ShellPrompt
    from venus_capture import capture
    prompt = ShellPrompt(logs, capture)
    command += ["-vnc", f"unix:{os.path.relpath(logs / 'vnc.sock')}"]
if args.virtio_venus:
    from venus_engine import IntelEngine, venus_identity
    from venus_validation import capture_validation
    command[command.index("-display") + 1] = f"egl-headless,rendernode={args.virtio_venus}"
    command += ["-vga", "none",
                "-device", "virtio-vga-gl,addr=2,blob=on,venus=on,hostmem=256M,xres=1920,yres=1080"]
elif args.interactive_framebuffer == "virtio":
    command += ["-vga", "none", "-device", "virtio-vga,addr=2,xres=1920,yres=1080"]
elif args.interactive_framebuffer:
    command += ["-vga", "std"]
audio_checked = False
if args.interactive_audio == "playback":
    command += audio_playback.qemu_arguments(logs / "playback.wav", command[0])
if args.net == "user" or (args.net is None and args.normal_devices):
    at = command.index("-nic")
    command[at:at + 2] = ["-netdev", "user,id=net0", "-device",
                         "virtio-net-pci,netdev=net0,addr=5,disable-legacy=off,disable-modern=on"]
if args.tcg_threads is not None:
    command += ["-accel", f"tcg,thread={args.tcg_threads}"]
else:
    command += ["-accel", args.accel]
loss_relay = net_loss.Relay() if args.drop_tls_packet else None
if loss_relay is not None:
    command += loss_relay.arguments()
if args.host_cpus is not None:
    command = ["taskset", "--cpu-list", args.host_cpus, *command]
if args.host_vcpu_cpus is not None:
    command = ["taskset", "--cpu-list", ",".join(map(str, args.host_vcpu_cpus + [args.host_io_cpu])), *command]
(logs / "command.json").write_text(json.dumps(command, indent=2) + "\n")
(logs / "host-manifest.json").write_text(json.dumps(dict(
    runner_sha256=hashlib.sha256(pathlib.Path(__file__).read_bytes()).hexdigest(),
    host_stats_sha256=hashlib.sha256(pathlib.Path(host_stats.__file__).read_bytes()).hexdigest(),
    scope_report_sha256=hashlib.sha256(pathlib.Path(scope_report.__file__).read_bytes()).hexdigest(),
    scope_disk_sha256=hashlib.sha256(pathlib.Path(scope_disk.__file__).read_bytes()).hexdigest(),
    host_affinity_sha256=hashlib.sha256(pathlib.Path(host_affinity.__file__).read_bytes()).hexdigest(),
    kernel_release=os.uname().release if hasattr(os, "uname") else None,
    machine=os.uname().machine if hasattr(os, "uname") else None), indent=2) + "\n")
engine = None
validation = capture_validation(logs) if args.validate_venus else contextlib.nullcontext({})
with (logs / "qemu.log").open("w") as diagnostics, validation as overrides:
    # Keep disposable snapshot writes off the persistent log filesystem.
    process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                               stderr=diagnostics,
                               env=dict(os.environ, TMPDIR=os.environ.get("QEMU_TMPDIR", "/tmp"), **overrides))
    try:
        def checked_serial():
            if process.poll() is not None:
                raise RuntimeError("QEMU exited; see qemu.log")
            text = serial.read_text(errors="replace") if serial.exists() else ""
            plain = re.sub(r"\x1b\[[0-9;]*m", "", text)
            if args.expect_honoka_vulkan and re.search(
                    r"honoka\] Vulkan (?:disabled|startup failed)", plain):
                raise RuntimeError("Honoka lost its Vulkan compositor, see serial.log")
            if args.intel_observer and re.search(
                    r"\[fault\] pid=\s*\d+ suspended|vkDeviceWaitIdle\([^)]*\) failed|"
                    r"intel\.check\] (?:Linux )?failed\b", plain):
                raise RuntimeError("Intel negative control failed during execution or cleanup, see serial.log")
            if args.virtio_venus:
                if re.search(r"alter\.gpu\] (?:.*error=|context failed)|virtio-gpu\] controlq failed|display present failed", plain):
                    raise RuntimeError("Debian GPU service failed, see serial.log")
                # The automated desktop copies the terminal's GPU report
                # into serial after the command exits. Wait for that report
                # or the guest's failure marker before stopping the VM.
                if interactive or not args.debian_desktop or "DEBIAN-DESKTOP-PASS" in plain:
                    check_gpu_exits(plain, args.interactive_fdinfo and not args.debian_desktop)
            elif args.interactive_software:
                check_gpu_exits(plain)
            if args.debian_desktop and any(marker in plain for marker in (
                    "[proc.fork.failed]", "fork failed stage=", "FATAL -> Failed to fork")):
                raise RuntimeError("Debian fork failed; see serial.log")
            if ("NEGOTO-SMOKE-FAIL" in plain or "FATAL FAULT" in plain or "[view.err]" in plain
                    or (args.app_launch_rtt and "APP-X11-RTT-FAIL" in plain)
                    or (args.app_syscall_scope and "APP-SCOPE-FAIL" in plain)
                    or ((args.tinycore_desktop or args.tinycore_file_mapping or args.tinycore_startup_perf or args.tinycore_app_launch_perf) and ("[proc.err] spawn failed" in plain
                                                 or "[shm.err] share rollback" in plain))
                    or re.search(r"\bPANIC\b|\bpanic(?:ked)?\b", plain, re.IGNORECASE)):
                raise RuntimeError("Guest regression failed; see serial.log")
            return text

        def wait_for(predicate):
            deadline = time.monotonic() + args.timeout
            next_snapshot = time.monotonic() + 15
            while time.monotonic() < deadline:
                text = checked_serial()
                if predicate(text):
                    return
                if args.debian_desktop and "debian.desktop]" in text and time.monotonic() >= next_snapshot:
                    screenshot_at(logs / "debian-desktop-progress.png")
                    next_snapshot = time.monotonic() + 15
                time.sleep(args.host_poll_ms / 1000)
            raise RuntimeError("QEMU timed out; see serial.log and timeout.png")

        def send(value=None):
            status = process.poll()
            if status is not None:
                raise RuntimeError(f"QEMU exited status={status}; see qemu.log")
            if value is not None:
                try:
                    process.stdin.write(value.encode() + b"\n")
                    process.stdin.flush()
                except BrokenPipeError as error:
                    raise RuntimeError("QEMU monitor closed while sending command") from error
            data = b""
            deadline = time.monotonic() + 5
            while b"(qemu)" not in data:
                remaining = deadline - time.monotonic()
                if remaining <= 0 or not select.select([process.stdout], [], [], remaining)[0]:
                    raise RuntimeError("QEMU monitor timed out")
                chunk = os.read(process.stdout.fileno(), 4096)
                if not chunk:
                    raise RuntimeError(f"QEMU monitor closed; status={process.poll()}")
                data += chunk
            return data

        def click_at(x, y, click=True, before_press=None):
            for _ in range(30):
                send("mouse_move -100 -100")
                time.sleep(0.08)
            while x or y:
                dx, dy = min(x, 40), min(y, 40)
                send(f"mouse_move {dx} {dy}")
                x -= dx
                y -= dy
                time.sleep(0.1)
            if click:
                if before_press is not None:
                    before_press()
                pressed = time.monotonic_ns()
                send("mouse_button 1")
                time.sleep(0.1)
                release_begin = time.monotonic_ns()
                send("mouse_button 0")
                return pressed, release_begin, time.monotonic_ns()

        def screenshot_at(path):
            # HMP can acknowledge before PNG encoding/writing finishes.
            begin = time.monotonic_ns()
            if args.virtio_venus or args.interactive_framebuffer:
                capture(path)
                return begin, time.monotonic_ns()
            send(f"screendump {path} -f png")
            deadline = time.monotonic() + 5
            while time.monotonic() < deadline:
                if path.exists() and path.read_bytes().endswith(b'IEND\xaeB`\x82'):
                    return begin, time.monotonic_ns()
                time.sleep(0.05)
            raise RuntimeError("application screenshot did not finish")

        def launch_timeline(ready_at, pressed):
            # Diagnostic only: these samples are not a completion predicate.
            # Record actual capture bounds, not the requested delay as truth.
            for delay_ms in (200, 500, 1000, 2000):
                time.sleep(max(0, (ready_at + delay_ms * 1_000_000 - time.monotonic_ns()) / 1e9))
                path = logs / f'app-launch-files-after-ping-{delay_ms}ms.png'
                begin, end = screenshot_at(path)
                print(f'APP-LAUNCH-TIMELINE phase=after-ping requested-ms={delay_ms} capture-begin-ns={begin - pressed} capture-end-ns={end - pressed} screenshot={path.name}', flush=True)
            # Real emulated keyboard input goes through Honoka, evdev and X11.
            # A later screenshot is evidence to inspect, never an input PASS.
            challenge = time.monotonic_ns()
            send('sendkey ctrl-l 40')
            acknowledged = time.monotonic_ns()
            short_captures = []
            # The installed Xfe configuration binds Ctrl-L to clear_location.
            # One real chord should visibly clear /root; decode after VM exit.
            # These captures perturb subsequent work and are diagnostic only.
            for delay_ms in (50, 500):
                time.sleep(max(0, (challenge + delay_ms * 1_000_000 - time.monotonic_ns()) / 1e9))
                path = logs / f'app-launch-files-clear-location-{delay_ms}ms.png'
                begin, end = screenshot_at(path)
                short_captures.append(dict(screenshot=path.name, requested_ms=delay_ms,
                    capture_begin_ns=begin - pressed, capture_end_ns=end - pressed))
                print(f'APP-LAUNCH-TIMELINE phase=clear-location requested-ms={delay_ms} input-begin-ns={challenge - pressed} input-command-ack-ns={acknowledged - pressed} capture-begin-ns={begin - pressed} capture-end-ns={end - pressed} screenshot={path.name}', flush=True)
            (logs / 'app-launch-single-input.json').write_text(json.dumps(dict(
                command='sendkey ctrl-l 40', hold_ms=40,
                input_begin_ns=challenge - pressed, input_command_ack_ns=acknowledged - pressed,
                precondition_screenshot='app-launch-files-after-ping-2000ms.png',
                captures=short_captures, painted_input_readiness_verified=False,
                performance_admitted=False), indent=2) + '\n')
            send('sendkey ctrl-a 40')
            time.sleep(0.1)
            for character in '/usr/local\n':
                send(f'sendkey {keys.get(character, character)} 40')
                time.sleep(0.1)
            sent = time.monotonic_ns()
            time.sleep(1)
            path = logs / 'app-launch-files-keyboard-challenge.png'
            begin, end = screenshot_at(path)
            print(f'APP-LAUNCH-TIMELINE phase=keyboard-challenge input-begin-ns={challenge - pressed} input-end-ns={sent - pressed} capture-begin-ns={begin - pressed} capture-end-ns={end - pressed} screenshot={path.name}', flush=True)

        def dock_at(label):
            # 800x600 guest at host (82,110), centered 32px icons / 8px gaps.
            config = repo / "thirdparty/tinycore/profile/etc/nanami-wbar"
            labels = [line[3:].strip() for line in config.read_text().splitlines()
                      if line.startswith("t: ") and not line[3:].startswith("/")]
            return (482 + (2 * labels.index(label) - len(labels) + 1) * 20, 688)

        def terminal_marker(command_text, marker, screenshot):
            # PTY initialization can flush keys sent before the new shell's
            # prompt. Retry input, not the launcher, until independent VFS
            # readback proves that this terminal executed the command.
            for _ in range(4):
                send("sendkey ctrl-u 40")
                for character in command_text + "\n":
                    send(f"sendkey {keys.get(character, character)} 40")
                    time.sleep(0.25)
                deadline = time.monotonic() + 5
                while time.monotonic() < deadline and marker not in checked_serial():
                    time.sleep(0.2)
                if marker in checked_serial():
                    return
            send(f"screendump {logs / screenshot} -f png")
            raise RuntimeError("X terminal did not execute its command")

        # Consume the unsolicited greeting before sending any command. Otherwise
        # the first send can return this prompt instead of its own response.
        (logs / "monitor-greeting.log").write_bytes(send())

        # SMP serial output can interleave inside Negoto's one-off startup
        # line. The guest verifies its service connection directly; use GUI
        # readiness here only to avoid typing before the shell accepts input.
        # Honoka's final online line can interleave too; completed initial
        # rendering is the preceding, equally useful readiness observation.
        if (args.scope_disk_readout or args.app_syscall_scope or args.tinycore_file_mapping
                or args.app_launch_timeline or args.tinycore_apps):
            # Diagnostic command delivery only: font logs can split mid-tag.
            # This fixed settle is not a boot/readiness timing observation.
            # File-mapping/timeline/apps are functional-only: the font line can
            # interleave despite a visible input prompt. Native execution,
            # assertions and cleanup remain mandatory below.
            wait_for(lambda text: "[              honoka] initial render done" in text)
            time.sleep(10)
        elif args.debian or args.debian_desktop:
            # SMP can interleave both Honoka lines with one network log.
            # The shell itself announces when it accepts input. All guest
            # workload and renderer checks below are still mandatory.
            wait_for(lambda text: "shell] input-ready" in text
                     or "[              honoka] initial render done" in text
                     or "[              honoka] online" in text)
        else:
            # SMP output can split the font line. The same shell emits
            # input-ready later. Still require the compositor to be ready.
            wait_for(lambda text: re.search(r"\[\s*shell\] (?:font init end|input-ready)", text)
                     and ("[              honoka] online" in text
                          or "[              honoka] initial render done" in text))
        time.sleep(2)
        if args.tinycore_app_launch_perf:
            cpu_info = send("info cpus")
            (logs / "vcpu-threads.txt").write_bytes(cpu_info)
            if args.host_vcpu_cpus is not None:
                vcpu_tids = host_affinity.parse_vcpus(cpu_info.decode(errors="strict"), args.smp)
                placement = {"before_workload": host_affinity.apply(process.pid, vcpu_tids, args.host_vcpu_cpus, args.host_io_cpu)}
                (logs / "host-explicit-affinity.json").write_text(json.dumps(placement, indent=2) + "\n")
            # Darwin QEMU can report getpid() for every CPU's thread_id.
            # Preserve raw data, but do not infer host concurrency from it.
            print(f"APP-ACCEL-REQUEST accel={args.accel} cpu={cpu} tcg-threads={args.tcg_threads or 'default'}", flush=True)
        keys = {"/": "slash", "-": "minus", ".": "dot", "\n": "ret", " ": "spc",
                "&": "shift-7", "!": "shift-1"}

        def enter(line, interval=0.13):
            for key in line + "\n":
                # QEMU key names are lowercase. Dropping the D in renderD128
                # would also make a negative framebuffer check pass spuriously.
                code = f"shift-{key.lower()}" if "A" <= key <= "Z" else keys.get(key, key)
                result = send(f"sendkey {code} 40")
                if b"invalid parameter" in result.lower() or b"unknown key" in result.lower():
                    raise RuntimeError(f"QEMU rejected key {code!r}")
                time.sleep(interval)

        def compositor_counts():
            position = len(checked_serial())
            enter("nanami-info display --profile vulkan")
            counts = re.compile(r"honoka\.profile\] Vulkan tiles=(\d+) pixels=(\d+)\n")
            wait_for(lambda text: counts.search(text, position))
            # Honoka logs the reply while nanami-info still owns input.
            # Wait for the native shell before typing the next command.
            wait_for(prompt.ready)
            return tuple(map(int, counts.search(checked_serial(), position).groups()))

        if args.expect_honoka_vulkan:
            wait_for(lambda text: re.search(
                r"honoka\] Vulkan tiles=[1-9]\d* pixels=[1-9]\d* alpha=224 layers=[1-9]\d*\n", text))
            before = compositor_counts()
            identity = venus_identity(checked_serial(), "honoka", "intel")
            if not identity:
                raise RuntimeError("Missing Honoka Intel adapter identity")
            print(identity[0].strip(), flush=True)

        def check_compositor():
            if args.expect_honoka_vulkan:
                checked_serial()
                engine.require("Debian Honoka", identity, resident=True)
                if args.interactive_gpu:
                    tiles, pixels = compositor_counts()
                    if tiles <= before[0] or pixels <= before[1]:
                        raise RuntimeError("No Vulkan tiles composited during the interactive test")
                    print(f"PASS Debian Honoka tiles={tiles - before[0]} pixels={pixels - before[1]}", flush=True)

        def check_memory_retry(text):
            webkit = text.find("Observer allocated 42840132 bytes with three FHD targets")
            resized = text.find("Observer resized three images from 1280x720 to 1920x1080 and back")
            oom = re.search(r"Observer device OOM after [1-4] allocations of ([1-9]\d*) bytes", text)
            bound = re.search(r"Observer bound image with 1921024 bytes after device OOM", text)
            if not oom or not bound or not 0 <= webkit < resized < oom.start() or oom.end() > bound.start():
                raise RuntimeError("Expected the WebKit allocation, resize, device exhaustion and image bind in order")

            def pair(size, report):
                rejected = list(re.finditer(
                    rf"vkAllocateMemory ctx=(\d+) id=(\d+) bytes={size} type=(\d+) import=0 result=-2\b",
                    text))
                if (len(rejected) != 2 or rejected[0].groups() != rejected[1].groups()
                        or rejected[1].end() > report.start()):
                    raise RuntimeError(f"Expected one retry of the rejected {size}-byte private allocation")
                return rejected

            # The console buffers the guest messages. The renderer
            # records both failures while the guest command is running.
            large = pair(oom[1], oom)
            small = pair(1921024, bound)
            if (large[1].end() > small[0].start() or large[0][1] != small[0][1]
                    or large[0][3] != small[0][3]):
                raise RuntimeError("Expected the image allocation on the same context and memory type")

        def check_observer():
            if args.intel_observer:
                text = checked_serial()
                driver = "HasVK Gen8" if args.intel_observer == "hasvk" else "ANV Gen9"
                producers = 4 if args.debian_desktop else 3
                memory = re.search(r"intel\.check\] render memory pages live=0 peak=([1-9]\d*) "
                                   r"reserved=(\d+) budget=(\d+)\b", text)
                if not memory or not int(memory[1]) <= int(memory[2]) <= int(memory[3]):
                    raise RuntimeError("No valid render memory account after the last producer closed")
                print(memory[0], flush=True)
                capacity = re.search(r"render memory bytes budget=(\d+) heap=(\d+) free=(\d+)", text)
                if not capacity:
                    raise RuntimeError("Missing render memory limits")
                budget, heap, free = map(int, capacity.groups())
                pool = max(heap // 2, heap - (384 << 20))
                if budget != min(pool, free // 4) // 8192 * 8192:
                    raise RuntimeError("Unexpected production render memory budget")
                if args.debian:
                    budget = min(budget, 128 << 20)
                    check_memory_retry(text)
                if int(memory[3]) * 4096 != budget:
                    raise RuntimeError("The resident pool did not use the selected budget")
                rings = re.search(r"intel\.check\] queued contexts=([1-9]\d*) wakes=([1-9]\d*)\b", text)
                if not rings:
                    raise RuntimeError("Intel observer did not receive queued Venus ring notifications")
                print(rings[0], flush=True)
                if (f"Mesa {driver}" not in text or
                        "PASS cross-process DMA-BUF CPU mappings" not in text or
                        (args.debian and "SYNC_FD queue completion" not in text) or
                        (args.debian and "PASS abandoned pending fence reported EIO" not in text) or
                        (args.debian and "fence pending before host signal" not in text) or
                        f"Frame 0 unexpected pixel {int(args.debian_desktop)} = " not in text or
                        "DEBIAN-OBSERVER-REJECTED no-execution" not in text or
                        not re.search(r"intel\.check\] Linux VM drained batches=[1-9]\d* no-execution "
                                      rf"imports=[1-9]\d* releases={producers}\b", text)):
                    raise RuntimeError("Debian did not reject the no-execution renderer cleanly")
                print(f"PASS Debian negative control, no GPU execution (smp={args.smp})", flush=True)

        guest = "/alter/linux/bin/negoto-smoke"
        if args.debian or args.debian_desktop:
            guest += " --debian-desktop" if args.debian_desktop else " --debian"
            if user_snapshot:
                guest += "-user-snapshot"
        if args.intel_observer:
            guest += "-observer-bdw" if args.intel_observer == "hasvk" else "-observer"
        if args.virtio_venus and not interactive:
            guest += " --virtio-venus"
            engine = IntelEngine(args.virtio_venus, process.pid)
            engine.start()

        if interactive:
            from interactive_gpu import Desktop, check_user, run_framebuffer
            keys.update({";": "semicolon", "$": "shift-4", "?": "shift-slash", ">": "shift-dot", "|": "shift-backslash",
                         "'": "apostrophe", ":": "shift-semicolon", "*": "shift-8", "_": "shift-minus", "=": "equal"})
            enter("nanami-info display --gpu")
            wait_for(prompt.ready)
            screenshot_at(logs / "renderer-status.png")
            # Capture the display path separately. VirtIO can forward 3D
            # without exposing the connector behind the host display.
            enter("nanami-info display --monitor")
            wait_for(prompt.ready)
            screenshot_at(logs / "monitor-status.png")
            if args.interactive_framebuffer:
                kind = "virtual" if args.interactive_framebuffer == "virtio" else "framebuffer"
                wait_for(lambda text: display_ready(text, kind)
                         or (kind == "framebuffer" and "fb-server] framebuffer mapped" in text))
            position = len(checked_serial())
            desktop = None
            suffix = "-user" if args.user_bundles else ""
            if args.debian_desktop:
                desktop = Desktop(logs)
                snapshot = (lambda: host_stats.snapshot(process.pid)) if args.host_process_stats else None
                samples = desktop.start(enter, wait_for, send, suffix, snapshot=snapshot)
                if samples:
                    intervals = {end: host_stats.interval(samples[start], samples[end])
                                 for start, end in (("command", "stream"), ("command", "desktop"),
                                                    ("shortcut", "terminal"))}
                    report = dict(smp=args.smp, accel=args.accel, poll_ms=args.host_poll_ms,
                                  samples=samples, intervals=intervals)
                    (logs / "xfce-startup.json").write_text(json.dumps(report, indent=2) + "\n")
            else:
                enter(f"negoto run -b /alter/linux/debian{suffix} d")
            # Both OCI bundles run /bin/sh /init. No parent holds card0.
            # A render provider need not be opened until the first client.
            wait_for(lambda text: re.search(
                r"context prepared pid=\d+ image=(?:sh|dash|bash)\b", text[position:]))
            time.sleep(2)
            if args.interactive_framebuffer:
                run_framebuffer(enter, wait_for, desktop, apps=args.interactive_apps,
                                pixels=args.interactive_software, user=args.user_bundles,
                                audio=args.interactive_audio)
                if desktop:
                    wait_for(lambda _: desktop.difference(desktop.sample(), desktop.native) < .1)
                    click_at(160, 95)
                wait_for(prompt.ready)
                text = checked_serial()
                if "Venus service bound" in text[position:]:
                    raise RuntimeError("A renderer was selected during the framebuffer control")
                if (args.default_bundles or args.user_bundles) and re.search(
                        r"honoka\.venus\]|honoka\] Vulkan (?:tiles=|startup failed|disabled)", text):
                    raise RuntimeError("Honoka attempted Vulkan composition without a render service")
                screenshot_at(logs / "framebuffer-return.png")
                audio_checked = bool(args.interactive_audio)
                if args.interactive_apps:
                    print(f"PASS Xfce llvmpipe OpenGL and CPU Vulkan (smp={args.smp})")
                if args.interactive_software:
                    print(f"PASS software Vulkan and Zink on Lavapipe (smp={args.smp})")
                print(f"PASS Debian on {kind} display without a render node (smp={args.smp})")
                raise SystemExit(0)
            # Xorg and desktop startup can use Venus before any test window
            # opens. Count only new DRM clients from the foreground workload.
            engine = IntelEngine(args.virtio_venus, process.pid)
            engine.start()
            # Only all selected checks succeeding can return to the native
            # shell. The following native command doesn't exist in Debian.
            minimum = 4 if args.interactive_sharing else 2
            command = "nanami-gpu-check --sharing" if args.interactive_sharing else "nanami-gpu-check"
            if args.interactive_fdinfo:
                command += " --forwarded"
                if not desktop:
                    # This Vulkan client must reach the host and render,
                    # yet fail the local time check inside the guest.
                    # Normal images omit exit diagnostics. Require the exact
                    # engine.h status in the guest before the positive run.
                    command = "nanami-gpu-check --local; test $? -eq 79 && " + command
                    minimum += 1
            if args.interactive_record:
                minimum += 1
                command += " --record"
            if args.interactive_transfer:
                minimum += 2
                command += " --transfer"
            if args.interactive_timestamp:
                minimum += 1
                command += " --timestamp"
            if args.interactive_timeline:
                minimum += 1
                command += " --timeline"
            if args.interactive_sync:
                # Only count the two pairs which write pixels. Queue markers
                # and CPU mappings alone need no render-engine activity.
                minimum += 4
                command += " --sync"
            if args.interactive_profile:
                command += " --profile"
            command = "test -c /dev/dri/renderD128 && test -r /sys/class/drm/renderD128/dev && " + command
            if args.user_bundles:
                command = check_user(command)
            if desktop:
                if args.interactive_apps:
                    desktop.apps(enter, wait_for, engine)
                    engine.require_progress("Debian applications", minimum=2)
                    # Count the subsequent triangles independently. Require
                    # a successful vkcube exit in the same Xfce shell.
                    engine = IntelEngine(args.virtio_venus, process.pid)
                    engine.start()
                    command = "test $? -eq 0 && " + command
                if args.interactive_glx:
                    minimum += 1
                windows = " --glx" if args.interactive_glx else " --x11"
                enter(command + windows + " && xfce4-session-logout --logout", interval=0.19)
                desktop.check(wait_for, engine, click_at, glx=args.interactive_glx)
            else:
                enter(command + " && exit")
            wait_for(lambda text: re.search(
                r"alter\.gpu\] Venus service bound session=\d+ capset=[1-9]\d*", text[position:]))
            wait_for(lambda _: engine.active_clients() >= minimum)
            # A queue marker can use the GPU too. Wait for the successful
            # foreground exit before sending any input to the next program.
            wait_for(prompt.ready)
            check_gpu_exits(re.sub(r"\x1b\[[0-9;]*m", "", checked_serial()),
                            args.interactive_fdinfo and not desktop)
            engine.require_progress("Debian interactive", minimum=minimum)
            screenshot_at(logs / "debian-checks.png")
            check_compositor()
            engine = IntelEngine(args.virtio_venus, process.pid)
            engine.start()
            position = len(checked_serial())
            enter("alter --gpu-vulkan")
            wait_for(lambda text: "native.venus] PASS renderer=" in text[position:])
            native = venus_identity(checked_serial()[position:], "native", "intel")
            if not native:
                raise RuntimeError("Missing native Intel adapter identity")
            engine.require("native after Debian", native)
            time.sleep(1)
            screenshot_at(logs / "native-check.png")
            print(f"PASS interactive Debian GPU checks and return to the native shell (smp={args.smp})")
            raise SystemExit(0)

        def check_rendering():
            if engine:
                text = checked_serial()
                for pattern in (r"alter\.gpu\] Venus service bound session=\d+ capset=[1-9]\d*",
                                r"PASS triangle\+compute backend=venus-intel frames=[1-9]\d*",
                                r"PASS Zink backend=venus-intel frames=[1-9]\d*"):
                    if not re.search(pattern, text):
                        raise RuntimeError(f"Missing Debian renderer evidence {pattern}")
                if args.debian and "PASS wait before signal points=65 final=8589934657" not in text:
                    raise RuntimeError("Missing the Debian Vulkan wait-before-signal result")
                engine.require_progress("Debian", minimum=3)
                check_compositor()
        if args.kms_network:
            guest += " --kms-network"
        if args.shared_payloads:
            guest += " --shared-payloads"
        if args.syscall_scope_fixture:
            guest += f" --syscall-scope-fixture {args.syscall_scope_fixture}"
        if args.ram_sharing_reuse:
            guest = "/alter/linux/bin/ram-share-smoke --ram-sharing-reuse"
        if args.ram_alias_retirement:
            guest = "/alter/linux/bin/ram-share-smoke --ram-alias-retirement"
        if args.private_readonly_fork:
            guest = "/alter/linux/bin/ram-share-smoke --private-readonly-fork"
        if args.tinycore:
            guest += " --tinycore"
        if args.tinycore_desktop or args.tinycore_file_mapping:
            guest += " --tinycore-desktop"
        if args.tinycore_apps or args.tinycore_app_launch_perf:
            guest += " --tinycore-apps"
        if args.tinycore_perf:
            guest += " --tinycore-perf"
        if args.tinycore_process_perf:
            guest += " --tinycore-process-perf"
        if args.tinycore_startup_perf:
            guest += " --tinycore-startup-perf"
        enter(guest, interval=0.25)
        if args.debian_desktop:
            wait_for(lambda text: re.search(r"DEBIAN-DESKTOP-READY x=\d+ y=\d+", text))
            ready = re.search(r"DEBIAN-DESKTOP-READY x=(\d+) y=(\d+) width=(\d+) height=(\d+)", checked_serial())
            x, y, width, height = map(int, ready.groups())
            assert (width, height) == (1280, 720)
            assert 0 <= x < width and 0 <= y < height
            screenshot_at(logs / "debian-desktop-ready.png")
            # Session startup can change focus or the keyboard map. Retry
            # the real USB challenge until the client acknowledges it; never
            # inject another challenge after application launch has started.
            for attempt in range(5):
                if "DEBIAN-X11-INPUT-PASS" in checked_serial():
                    break
                click_at(82 + x, 110 + y)
                send("mouse_button 1")
                time.sleep(0.1)
                send("mouse_button 0")
                for character in "nanami-xfce":
                    send(f"sendkey {keys.get(character, character)} 40")
                    time.sleep(0.25)
                deadline = time.monotonic() + 5
                while time.monotonic() < deadline and "DEBIAN-X11-INPUT-PASS" not in checked_serial():
                    time.sleep(0.1)
            assert "DEBIAN-X11-INPUT-PASS" in checked_serial(), "X11 keyboard/pointer challenge failed"
            apps = re.compile(r"DEBIAN-DESKTOP-APPS-READY panel=true desktop=true terminal=true[^\n]*\n")
            wait_for(apps.search)
            # The guest checked Xfwm's active window. A click at the
            # desktop centre could select another, overlapping client.
            if "handshake=pty" in apps.search(checked_serial()).group():
                # Only repeat the idempotent shell handshake. Never retry
                # the actual application, package or GPU checks.
                for attempt in range(5):
                    if "DEBIAN-TERMINAL-READY" in checked_serial():
                        break
                    enter("nanamiready", interval=0.2)
                    deadline = time.monotonic() + 4
                    while time.monotonic() < deadline and "DEBIAN-TERMINAL-READY" not in checked_serial():
                        time.sleep(0.1)
                assert "DEBIAN-TERMINAL-READY" in checked_serial(), "Terminal keyboard handshake failed"
            profile = "observer" if args.intel_observer else "gpu" if engine else "desktop"
            mode = "churn" if args.debian_process_churn else "normal"
            enter(f"sh /usr/local/bin/nanami-debian-tools --terminal {profile} {mode}", interval=0.25)
            wait_for(lambda text: f"DEBIAN-TERMINAL-INPUT-PASS {profile} {mode}" in text)
            screenshot_at(logs / "debian-desktop-apps.png")
            wait_for(lambda text: "DEBIAN-DESKTOP-PASS xorg=true xfwm=true keyboard=true pointer=true cleanup=true" in text)
            check_observer()
            check_rendering()
            if loss_relay is not None:
                loss_relay.assert_recovered()
            print(f"PASS Debian Xorg/Xfwm, worker spawn, inotify/pidfd, apt, Thunar/settings/About/terminal, keyboard/pointer and cleanup (smp={args.smp})", flush=True)
            raise SystemExit(0)
        if args.debian:
            wait_for(lambda text: "DEBIAN-PASS negoto=true alter-linux=true console=true" in text)
            check_observer()
            check_rendering()
            if user_snapshot:
                if "DEBIAN-USER-PASS sudo=true apt=true passwd=true no-new-privs=true" not in checked_serial():
                    raise RuntimeError("Missing Debian user checks")
                print("PASS Debian sudo, local apt install, passwd and no_new_privs")
            print(f"PASS Debian console through negoto + Alter/Linux (smp={args.smp})", flush=True)
            raise SystemExit(0)
        if args.kms_network:
            wait_for(lambda text: "KMS-NETWORK-PASS modeset=true flip=true icmp=true dns=true" in text)
            print(f"PASS negoto KMS modeset/flip, ICMP and DNS (smp={args.smp})", flush=True)
            raise SystemExit(0)
        if args.syscall_scope_fixture:
            enabled = args.syscall_scope_fixture == "active"
            marker = f"SYSCALL-SCOPE-FIXTURE-PASS cleanup=true enabled={int(enabled)} readout={2 if enabled else 0}"
            wait_for(lambda text: re.search(r"(?m)^" + re.escape(marker) + r"\r?\n", text))
            result = scope_report.validate_checked_fixture(checked_serial(), enabled)
            if args.scope_disk_readout:
                # The native fixture syncs VFS before the footer. All host
                # conversion/extraction happens after this VM has been reaped.
                process.terminate()
                process.wait(timeout=5)
                result.update(schema=3, report_transport="synced-private-overlay",
                              bootstrap="diagnostic-compositor-render-plus-fixed-10s-settle",
                              raw_packets=scope_disk.extract(overlay, logs, enabled))
            (logs / "scope-fixture-result.json").write_text(json.dumps(result, indent=2) + "\n")
            print(f"PASS scope fixture enabled={int(enabled)} smp={args.smp}; no performance admission", flush=True)
            raise SystemExit(0)
        if args.shared_payloads:
            wait_for(lambda text: "SHARED-PAYLOADS-PASS tcc=true execute=true directories=true freebsd=true" in text)
            send(f"screendump {logs / 'shared-payloads.png'} -f png")
            print(f"PASS shared directory imports, Tiny Core TCC compile/execute, FreeBSD import (smp={args.smp})", flush=True)
            raise SystemExit(0)
        if args.tinycore_file_mapping:
            marker = "TINYCORE-FILE-MAPPING-PASS"
            wait_for(lambda text: marker in text)
            print(f"PASS {marker} (smp={args.smp}; no GUI assertion)", flush=True)
            raise SystemExit(0)
        if args.private_readonly_fork:
            marker = "PRIVATE-READONLY-FORK-PASS ram=true guarded-write=true isolation=true"
            wait_for(lambda text: re.search(re.escape(marker) + r" source-reap=true\r?\n", text))
            for line in checked_serial().splitlines():
                if "PRIVATE-RO-RAM " in line or line.startswith("PRIVATE-READONLY-FORK-PASS "):
                    print(line, flush=True)
            print(f"PASS {marker} (smp={args.smp})", flush=True)
            raise SystemExit(0)
        if args.ram_sharing_reuse:
            marker = "RAM-SHARING-REUSE-PASS rounds=8 peer-data=true cleanup=true"
            wait_for(lambda text: marker in text)
            print(f"PASS {marker} (smp={args.smp})", flush=True)
            raise SystemExit(0)
        if args.ram_alias_retirement:
            marker = "RAM-ALIAS-RETIREMENT-PASS rounds=4 aliases=2 cleanup=true"
            wait_for(lambda text: marker in text)
            print(f"PASS {marker} (smp={args.smp})", flush=True)
            raise SystemExit(0)
        if args.tinycore_startup_perf:
            wait_for(lambda text: "TINYCORE-STARTUP-PERFORMANCE-PASS samples=3 cleanup=true" in text)
            for line in checked_serial().splitlines():
                if "STARTUP-PERF " in line:
                    print(line, flush=True)
            raise SystemExit(0)
        if args.tinycore_process_perf:
            # The summary prefix precedes the captured workload output. Do not
            # stop QEMU halfway through UART emission of the timing samples.
            wait_for(lambda text: "TINYCORE-PROCESS-PERFORMANCE-PASS" in text
                     and re.search(r"(?m)^PROCESS-PERFORMANCE-PASS\r?$", text))
            for line in checked_serial().splitlines():
                if "PROCESS-PERF " in line:
                    print(line, flush=True)
            raise SystemExit(0)
        if args.tinycore_perf:
            # The prefix is printed before the captured timing report. Wait
            # for its footer too, before quitting QEMU or reading the samples.
            wait_for(lambda text: "TINYCORE-PERFORMANCE-PASS" in text
                     and re.search(r"(?m)^DESKTOP-PERFORMANCE-PASS\r?$",
                                   text.split("TINYCORE-PERFORMANCE-PASS", 1)[1]))
            text = checked_serial()
            for line in text.splitlines():
                if line.startswith("FRAME-PERF "):
                    print(line, flush=True)
            print(text.split("TINYCORE-PERFORMANCE-PASS", 1)[1], flush=True)
            raise SystemExit(0)

        if args.tinycore_app_launch_perf:
            label = args.tinycore_app_launch_perf
            wait_for(lambda text: "TINYCORE-APPLICATIONS-READY" in text)
            if args.host_vcpu_cpus is not None:
                placement["before_launch"] = host_affinity.apply(process.pid, vcpu_tids, args.host_vcpu_cpus, args.host_io_cpu)
                (logs / "host-explicit-affinity.json").write_text(json.dumps(placement, indent=2) + "\n")
            if args.host_cpus is not None:
                expected = {int(cpu) for cpu in args.host_cpus.split(",")}
                affinities = {int(path.name): sorted(os.sched_getaffinity(int(path.name)))
                              for path in pathlib.Path(f"/proc/{process.pid}/task").iterdir()}
                if not affinities or any(set(cpus) != expected for cpus in affinities.values()):
                    raise RuntimeError("QEMU thread affinity does not match --host-cpus")
                (logs / "host-affinity.json").write_text(json.dumps(dict(
                    expected=sorted(expected), observed_threads=affinities), indent=2) + "\n")
            click_at(300, 300)
            keys.update({">": "shift-dot", "&": "shift-7", " ": "spc"})
            observer_mode = " ping" if args.app_launch_ready == "ping" else ""
            command_text = f"/bin/aw {label}{observer_mode} &\n"
            if args.app_syscall_scope and args.app_syscall_scope != "baseline":
                command_text = f"/bin/aw-scope {label} ping {args.app_syscall_scope} &\n"
            for character in command_text:
                send(f"sendkey {keys.get(character, character)} 40")
                time.sleep(0.25)
            wait_for(lambda text: f"APP-OBSERVER-READY {label}\n" in text.replace("\r\n", "\n"))
            completion = f"APP-WINDOW-READY {label}"
            if args.app_launch_ready == "ping":
                completion = f"APP-EVENTLOOP-REPLY {label}"
            assert completion not in checked_serial(), "stale window observation"
            if args.host_vcpu_cpus is not None:
                placement["at_press"] = host_affinity.verify(process.pid, vcpu_tids, args.host_vcpu_cpus, args.host_io_cpu)
                (logs / "host-explicit-affinity.json").write_text(json.dumps(placement, indent=2) + "\n")
            host_samples = {}

            def sample_before_press():
                host_samples["cpu_cost_admitted"] = False
                host_samples["physical_cpu_attribution_verified"] = False
                host_samples["before"] = host_stats.snapshot(process.pid)
                host_samples["before_threads"] = host_stats.thread_snapshot(process.pid, cpu_info, args.smp)

            pressed, release_begin, released = click_at(*dock_at(label.capitalize()),
                before_press=sample_before_press if args.host_process_stats else None)
            wait_for(lambda text: re.search(r"(?m)^" + re.escape(completion) + r"(?: ping-roundtrip-ns=\d+)?\r?\n", text))
            ready_at = time.monotonic_ns()
            elapsed = ready_at - pressed
            if args.host_process_stats:
                host_samples["after"] = host_stats.snapshot(process.pid)
                host_samples["after_threads"] = host_stats.thread_snapshot(process.pid, cpu_info, args.smp)
                host_samples["interval"] = host_stats.interval(host_samples["before"], host_samples["after"])
                host_samples["thread_interval"] = host_stats.thread_interval(
                    host_samples["before_threads"], host_samples["after_threads"], host_samples["interval"])
                (logs / "host-process-stats.json").write_text(json.dumps(host_samples, indent=2) + "\n")
            (logs / "app-launch-result.json").write_text(json.dumps(dict(
                application=label, endpoint=args.app_launch_ready,
                accel=args.accel, cpu=cpu, smp=args.smp,
                host_ns=elapsed, release_begin_ns=release_begin - pressed,
                release_end_ns=released - pressed,
                host_poll_ms=args.host_poll_ms, native_observer_poll_ms=100,
                diagnostic_timeline=args.app_launch_timeline, performance_admitted=False,
                host_from_release_ack_ns=ready_at - released), indent=2) + "\n")
            screenshot = logs / f'app-launch-{label}.png'
            capture_begin, capture_end = screenshot_at(screenshot)
            (logs / "app-launch-capture.json").write_text(json.dumps(dict(
                screenshot=screenshot.name, capture_begin_ns=capture_begin - pressed,
                capture_end_ns=capture_end - pressed, first_ping_observed_ns=ready_at - pressed,
                painted_input_readiness_verified=False,
            ), indent=2) + "\n")
            print(f"APP-LAUNCH-PERF application={label} host-ns={elapsed} release-command-begin-ns={release_begin - pressed} release-command-end-ns={released - pressed} host-from-release-ack-ns={ready_at - released} native-observer-poll-ms=100 host-poll-ms={args.host_poll_ms} window={args.app_launch_ready}", flush=True)
            if args.app_launch_ready == "ping":
                print(next(line for line in checked_serial().splitlines() if line.startswith(completion)), flush=True)
            if args.app_launch_timeline:
                launch_timeline(ready_at, pressed)
            if args.app_launch_rtt:
                wait_for(lambda text: re.search(r"(?m)^APP-X11-RTT-PASS count=128 raw-ns=\d+,\d+,\d+ xlib-ns=\d+,\d+,\d+\r?\n", text))
                report = next(line for line in checked_serial().splitlines() if line.startswith("APP-X11-RTT-PASS "))
                (logs / "app-launch-rtt.txt").write_text(report + "\n")
                print(report, flush=True)
            if args.host_vcpu_cpus is not None:
                placement["after_measurement"] = host_affinity.verify(process.pid, vcpu_tids, args.host_vcpu_cpus, args.host_io_cpu)
                (logs / "host-explicit-affinity.json").write_text(json.dumps(placement, indent=2) + "\n")
            if args.app_syscall_scope:
                if args.app_syscall_scope != "baseline":
                    wait_for(lambda text: re.search(r"(?m)^APP-SCOPE-SAVED " + re.escape(label) + r"\r?\n", text))
                process.terminate()
                process.wait(timeout=5)
                packets = {}
                if args.app_syscall_scope != "baseline":
                    packets = scope_disk.extract(overlay, logs, args.app_syscall_scope != "off",
                                                 application_mode=args.app_syscall_scope)
                (logs / "app-syscall-scope-result.json").write_text(json.dumps(dict(
                    schema=1, application=label, mode=args.app_syscall_scope,
                    functional=True, performance_admitted=False, raw_packets=packets,
                    boundary="before-observer-ready-through-first-ping-reply",
                    coverage="all-linux-dispatch-in-one-alter-including-background",
                    bootstrap="diagnostic-compositor-render-plus-fixed-10s-settle",
                    counter_identity="local-unverified"), indent=2) + "\n")
            # This cold-launch measurement ends with the VM, not an OCI-reuse
            # assertion. The independent desktop regression covers cleanup.
            if args.app_launch_timeline:
                print(f"APP-LAUNCH-TIMELINE-FUNCTIONAL-PASS application={label}; painted/input readiness unverified; no performance admission", flush=True)
            elif args.app_syscall_scope:
                print(f"APP-LAUNCH-SCOPE-FUNCTIONAL-PASS application={label}; no performance admission", flush=True)
            else:
                print(f"APP-LAUNCH-PERFORMANCE-PASS application={label}", flush=True)
            raise SystemExit(0)

        if args.tinycore_apps:
            wait_for(lambda text: "TINYCORE-APPLICATIONS-READY" in text)
            time.sleep(3)
            click_at(300, 300)
            keys.update({">": "shift-dot", "<": "shift-comma", "&": "shift-7"})
            for character in "/bin/nanami-desktop-pointer &\n":
                send(f"sendkey {keys.get(character, character)} 40")
                time.sleep(0.25)
            wait_for(lambda text: "X11-POINTER " in text)
            # Compare X QueryPointer with known positions in the 800x600
            # backing, through USB -> Honoka -> Alter -> PS/2 -> unmodified X.
            for target in [(300, 300), (700, 550), (200, 200)]:
                click_at(*target, click=False)
                expected = f"X11-POINTER {target[0] - 84} {target[1] - 110}"
                wait_for(lambda text: expected in text)
            for _ in range(80):
                for dx, dy in [(7, 3), (-7, -3)]:
                    send(f"mouse_move {dx} {dy}")
                    time.sleep(0.002)
            # A new sentinel avoids accepting a pre-burst observation.
            send("mouse_move 11 13")
            wait_for(lambda text: "X11-POINTER 127 103" in text)
            print("PASS X11 pointer coordinates after motion burst/reversal", flush=True)
            click_at(300, 300)
            # Keep the test alive after its terminal closes, so that the
            # terminal cannot cover newly mapped GUI windows in the screenshot.
            command_text = "/bin/busybox nohup /bin/busybox sh /usr/local/bin/nanami-desktop-test > /tmp/desktop-apps-run.log 2>&1 < /dev/null & exit\n"
            for character in command_text:
                send(f"sendkey {keys.get(character, character)} 40")
                time.sleep(0.25)
            for application in ["files", "images", "paint", "calculator", "clock"]:
                wait_for(lambda text: f"TINYCORE-APP-WINDOW {application}" in text)
                send(f"screendump {logs / f'tinycore-app-{application}.png'} -f png")
            wait_for(lambda text: "TINYCORE-APPLICATIONS-VERIFIED" in text)
            click_at(*dock_at("Exit desktop"))
            wait_for(lambda text: "TINYCORE-APPLICATIONS-PASS windows=true cleanup=true" in text)
            print(f"PASS Tiny Core GUI applications: Files, Images, Paint, Calculator and Clock (smp={args.smp})", flush=True)
            raise SystemExit(0)

        def exercise_desktop(cycle):
            wait_for(lambda text: f"TINYCORE-DESKTOP-READY cycle={cycle}" in text)
            time.sleep(3)
            send(f"screendump {logs / f'tinycore-desktop-{cycle}-ready.png'} -f png")
            # Actual USB mouse -> Honoka queue -> PS/2 -> X11/FLWM title drag.
            # USB boot mice have signed 8-bit relative reports. Reset with
            # bounded deltas rather than overflowing a single huge report.
            for _ in range(30):
                send("mouse_move -100 -100")
                time.sleep(0.15)
            for dx, dy in [(30, 0)] * 10 + [(0, 29)] * 5:
                send(f"mouse_move {dx} {dy}")
                time.sleep(0.15)
            send("mouse_button 1")
            time.sleep(0.2)
            for _ in range(9):
                send("mouse_move 10 5")
                time.sleep(0.15)
            send("mouse_button 0")
            time.sleep(1)
            send(f"screendump {logs / f'tinycore-desktop-{cycle}-drag.png'} -f png")
            send("mouse_move -40 90")
            send("mouse_button 1")
            time.sleep(0.1)
            send("mouse_button 0")
            keys[">"] = "shift-dot"
            keys["&"] = "shift-7"
            command_text = (f"sh /usr/local/bin/nanami-desktop-links-test {cycle}"
                            " && echo desktop-input-ok > /tmp/desktop-input-ok\n")
            for character in command_text:
                send(f"sendkey {keys.get(character, character)} 40")
                time.sleep(0.25)
            wait_for(lambda text: f"TINYCORE-DESKTOP-INPUT-PASS cycle={cycle}" in text)
            send(f"screendump {logs / f'tinycore-desktop-{cycle}-input.png'} -f png")
            for character in "exit\n":
                send(f"sendkey {keys.get(character, character)} 40")
                time.sleep(0.25)
            time.sleep(3)
            send(f"screendump {logs / f'tinycore-desktop-{cycle}-terminal-closed.png'} -f png")
            # The initial terminal is gone; only a real dock action can create
            # the new X terminal that writes the independently read marker.
            click_at(*dock_at("Terminal"))
            time.sleep(4)
            send(f"screendump {logs / f'tinycore-desktop-{cycle}-launched.png'} -f png")
            terminal_marker("echo desktop-launch-ok > /tmp/desktop-launch-ok",
                            f"TINYCORE-DESKTOP-LAUNCH-PASS cycle={cycle}",
                            f"tinycore-desktop-{cycle}-launch-timeout.png")
            if cycle == 2:
                # Leave no other interactive terminal that could accidentally
                # execute the Information window's verification command.
                for character in "exit\n":
                    send(f"sendkey {keys.get(character, character)} 40")
                    time.sleep(0.25)
                time.sleep(3)
            else:
                click_at(*dock_at("Editor"))
                time.sleep(10)
                send(f"screendump {logs / f'tinycore-desktop-{cycle}-editor.png'} -f png")
                # Stock wbar is not always-on-top. Move the editor off the dock.
                click_at(400, 296, click=False)
                send("mouse_button 1")
                for _ in range(10):
                    send("mouse_move -10 -10")
                    time.sleep(0.15)
                send("mouse_button 0")
                time.sleep(1)
                send(f"screendump {logs / f'tinycore-desktop-{cycle}-apps.png'} -f png")
            click_at(*dock_at("Tiny Core information"))
            time.sleep(6)
            send(f"screendump {logs / f'tinycore-desktop-{cycle}-info.png'} -f png")
            click_at(300, 300)
            terminal_marker("echo desktop-info-ok > /tmp/desktop-info-ok",
                            f"TINYCORE-DESKTOP-INFO-PASS cycle={cycle}",
                            f"tinycore-desktop-{cycle}-info-timeout.png")
            send(f"screendump {logs / f'tinycore-desktop-{cycle}-info-command.png'} -f png")
            click_at(*dock_at("Exit desktop"))
            wait_for(lambda text: f"TINYCORE-DESKTOP-SESSION-PASS cycle={cycle}" in text)
            send(f"screendump {logs / f'tinycore-desktop-exit-{cycle}.png'} -f png")

        if args.tinycore_desktop:
            for cycle in range(1, 3):
                exercise_desktop(cycle)
            wait_for(lambda text: "TINYCORE-DESKTOP-PASS x11=true input=true cleanup=true" in text)
            print(f"PASS Tiny Core desktop twice in one boot: X11/FLWM/wbar, Terminal/Editor/Information launch, real input and Exit/restart cleanup (smp={args.smp})", flush=True)
            raise SystemExit(0)
        marker = "NEGOTO-SMOKE-PASS reuse=20 cleanup=true"
        if args.tinycore:
            marker = "TINYCORE-SMOKE-PASS init=true dynamic=true interactive=true"
        wait_for(lambda text: marker in text)
        text = checked_serial()
        required = ["NEGOTO-LIFECYCLE-PASS", "NEGOTO-READONLY-PASS", "NEGOTO-KILL-PASS", "NEGOTO-SIGNALS-PASS", "NEGOTO-SIGNAL-ABI-PASS", "NEGOTO-ASYNC-SIGNALS-PASS", "NEGOTO-CTRL-C-PASS", "NEGOTO-CLI-PASS", "NEGOTO-INTERACTIVE-PASS"]
        if args.tinycore:
            required = ["TINYCORE-CHMOD-PASS", "TINYCORE-PS-PASS", "TINYCORE-INIT-PASS", "TINYCORE-CONSOLE-PASS"]
        for marker in required:
            if marker not in text:
                raise RuntimeError(f"Missing {marker}")
        if args.tinycore:
            # Also retain the normal GUI launch, not only the synthetic console
            # used by the assertions above. The disk remains a QEMU snapshot.
            for command_text in ["negoto run --bundle /alter/linux/tinycore tinycore", "ls", "cat /etc/os-release"]:
                time.sleep(5)
                checked_serial()
                for character in command_text + "\n":
                    send(f"sendkey {keys.get(character, character)} 40")
                    time.sleep(0.25)
            time.sleep(5)
            checked_serial()
            send(f"screendump {logs / 'tinycore-console.png'} -f png")
            for character in "exit\n":
                send(f"sendkey {keys.get(character, character)} 40")
                time.sleep(0.25)
            time.sleep(1)
            checked_serial()
            print(f"PASS Tiny Core init, stock dynamic BusyBox, private root, symlinks, fork/exec, pipes, interactive shell, Ctrl-C and cleanup (smp={args.smp})", flush=True)
        else:
            print(f"PASS OCI lifecycle, rootfs/cwd/env, fork/exec, readonly, asynchronous signals/GPRs/ABI, 20 reuse cycles, native CLI and interactive shell (smp={args.smp})", flush=True)
    except (Exception, KeyboardInterrupt) as error:
        (logs / "failure.json").write_text(json.dumps(dict(
            exception=type(error).__name__, message=str(error), qemu_status=process.poll(),
        ), indent=2) + "\n")
        if process.poll() is None:
            for query in ["info status", "info cpus", "info registers", "info block"]:
                try:
                    (logs / (query.replace(" ", "-") + ".log")).write_bytes(send(query))
                except Exception as monitor_error:
                    (logs / "monitor-failure.log").write_text(str(monitor_error) + "\n")
                    break
            try:
                screenshot_at(logs / "timeout.png")
            except Exception as screenshot_error:
                (logs / "screenshot-failure.log").write_text(str(screenshot_error) + "\n")
        raise
    finally:
        if engine:
            engine.stop()
        process.terminate()
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()
        if loss_relay is not None:
            loss_relay.close(logs / "network-loss.json")
        # The WAV sink writes the frame count as QEMU exits. Never audit a
        # partial file or mask an earlier failure to return from the guest.
        if audio_checked:
            if args.interactive_audio == "playback":
                results = audio_playback.verify(logs / "playback.wav")
                (logs / "playback.json").write_text(json.dumps(results, indent=2) + "\n")
                print(f"PASS ALSA write, mmap and plug conversion (smp={args.smp})")
            else:
                print(f"PASS no ALSA device without an audio provider (smp={args.smp})")
        if args.app_launch_timeline:
            # Decode only after wait(): pixel comparison must not compete with
            # the VM. Captured-state matches are not a readiness/latency PASS.
            report = files_paint.audit_timeline(logs)
            (logs / "app-launch-paint-reference.json").write_text(
                json.dumps(report, indent=2) + "\n")
