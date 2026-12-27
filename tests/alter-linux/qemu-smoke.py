#!/usr/bin/env python3
"""Boot a snapshot, exercise Alter through the shell, and check guest exit codes."""
import argparse
import contextlib
import pathlib
import os
import re
import select
import shutil
import statistics
import subprocess
import sys
import tempfile
import time

from graphics_pixels import has_triangle, read_ppm
from serial_records import DISPLAY_BENCH, honoka_ready, serial_record, serial_record_end, shell_ready
from shell_prompt import ShellPrompt
from venus_engine import venus_identity
from venus_validation import capture_validation

# The legacy launch metadata uses this byte limit (common/abi.rs).
ALTER_IMAGE_NAME_MAX = 24

def started_once(text, binary):
    # Alpha and driver-manager both log the child PID. Either writer can
    # be interrupted. Require at least one intact executable/PID pair and
    # reject duplicates or disagreement even if service registration worked.
    path = re.escape(f"./bin/{binary}")
    spawned = re.findall(rf"spawn pid=(\d+) {path} cpu=", text)
    reported = re.findall(rf"spawned {path} pid=(\d+)\b", text)
    return len(spawned) <= 1 and len(reported) <= 1 and len(set(spawned + reported)) == 1


def msix_enabled(text):
    # Neither the IRQ grant nor scanout alone establishes queue routing.
    return ("controlq MSI-X enabled" in text or bool(re.search(
        r"virtio-gpu\.perf\][^\n]* (?:irqs=[1-9][0-9]*|msix=true)", text))
        or serial_record(text, "[virtio-gpu] controlq MSI-X enabled"))


parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--image", type=pathlib.Path, required=True)
parser.add_argument("--smp", type=int, default=4)
parser.add_argument("--accel", choices=("tcg", "kvm"), default="tcg")
parser.add_argument("--expect-display-transactions", action="store_true",
                    help="require Honoka to validate an imported display image and finish its initial frame")
parser.add_argument("--expect-display-cursor", action="store_true",
                    help="check a separate VirtIO cursor image and movement in QEMU")
parser.add_argument("--memory-mib", type=int, default=4096,
                    help="guest RAM size for memory-pressure fixtures")
parser.add_argument("--key-interval", type=float, default=0.35,
                    help="seconds between emulated key presses (at least 0.06)")
parser.add_argument("--timeout", type=float, default=120, help="guest milestone timeout in seconds")
parser.add_argument("--pcap", action="store_true", help="capture the test NIC for TCP diagnosis")
parser.add_argument("--reorder-download", action="store_true", help="reorder one incoming segment per benchmark download")
parser.add_argument("--storage", choices=("ahci", "virtio", "usb"), default="ahci",
                    help="root-disk transport for driver/PCI regression tests")
parser.add_argument("--program", action="append", help="guest basename and optional arguments (repeatable)")
parser.add_argument("--graphics", action="store_true",
                    help="enable a 640x480 Honoka graphics session for --program")
venus = parser.add_mutually_exclusive_group()
venus.add_argument("--venus-drm", nargs="?", const="vulkan", choices=("vulkan", "zink", "zink-pbo", "info", "webgpu", "sync", "blob", "multi", "recovery", "timeline", "transfer", "record", "timestamp", "future", "external", "external-sync", "external-fence"),
                   help="launch the session worker and use Mesa Venus through renderD128")
venus.add_argument("--freebsd-threads", action="store_true",
                   help="check libthr worker startup, synchronization and TLS without a GPU client")
venus.add_argument("--freebsd-kms", action="store_true",
                   help="check the FreeBSD amd64 KMS ABI using CPU-generated test pixels")
venus.add_argument("--freebsd-venus", nargs="?", const="vulkan", choices=("vulkan", "zink", "zink-pbo"),
                   help="check the FreeBSD Mesa Venus ICD and require Intel render engine activity")
venus.add_argument("--webgpu-lvp", action="store_true",
                   help="run the WebGPU draw and compute fixture on direct Lavapipe")
venus.add_argument("--venus-vtest", nargs="?", const="vulkan", choices=("vulkan", "zink", "info"),
                    help="launch a local virglrenderer and require Mesa Venus with Lavapipe in Alter/Linux")
parser.add_argument("--venus-service", action="store_true",
                    help="bind GPU_SERVICE from Alter/Linux and require Intel Venus renderer activity")
parser.add_argument("--venus-cpu-wsi", action="store_true",
                    help="use the separately staged CPU WSI Venus build with --venus-drm")
parser.add_argument("--venus-inline-present", action="store_true",
                    help="compare inline presentation with asynchronous CPU WSI")
parser.add_argument("--venus-notify", choices=("protocol", "futex", "client", "server", "server-protocol"),
                    help="compare Venus ring wakeups or check one unmodified endpoint")
parser.add_argument("--venus-profile", action="store_true",
                    help="report worker and Zink timings, or per-peer times for shared buffers")
parser.add_argument("--lp-threads", type=int,
                    help="override Lavapipe thread count for a --venus-profile run")
presentation = parser.add_mutually_exclusive_group()
presentation.add_argument("--vkcube", dest="vulkan_output", choices=("xcb", "xlib", "wayland"),
                          help="exercise the packaged cube on Xorg or nested Weston")
presentation.add_argument("--vulkan-wayland", dest="vulkan_output", action="store_const", const="wayland-vk",
                          help="test draw, compute, readback and presentation on nested Weston")
presentation.add_argument("--vulkan-xfce", dest="vulkan_output", action="store_const", const="xfce",
                         help="launch Xfce and verify a managed Vulkan XCB window")
presentation.add_argument("--vulkan-dri3", dest="vulkan_output", action="store_const", const="dri3",
                         help="check DRI3 Open, PRIME pixmap roundtrip and X11 Present")
presentation.add_argument("--vulkan-dri3-stream", dest="vulkan_output", choices=("dri3-vk", "dri3-cpu"),
                         help="draw changing DRI3 frames using imported Vulkan storage or CPU copy")
presentation.add_argument("--zink-x11", dest="vulkan_output", action="store_const", const="glx11",
                         help="require X11 EGL OpenGL via Zink and an independent screen check")
presentation.add_argument("--vulkan-x11", dest="vulkan_output", action="store_const", const="x11",
                         help="start Xorg and check an XCB swapchain through virtual KMS")
presentation.add_argument("--vulkan-swapchain", dest="vulkan_output", action="store_const", const="swap",
                         help="draw and present through a headless Vulkan swapchain")
presentation.add_argument("--vulkan-gbm", dest="vulkan_output", action="store_const", const="gbm",
                         help="verify a GBM scanout buffer exported via PRIME and displayed by Honoka")
presentation.add_argument("--vulkan-atomic", dest="vulkan_output", action="store_const", const="atomic",
                         help="test a libdrm atomic modeset and check the resulting pixels")
presentation.add_argument("--vulkan-kms", dest="vulkan_output", action="store_const", const="kms",
                    help="run vk-check lvp kms and verify the triangle on the composited display")
parser.add_argument("--ctrl-c-after", type=float,
                    help="send real Ctrl-C this many seconds after each checked guest starts")
parser.add_argument("--capture-running-after", type=float,
                    help="capture each guest's running screen this many seconds after launch (0-30)")
parser.add_argument("--visual-program",
                    help="after checked fixtures, launch this guest untraced and capture two animation frames")
parser.add_argument("--nvim-editor", action="store_true",
                    help="edit/save/quit in untraced Neovim, then verify the file with BusyBox")
parser.add_argument("--nvim-colors", action="store_true",
                    help="with --nvim-editor, verify automatic RGB and indexed-color pixels")
parser.add_argument("--nvim-pty", action="store_true",
                    help="run the PTY fixture, then Neovim :terminal with BusyBox, Ctrl-C, resize and exit")
parser.add_argument("--exit-diagnostics", action="store_true",
                    help="log guest exits without per-syscall tracing for measured --program runs (-d)")
parser.add_argument("--diagnostics", action="store_true", help="send explicit Alter traces to serial (-t -d)")
venus.add_argument("--native-webgpu", action="store_true",
                   help="run a native WGSL draw and dispatch on the private wgpu worker")
venus.add_argument("--native-vulkan", action="store_true",
                    help="run a native Venus client against the Lavapipe renderer worker")
parser.add_argument("--host-resources", action="store_true",
                    help="record Linux host CPU time and RSS for this QEMU process")
parser.add_argument("--intel-icd-check", action="store_true",
                    help="run the Nanami ANV negative execution test (no hardware submission)")
parser.add_argument("--kvm-stats", action="store_true",
                    help="measure KVM exits and Linux scheduling for each vCPU during host samples")
parser.add_argument("--pin-vcpus", metavar="LIST",
                    help="bind vCPU threads individually to comma-separated Linux CPU IDs")
parser.add_argument("--display-bench", type=int, metavar="RUNS", default=0,
                    help="repeat the offscreen display RPC and timer benchmark after boot")
parser.add_argument("--gpu-resources", action="store_true",
                    help="verify native graphics resource sharing, timeline events and measurements")
parser.add_argument("--gpu-resource-runs", type=int, default=1,
                    help="number of independent --gpu-resources launches on the same boot")
parser.add_argument("--gpu-channel-peers", type=int, default=1,
                    help="successive peer processes per --gpu-resources sender, 1 through 64")
parser.add_argument("--expect-channel-placement", choices=("same", "split", "bsp", "mixed"),
                    help="check initial guest CPUs of the channel peers (bsp requires SMP diagnostic)")
parser.add_argument("--honoka-layers", action="store_true",
                    help="verify all pixels of five overlapping windows before and after partial damage")
parser.add_argument("--expect-honoka-images", action="store_true",
                    help="require a Linux KMS commit using a registered Honoka image stream")
parser.add_argument("--expect-honoka-vulkan", action="store_true",
                    help="require continued Vulkan composition of translucent shell damage")
parser.add_argument("--expect-honoka-driver", choices=("lavapipe", "intel"),
                    help="require the specified Vulkan driver identity with --expect-honoka-vulkan")
parser.add_argument("--profile-composition", action="store_true",
                    help="record Honoka frame timings during a fixed shell workload")
parser.add_argument("--honoka-idle-seconds", type=int, default=0,
                    help="pause between Vulkan composition counters and the guest workload")
parser.add_argument("--native-info", action="store_true",
                    help="also capture pci-info, network and GPU diagnostics for visual inspection")
parser.add_argument("--intel-dmar", action="store_true",
                    help="use Q35 with a firmware-reported Intel DMA remapping unit")
parser.add_argument("--expect-framebuffer", action="store_true",
                    help="require exactly one fb-server startup, published after initialization, with no active native display")
parser.add_argument("--virtio-venus", type=pathlib.Path, metavar="RENDER_NODE",
                    help="enable host GPU access for a trusted VirtIO guest and use the native GPU service")
parser.add_argument("--validate-venus", action="store_true",
                    help="require host Vulkan synchronization validation for each renderer instance")
parser.add_argument("--native-runs", type=int, default=1,
                    help="repeat the native application in this boot to verify resource retirement")
parser.add_argument("--expect-native-driver", choices=("intel", "lavapipe"), default="lavapipe")
parser.add_argument("--gpu", choices=("std", "virtio"), default="std",
                    help="select the emulated display; defaults to the framebuffer regression")
parser.add_argument("--expect-virtio-gpu", action="store_true",
                    help="require the selected virtio-gpu service and Honoka GPU protocol canvas")
parser.add_argument("--virtio-gpu-no-msix", action="store_true",
                    help="remove VirtIO MSI-X vectors to exercise timer completion")
parser.add_argument("--expect-virtio-msix", action="store_true",
                    help="require MSI-X control queue routing before scanout")
parser.add_argument("--virtio-gpu-iommu", action="store_true",
                    help="offer unsupported ACCESS_PLATFORM to test pre-activation framebuffer fallback")
parser.add_argument("--network", action="store_true", help="attach an isolated user-mode virtio NIC (no external network access)")
parser.add_argument("--internet", action="store_true", help="allow outbound NAT for DNS/ICMP interoperability tests (no port forwarding)")
parser.add_argument("--ui-stress", action="store_true", help="exercise scrollback wrap, page scrolling, clear, and command history; retain screenshots for inspection")
args = parser.parse_args()
if args.validate_venus and not args.virtio_venus:
    parser.error("--validate-venus requires --virtio-venus")
venus_test = args.venus_drm or args.venus_vtest
service_prime = args.venus_service and venus_test in ("external", "external-sync", "external-fence")
if args.venus_service and (not args.virtio_venus or not args.venus_drm or args.venus_notify
                           or args.lp_threads is not None or (args.venus_profile and not service_prime)):
    parser.error("--venus-service needs --virtio-venus and a supported --venus-drm client")
if args.venus_inline_present and not (args.venus_cpu_wsi and args.vulkan_output in ("swap", "x11")):
    parser.error("--venus-inline-present needs --venus-cpu-wsi with --vulkan-swapchain or --vulkan-x11")
if args.venus_cpu_wsi and not args.venus_drm:
    parser.error("--venus-cpu-wsi requires --venus-drm")
if args.venus_notify and (not args.venus_drm or args.venus_cpu_wsi):
    parser.error("--venus-notify selects its own client and requires --venus-drm")
if args.venus_profile and not args.venus_drm:
    parser.error("--venus-profile requires --venus-drm")
if args.lp_threads is not None and (not args.venus_profile or args.lp_threads < 0):
    parser.error("--lp-threads requires --venus-profile and a non-negative count")
if not 1 <= args.gpu_channel_peers <= 64 or (args.gpu_channel_peers > 1 and not args.gpu_resources):
    parser.error("--gpu-channel-peers requires --gpu-resources and a count of 1 through 64")
if args.expect_channel_placement == "mixed" and args.gpu_channel_peers < 2:
    parser.error("mixed placement requires at least two peers per sender")
if args.gpu_resource_runs < 1 or (not args.gpu_resources and (
        args.gpu_resource_runs != 1 or args.expect_channel_placement)):
    parser.error("channel placement and repeated runs require --gpu-resources with a positive count")
if args.display_bench < 0:
    parser.error("--display-bench requires a nonnegative run count")
if args.graphics and not args.program:
    parser.error("--graphics requires --program")
output = args.vulkan_output
cube = output in ("xcb", "xlib", "wayland")
wayland = output in ("wayland", "wayland-vk")
if (cube or wayland) and args.venus_vtest:
    parser.error("vkcube and Wayland support direct or --venus-drm")
if output == "xfce" and not args.venus_drm:
    parser.error("--vulkan-xfce requires --venus-drm")
dri3 = output in ("dri3", "dri3-vk", "dri3-cpu")
if dri3 and not args.venus_drm:
    parser.error("DRI3 checks require --venus-drm")
if output == "glx11" and args.venus_vtest:
    parser.error("--zink-x11 supports direct or --venus-drm")
if output == "x11" and args.venus_vtest:
    parser.error("--vulkan-x11 supports direct or DRM clients")
freebsd = args.freebsd_kms or args.freebsd_threads or args.freebsd_venus
if args.freebsd_venus and not args.virtio_venus:
    parser.error("--freebsd-venus requires --virtio-venus and an Intel render node")
if args.webgpu_lvp or freebsd:
    if output or args.program or args.ctrl_c_after is not None or args.capture_running_after is not None or args.nvim_pty:
        parser.error("graphics probes launch their own program")
    args.program = ["thr-bsd" if args.freebsd_threads else
                    "kms-bsd" if args.freebsd_kms else
                    "gl-bsd venus-intel pipeline" if args.freebsd_venus == "zink-pbo" else
                    "gl-bsd venus-intel" if args.freebsd_venus == "zink" else
                    "vk-bsd" if args.freebsd_venus else "busybox sh /bin/alter-virtgpu.sh webgpu-lvp"]
    args.graphics = not args.freebsd_threads
    args.exit_diagnostics = not args.diagnostics
if args.expect_honoka_driver and not args.expect_honoka_vulkan:
    parser.error("--expect-honoka-driver requires --expect-honoka-vulkan")
if args.honoka_idle_seconds < 0 or (args.honoka_idle_seconds and not args.expect_honoka_vulkan):
    parser.error("a nonnegative idle period requires --expect-honoka-vulkan")
if args.virtio_venus and (args.gpu != "virtio" or args.virtio_gpu_iommu):
    parser.error("--virtio-venus requires --gpu virtio without IOMMU")
direct = bool(args.virtio_venus and args.native_vulkan)
webgpu_service = bool(args.virtio_venus and args.native_webgpu and args.expect_native_driver == "intel")
if args.expect_native_driver == "intel" and not (direct or webgpu_service):
    parser.error("--expect-native-driver intel requires a native client and --virtio-venus")
native_client = args.native_vulkan or args.native_webgpu
if args.native_runs < 1 or (args.native_runs != 1 and not native_client):
    parser.error("--native-runs needs a positive count and a native graphics test")
if native_client:
    if output or venus_test or args.program or args.ctrl_c_after is not None or args.nvim_editor or args.nvim_pty:
        parser.error("a native graphics probe launches its own dedicated worker")
    worker_mode = "native-webgpu" if args.native_webgpu else "native"
    if webgpu_service:
        worker_mode = "service native-webgpu"
    args.program = ["alter --gpu-vulkan"] if direct else [f"busybox sh /bin/alter-virtgpu.sh {worker_mode}"]
    args.program *= args.native_runs
    args.graphics = True
    args.exit_diagnostics = not args.diagnostics
if output or venus_test:
    if args.program or args.ctrl_c_after is not None or args.capture_running_after is not None or args.nvim_pty:
        parser.error("Vulkan checks run their own program and display capture")
    if venus_test:
        if output and venus_test != "vulkan":
            parser.error("a presentation mode requires the Vulkan draw fixture")
        test = output or ("" if venus_test == "vulkan" else venus_test)
        script = "alter-virtgpu" if args.venus_drm else "alter-venus"
        if args.venus_profile:
            threads = "" if args.lp_threads is None else f"{args.lp_threads} "
            test = f"profile {threads}{test}"
        if args.venus_notify:
            test = f"notify-{args.venus_notify} {test}"
        if args.venus_cpu_wsi:
            test = ("cpu-inline " if args.venus_inline_present else "cpu-wsi ") + test
        if args.venus_service:
            test = "service " + test
        args.program = [f"busybox sh /bin/{script}.sh {test}".strip()]
    elif cube or wayland:
        args.program = [f"busybox sh /bin/alter-xorg.sh lvp {output}"]
    elif output == "glx11":
        args.program = ["busybox sh /bin/alter-xorg.sh lvp glx11"]
    elif output == "x11":
        args.program = ["busybox sh /bin/alter-xorg.sh"]
    else:
        args.program = [f"vk-check lvp {output}"]
if (venus_test or cube or wayland or output in ("x11", "glx11")) and not args.diagnostics:
    args.exit_diagnostics = True
if args.exit_diagnostics and args.diagnostics:
    parser.error("choose --exit-diagnostics or --diagnostics")
if not 0.06 <= args.key_interval <= 10:
    parser.error("--key-interval must be between 0.06 and 10 seconds")
if args.timeout <= 0:
    parser.error("--timeout must be positive")
if args.memory_mib < 256:
    parser.error("--memory-mib must be at least 256")
if args.pcap and not (args.network or args.internet):
    parser.error("--pcap requires --network or --internet")
if args.reorder_download and not args.internet:
    parser.error("--reorder-download requires --internet")
for program in args.program or []:
    words = program.split(maxsplit=1)
    basename = ""
    if words:
        basename = pathlib.PurePosixPath(words[0]).name
    if not basename or len(basename.encode()) > ALTER_IMAGE_NAME_MAX:
        parser.error(f"--program requires a basename of 1..{ALTER_IMAGE_NAME_MAX} UTF-8 bytes")
if args.nvim_colors and not args.nvim_editor:
    parser.error("--nvim-colors requires --nvim-editor")
if args.ctrl_c_after is not None and not 0 < args.ctrl_c_after <= 30:
    parser.error("--ctrl-c-after must be greater than 0 and at most 30 seconds")
if args.capture_running_after is not None and not 0 <= args.capture_running_after <= 30:
    parser.error("--capture-running-after must be between 0 and 30 seconds")
if args.visual_program and args.ui_stress:
    parser.error("--visual-program leaves its guest running; it cannot precede --ui-stress")
if args.expect_framebuffer and args.expect_virtio_gpu:
    parser.error("framebuffer and native virtio-gpu expectations are mutually exclusive")
if args.expect_virtio_gpu and args.gpu != "virtio":
    parser.error("--expect-virtio-gpu requires --gpu virtio")
if args.expect_display_cursor:
    if args.gpu != "virtio" or args.virtio_gpu_iommu:
        parser.error("--expect-display-cursor requires native virtio-gpu scanout")
    args.expect_display_transactions = True
if args.virtio_gpu_no_msix or args.expect_virtio_msix:
    if args.gpu != "virtio" or args.virtio_gpu_iommu or (args.virtio_gpu_no_msix and args.expect_virtio_msix):
        parser.error("select a single MSI-X configuration with --gpu virtio and without IOMMU")
    args.expect_display_transactions = True
if args.virtio_gpu_iommu and args.gpu != "virtio":
    parser.error("--virtio-gpu-iommu requires --gpu virtio")
repo = pathlib.Path(__file__).resolve().parents[2]
logs = pathlib.Path(tempfile.mkdtemp(prefix="nanami-alter-test-"))


def expected_layers(updated):
    # Independently reconstruct nanami-info's fixture, rounding after
    # every blend. Do not assume the window position or decoration size.
    colors = (0x9f4107, 0x06e18b, 0x9228f2, 0xd50831, 0x41c8ff)
    rows = []
    for y in range(112):
        row = bytearray()
        for x in range(192):
            mask = (x << 16) ^ (y << 8)
            patch = updated and 32 <= x < 160 and 24 <= y < 88
            background = (0x19ebdf if patch else colors[0]) ^ mask
            for shift in (16, 8, 0):
                channel = (background >> shift) & 255
                for color, opacity in zip(colors[1:], (64, 95, 48, 77)):
                    fg = ((color ^ mask) >> shift) & 255
                    channel = (fg * opacity + channel * (255 - opacity) + 127) // 255
                row.append(channel)
        rows.append(bytes(row))
    return rows


def layers_match(path, rows):
    width, height, pixels = read_ppm(path)
    stride = width * 3
    start = pixels.find(rows[0])
    while start != -1:
        y, x = divmod(start, stride)
        if (x % 3 == 0 and x + len(rows[0]) <= stride and y + len(rows) <= height
                and all(pixels.startswith(row, start + i * stride) for i, row in enumerate(rows))):
            return True
        start = pixels.find(rows[0], start + 1)
    return False


def cube_surface(path):
    # Xorg has a black root. Locate the application's square by its
    # solid clear color along the edges. Do not assume a desktop origin.
    width, height, pixels = read_ppm(path)
    side = 320
    stride = width * 3
    span = side * 3
    # Sample the red channel at eight-pixel intervals for candidate
    # gray values. Confirm all three channels at full resolution.
    candidates = set(re.findall(rb"([^\x00\xff])\1{39}", pixels[::24]))
    for shade in candidates:
        color = shade * 3
        border = color * side
        offset = 0
        while (start := pixels.find(border, offset)) >= 0:
            offset = start + span
            x, y = start // 3 % width, start // stride
            if start % 3 or x + side > width or y + side > height:
                continue
            end = start + (side - 1) * stride
            if pixels[end:end + span] != border or pixels[start - 3:start] == color:
                continue
            rows = [pixels[i:i + span] for i in range(start, end + 1, stride)]
            if any(row[:3] != color or row[-3:] != color for row in rows):
                continue
            frame = b"".join(rows)
            clear = frame.count(color)
            if side * side // 5 < clear < side * side * 9 // 10 and len(set(frame)) > 16:
                return (x, y), frame
    return None


def verify_xorg_cursor(run):
    server = re.search(r'exit pid=(\d+) syscall=\d+ status=0 [^\n]*tgid=\1 image="Xorg"', run)
    if not server:
        raise RuntimeError("Missing Xorg leader exit in cursor trace")
    calls = re.findall(
        rf"\[ *strace {server[1]}\] ioctl\((0x[0-9a-f]+), (0xc02464bb|0xc01c64a3), 0x[0-9a-f]+\) = 0\b",
        run)
    loaded = set()
    for fd, request in calls:
        if request == "0xc02464bb":
            loaded.add(fd)
        elif fd in loaded:
            print("PASS Xorg CURSOR2 and legacy cursor move on the same fd", flush=True)
            return
    raise RuntimeError("Missing successful Xorg CURSOR2 followed by CURSOR")


def verify_ppm_color(path, color):
    _, _, pixels = read_ppm(path)
    # Shell currently uses opacity 224. Most of its test window lies over the
    # white desktop; allow the exact compositor blend as well as opaque pixels.
    blended = bytes((channel * 224 + 255 * (255 - 224) + 127) // 255 for channel in color)
    expected = {color, blended}
    count = sum(pixels[index:index + 3] in expected for index in range(0, len(pixels), 3))
    if count < 10000:
        raise RuntimeError(f"Expected Neovim background {color.hex()}, found only {count} pixels: {path}")


firmware = repo / "spencer/a9nloader-rs/tools"
shutil.copyfile(firmware / "OVMF_VARS.fd", logs / "OVMF_VARS.fd")
serial = logs / "serial.log"
print(f"Test logs: {logs}", flush=True)
machine = "hpet=on"
if args.intel_dmar:
    # The PCI storage profiles supply their own controller. Keep the
    # onboard AHCI function for USB to exercise real boot disk selection.
    machine = "q35,hpet=on" + ("" if args.storage == "usb" else ",sata=off")
command = [
    "qemu-system-x86_64", "-machine", machine, "-accel", args.accel,
    *(["-device", "intel-iommu,intremap=off"] if args.intel_dmar else []),
    "-cpu", "host" if args.accel == "kvm" else "max", "-smp", str(args.smp),
    "-m", str(args.memory_mib), "-display", "none", "-serial", f"file:{serial}",
    "-monitor", "stdio",
    *(["-netdev", "user,id=net0" + ("" if args.internet else ",restrict=on"), "-device",
       "virtio-net,netdev=net0,addr=5,disable-legacy=off,disable-modern=on"]
      if args.network or args.internet else ["-nic", "none"]),
    "-drive", f"if=pflash,format=raw,readonly=on,file={firmware / 'OVMF_CODE.fd'}",
    "-drive", f"if=pflash,format=raw,file={logs / 'OVMF_VARS.fd'}",
    "-drive", f"if=none,id=disk,format=raw,snapshot=on,file={args.image.resolve()}",
]
if args.gpu == "virtio":
    gpu = "virtio-vga,addr=2,xres=1920,yres=1080"
    if args.virtio_venus:
        command[command.index("-display") + 1] = f"egl-headless,rendernode={args.virtio_venus}"
        gpu = gpu.replace("virtio-vga,", "virtio-vga-gl,blob=on,venus=on,hostmem=256M,")
    if args.virtio_venus or args.expect_display_cursor:
        command += ["-vnc", f"unix:{os.path.relpath(logs / 'vnc.sock')}"]
    if args.expect_display_cursor:
        command += ["-trace", "enable=virtio_gpu_update_cursor"]
    if service_prime:
        for event in ("attach", "detach"):
            command += ["-trace", "enable=virtio_gpu_cmd_ctx_res_" + event]
        if args.diagnostics:
            for event in ("cmd_ctx_submit", "fence_ctrl", "fence_resp"):
                command += ["-trace", "enable=virtio_gpu_" + event]
    if args.virtio_gpu_no_msix:
        gpu += ",vectors=0"
    if args.virtio_gpu_iommu:
        gpu += ",iommu_platform=on"
    command += ["-vga", "none", "-device", gpu]
else:
    command += ["-vga", "std"]
if args.storage == "ahci":
    command += ["-device", "ich9-ahci,id=ahci,addr=3",
                "-device", "ide-hd,drive=disk,bus=ahci.0,bootindex=1"]
elif args.storage == "virtio":
    command += ["-device", "virtio-blk-pci,drive=disk,addr=3,disable-legacy=off,disable-modern=on,bootindex=1"]
else:
    command += ["-device", "qemu-xhci,id=xhci,addr=3",
                "-device", "usb-storage,drive=disk,bus=xhci.0,bootindex=1"]
command += ["--no-reboot", "--no-shutdown"]
reorder = None
if args.reorder_download:
    sys.path.insert(0, str(repo / "tests/network"))
    import net_reorder
    reorder = net_reorder.Relay(expected=2 * len(args.program or []))
    command += reorder.arguments()
if args.pcap:
    command += ["-object", f"filter-dump,id=capture,netdev=net0,file={logs / 'network.pcap'}"]
monitor = None
validation = capture_validation(logs) if args.validate_venus else contextlib.nullcontext({})
with (logs / "qemu.log").open("w") as diagnostics, validation as overrides:
    process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=diagnostics,
                               env=dict(os.environ, **overrides))
    application_engine = None
    try:
        monitor = process.stdin
        def send(command):
            if command is not None:
                monitor.write(command.encode() + b"\n")
                monitor.flush()
            # Drain the prompt so HMP cannot block on a full pipe.
            received = b""
            while b"(qemu)" not in received:
                if not select.select([process.stdout], [], [], 5)[0]:
                    raise RuntimeError("QEMU monitor timed out")
                chunk = os.read(process.stdout.fileno(), 4096)
                if not chunk:
                    raise RuntimeError("QEMU monitor closed")
                received += chunk
            return received

        def screen(path):
            if args.virtio_venus:
                from venus_capture import capture
                capture(path)
            else:
                fmt = " -f png" if path.suffix == ".png" else ""
                send(f"screendump {path}{fmt}")

        def engine(expected):
            if args.virtio_venus and expected == "intel":
                from venus_engine import IntelEngine
                return IntelEngine(args.virtio_venus, process.pid)
            return None

        send(None)  # Consume the initial prompt before the first request.

        vcpus = {}
        if args.kvm_stats or args.pin_vcpus:
            if args.accel != "kvm":
                raise RuntimeError("--kvm-stats and --pin-vcpus require --accel kvm")
            vcpus = {int(index): int(tid) for index, tid in re.findall(
                rb"CPU #(\d+): thread_id=(\d+)", send("info cpus"))}
            if set(vcpus) != set(range(args.smp)):
                raise RuntimeError(f"Could not identify KVM vCPUs {vcpus}")
            if args.pin_vcpus:
                hosts = list(map(int, args.pin_vcpus.split(",")))
                if (len(hosts) != args.smp or len(set(hosts)) != args.smp
                        or not set(hosts) <= os.sched_getaffinity(0)):
                    raise RuntimeError("Provide one distinct allowed CPU for each vCPU")
                for index, tid in vcpus.items():
                    os.sched_setaffinity(tid, {hosts[index]})
            args.host_resources = True

        def kvm_snapshot():
            snapshot = {}
            for index, tid in sorted(vcpus.items()):
                thread = pathlib.Path(f"/proc/{process.pid}/task/{tid}")
                send(f"cpu {index}")
                raw = send("info stats vcpu * kvm")
                values = {name.decode(): int(value) for name, value in re.findall(
                    rb"(?m)^ +(exits|irq_exits|halt_exits|io_exits|mmio_exits|halt_wakeup|"
                    rb"halt_wait_ns|halt_poll_success_ns|halt_poll_fail_ns|irq_injections|"
                    rb"host_state_reload|tlb_flush) \(cumulative[^)]*\): (\d+)", raw)}
                if "exits" not in values:
                    raise RuntimeError("QEMU did not return cumulative KVM vCPU statistics")
                status = (thread / "status").read_text()
                for key in ("voluntary_ctxt_switches", "nonvoluntary_ctxt_switches"):
                    values[key] = int(re.search(rf"^{key}:\s+(\d+)$", status, re.MULTILINE)[1])
                migrations = re.search(r"nr_migrations\s+:\s+(\d+)", (thread / "sched").read_text())
                if migrations:
                    values["migrations"] = int(migrations[1])
                runtime, wait, slices = map(int, (thread / "schedstat").read_text().split())
                values.update(runtime_ns=runtime, schedstat_wait_ns=wait, slices=slices)
                snapshot[index] = values
            send("cpu 0")
            return snapshot

        def wait_for(predicate, timeout=None, interval=0.2):
            if timeout is None:
                timeout = args.timeout
            deadline = time.monotonic() + timeout
            while time.monotonic() < deadline:
                if process.poll() is not None:
                    raise RuntimeError("QEMU exited; see qemu.log")
                text = serial.read_text(errors="replace") if serial.exists() else ""
                if args.expect_honoka_vulkan or args.native_vulkan:
                    failure = re.search(
                        r"\[ *native\.venus\] (?:(?:GPU )?codec stage=|FAIL )[^\r\n]*"
                        r"|\[ *honoka\] Vulkan (?:disabled|startup failed|tile \d+ expired|discarded late tile)[^\r\n]*"
                        r"|\[ *honoka\.venus\] (?:service|staging page=\d+) failed[^\r\n]*", text)
                    if failure:
                        raise RuntimeError(f"Vulkan failure {failure[0]}")
                if args.honoka_layers and re.search(r"\[ *honoka\.layers\] failed", text):
                    raise RuntimeError("Honoka layer setup failed")
                result = predicate(text)
                if result:
                    return result
                time.sleep(interval)
            # Firmware stalls can leave only terminal control codes on
            # serial. Record the vCPU state even if the loader never started.
            with (logs / "timeout.log").open("wb") as report:
                for query in ("info status", "info cpus", "info registers -a"):
                    try:
                        report.write(send(query))
                    except (OSError, RuntimeError) as error:
                        report.write(f"{error}, qemu return code {process.poll()}\n".encode())
                        break
            raise RuntimeError("Guest timed out; see serial.log, timeout.log and screen.png")

        # The first compositor frame can predate creation of the shell
        # window. Wait for its input queue and notification binding before
        # injecting the first scancode, even when other CPUs are logging.
        wait_for(honoka_ready)

        text = serial.read_text(errors="replace")
        if not shell_ready(text):
            if serial_record(text, "[shell] start input-init"):
                wait_for(shell_ready)
            else:
                # Old images predate the input handshake. Keep the prior
                # delay for them and check for a late shell startup.
                time.sleep(2)
                if serial_record(serial.read_text(errors="replace"), "[shell] start input-init"):
                    wait_for(shell_ready)
        if args.expect_display_transactions:
            text = serial.read_text(errors="replace")
            kind = "virtual" if args.gpu == "virtio" and not args.virtio_gpu_iommu else "framebuffer"
            if (not serial_record(text, f"[honoka] display transactions ready kind={kind}")
                    or not serial_record(text, "[honoka] initial render done")):
                # Require positive evidence from a completed frame if either
                # boot record was split by concurrent serial writers.
                wait_for(lambda log: f"display transactions presented kind={kind}" in log)
            if args.expect_virtio_msix:
                wait_for(msix_enabled)
            if args.virtio_gpu_no_msix and msix_enabled(text):
                raise RuntimeError("Unexpected VirtIO control queue interrupt mode")
            print(f"PASS {kind} display transactions (smp={args.smp})", flush=True)
        if args.expect_framebuffer:
            text = serial.read_text(errors="replace")
            # SMP serial messages can interleave inside the prefix of the
            # multi-part mapping log. The cache marker is emitted only after
            # mapping, validation and the initial framebuffer clear complete.
            initialized = serial_record_end(text, "[fb-server] unchanged-pixel cache bytes=0x")
            publication = "[fb-server] service registered: display_service"
            published = serial_record_end(text, publication)
            if (not started_once(text, "fb-server") or initialized is None or published is None
                    or serial_record(text[published:], publication)):
                raise RuntimeError("Framebuffer fallback was not started/published exactly once")
            if not serial_record(text[initialized:], publication):
                raise RuntimeError("Framebuffer service was published before initialization")
            if re.search(r"\[\s*driver-manager\] (?:Intel )?native display ready", text):
                raise RuntimeError("Native and framebuffer display backends are both active")
            print(f"PASS framebuffer fallback (smp={args.smp})", flush=True)

        if args.expect_virtio_gpu:
            text = serial.read_text(errors="replace")
            # Another CPU may print between "spawned" and the image path.
            if not started_once(text, "virtio-gpu-server"):
                raise RuntimeError("Virtio GPU was not selected exactly once")
            if re.search(r"\[\s*virtio-gpu\] native 2D scanout=", text) is None or "GPU surface ready" not in text:
                raise RuntimeError("Virtio GPU or Honoka common GPU canvas did not initialize")
            if re.search(r"spawned \./bin/fb-server pid=\d+", text):
                raise RuntimeError("A framebuffer writer competes with native virtio scanout")
            if re.search(r"\[\s*virtio-gpu\] controlq failed", text):
                raise RuntimeError("Virtio control queue failed during desktop initialization")
            print(f"PASS virtio-gpu common protocol (smp={args.smp})", flush=True)

        def type_keys(text):
            keys = {" ": "spc", "/": "slash", "-": "minus", ".": "dot", "\n": "ret",
                    "_": "shift-minus", ":": "shift-semicolon", "=": "equal", "#": "shift-3", "!": "shift-1"}
            for character in text:
                key = keys.get(character, character)
                if character.isascii() and character.isupper():
                    key = "shift-" + character.lower()
                send(f"sendkey {key} 50")
                time.sleep(args.key_interval)

        if args.expect_display_cursor:
            from venus_capture import capture
            wait_for(lambda log: "display cursor enabled" in log)
            capture(logs / "cursor.bgra", cursor=True)

            def cursor_trace():
                return re.findall(
                    r"virtio_gpu_update_cursor scanout (\d+), x (\d+), y (\d+), (update|move), res (0x[0-9a-f]+)",
                    (logs / "qemu.log").read_text(errors="replace"))

            updates = cursor_trace()
            if not updates or updates[-1][3] != "update" or updates[-1][4] == "0x0":
                raise RuntimeError(f"Missing nonzero cursor resource in QEMU trace {updates}")
            scanout, x, y, _, resource = updates[-1]
            send("mouse_move -42 17")
            wait_for(lambda _: len(cursor_trace()) > len(updates), interval=0.025)
            moves = cursor_trace()[len(updates):]
            if (any(m[0] != scanout or m[3:] != ("move", resource) for m in moves)
                    or moves[-1][1:3] == (x, y)):
                raise RuntimeError(f"Unexpected VirtIO cursor moves {moves}")
            print(f"PASS VirtIO cursor image and move {x},{y} -> {moves[-1][1]},{moves[-1][2]}", flush=True)

        def type_command(command):
            type_keys(command + "\n")

        def focus_shell():
            # Closing the foreground client intentionally clears keyboard
            # focus. Return to the shell content before typing diagnostics.
            # As in the Negoto desktop harness, keep each PS/2 displacement
            # small and let the queue drain between relative moves.
            for _ in range(30):
                send("mouse_move -100 -100")
                time.sleep(0.08)
            # Keep the pointer inside shell content and outside the
            # independently verified triangle and layer rectangles.
            for _ in range(5):
                send("mouse_move 100 40")
                time.sleep(0.1)
            send("mouse_button 1")
            time.sleep(0.15)
            send("mouse_button 0")
            time.sleep(0.5)

        def host_snapshot():
            if not args.host_resources:
                return None
            # Process-wide Linux counters include QEMU's vCPU and I/O
            # threads. utime already includes guest_time on KVM hosts.
            proc = pathlib.Path("/proc") / str(process.pid)
            fields = (proc / "stat").read_text().rsplit(") ", 1)[1].split()
            status = (proc / "status").read_text()
            def kib(name):
                value = re.search(rf"^{name}:\s+(\d+) kB$", status, re.MULTILINE)
                if value is None:
                    raise RuntimeError(f"Cannot read {name} from {proc}/status")
                return int(value[1])
            return (time.monotonic_ns(), int(fields[11]) + int(fields[12]),
                    int(fields[40]), kib("VmRSS"), kib("VmHWM"),
                    kvm_snapshot() if args.kvm_stats else {})

        def report_host(phase, before):
            if before is None:
                return
            after = host_snapshot()
            hz = os.sysconf("SC_CLK_TCK")
            elapsed = after[0] - before[0]
            cpu = (after[1] - before[1]) * 1_000_000_000 // hz
            guest_ns = (after[2] - before[2]) * 1_000_000_000 // hz
            sample = (f"QEMU phase={phase} smp={args.smp} elapsed-ns={elapsed} "
                      f"cpu-ns={cpu} cpu-percent={100 * cpu / elapsed:.2f} "
                      f"guest-ns={guest_ns} tick-hz={hz} rss-start-kib={before[3]} "
                      f"rss-end-kib={after[3]} process-peak-kib={after[4]}")
            with (logs / "host-resources.log").open("a") as report:
                print(sample, file=report)
                for index, counters in after[5].items():
                    delta = " ".join(f"{key}={value - before[5][index][key]}"
                                     for key, value in counters.items())
                    affinity = ",".join(map(str, sorted(os.sched_getaffinity(vcpus[index]))))
                    print(f"KVM phase={phase} vcpu={index} affinity={affinity} {delta}", file=report)
            print(sample, flush=True)

        def composition_counts():
            start = len(serial.read_text(errors="replace"))
            type_command("nanami-info display --profile vulkan")
            def check_compositor(text):
                return re.search(r"\[\s*honoka\.profile\] Vulkan tiles=(\d+) pixels=(\d+)\n",
                                 text[start:])
            match = wait_for(check_compositor)
            time.sleep(1)
            return int(match[1]), int(match[2])

        if args.expect_honoka_vulkan:
            # A counter query repeats the immutable registration snapshot
            # after noisy SMP boot diagnostics. Keep all identity checks.
            wait_for(lambda text: re.search(
                r"honoka\] Vulkan tiles=[1-9]\d* pixels=[1-9]\d* alpha=224 layers=[1-9]\d*\n", text))
            compositor_engine = engine(args.expect_honoka_driver)
            before_composition = composition_counts()
            driver = wait_for(lambda text: venus_identity(text, "honoka", args.expect_honoka_driver))
            print(driver[0].strip(), flush=True)
            staging = wait_for(lambda text: re.search(
                r"\[\s*honoka\] Vulkan staging pages=([1-9]\d*) bytes=([1-9]\d*)\n", text))
            if int(staging[1]) * 4096 != int(staging[2]):
                raise RuntimeError(f"Inconsistent Vulkan staging size {staging[0]}")
            time.sleep(args.honoka_idle_seconds)
        if args.intel_icd_check:
            start = len(serial.read_text(errors="replace"))
            type_command("/bin/intel-icd-check")
            def observed(text):
                run = text[start:]
                failure = re.search(r"intel\.(?:check|peer)\] (?:panic|failed)[^\n]*", run)
                if failure:
                    raise RuntimeError(failure[0])
                if not serial_record(run, "[intel.peer] PASS Venus rejected missing fill vendor=0x8086 device=0x3e91 stage=30"):
                    return None
                return re.search(r"intel\.check\] PASS rejected unchanged pixels batches=(\d+)\n", run)
            checked = wait_for(observed)
            if int(checked[1]) < 4:
                raise RuntimeError("Missing Mesa initialization or render batch")
            print(f"PASS native ANV negative test (no GPU, {checked[1]} batches, smp={args.smp})",
                  flush=True)
        programs = args.program
        if programs is None:
            if (args.nvim_pty or args.gpu_resources or args.display_bench or args.profile_composition
                    or args.honoka_layers or args.intel_icd_check or args.expect_display_cursor):
                programs = []
            elif args.nvim_editor:
                programs = ["nvim --headless -u /dev/null -i NONE -c q"]
            else:
                programs = ["linux-syscall-smoke", "glibc-true", "glibc-regression"]
        if args.nvim_pty:
            if "nanami-pty" not in programs:
                programs = ["nanami-pty", *programs]
            programs = [*programs,
                        "nvim --headless -u /dev/null -i NONE -l /tmp/nvim-pty.lua",
                        "busybox grep -x nvim-pty-ok /tmp/nvim-pty-ok"]
        for index, program in enumerate(programs):
            if index and native_client:
                focus_shell()
            # Match against the same decoded/newline-normalized text used below.
            # Byte offsets drift with CRLF or UTF-8 serial output.
            start = len(serial.read_text(errors="replace"))
            flags = "-d" if args.exit_diagnostics else ("-t -d" if args.diagnostics else "-t")
            if native_client:
                if webgpu_service:
                    flags += " -g --native-webgpu-service"
                else:
                    flags += " -g --native-webgpu" if args.native_webgpu else " -g --native-vulkan"
            elif args.graphics or output or venus_test:
                flags += " -g --fb-size 640x480"
            guest = "freebsd" if freebsd else "linux"
            if freebsd:
                flags += " -os freebsd"
            type_keys(program if direct else f"alter {flags} /alter/{guest}/bin/{program}")
            trace_engine = args.venus_service or args.freebsd_venus or webgpu_service
            application_engine = engine("intel") if trace_engine else (
                engine(args.expect_native_driver) if direct else None)
            if trace_engine:
                application_engine.start()
            host_start = host_snapshot()
            type_keys("\n")
            if args.ctrl_c_after is not None:
                wait_for(lambda text: re.search(
                    r"managed rootfs process image=" + re.escape(program.split()[0]) + r" pid=(\d+)",
                    text[start:]))
                time.sleep(args.ctrl_c_after)
                before_interrupt = serial.read_text(errors="replace")[start:]
                if re.search(r"exit pid=\d+ syscall=\d+ status=", before_interrupt):
                    raise RuntimeError("Guest exited before Ctrl-C; interruption was not exercised")
                send("sendkey ctrl-c 80")
            if args.capture_running_after is not None:
                wait_for(lambda text: re.search(
                    r"managed rootfs process image=" + re.escape(program.split()[0]) + r" pid=(\d+)",
                    text[start:]))
                time.sleep(args.capture_running_after)
                screen(logs / f'running-{index}.png')
            def guest_exit(text):
                text = text[start:]
                if trace_engine:
                    launch = re.search(r"\[ *alter\] spawn failed stage=[^\n]+", text)
                    if launch:
                        raise RuntimeError(launch[0])
                    failure = re.search(
                        r"\[ *alter\.gpu\] (?:.*error=|context failed)[^\n]*"
                        r"|\[ *virtio-gpu\] (?:controlq failed|device lacks context fence)[^\n]*"
                        r"|\[ *honoka\] display present failed[^\n]*", text)
                    if failure:
                        raise RuntimeError(f"GPU service failure {failure[0]}")
                spawned = re.search(r"managed rootfs process image=" + re.escape(program.split()[0]) + r" pid=(\d+)", text)
                if not spawned:
                    return None
                # The final name and thread group may arrive in a later
                # serial read than the exit status. Await the whole record.
                return re.search(r"exit pid=" + spawned[1] + r" syscall=\d+ status=(\d+)[^\n]*\n", text)
            if cube:
                screenshot = logs / "cube.ppm"
                previous = []
                def verify_cube(text):
                    if guest_exit(text):
                        raise RuntimeError("vkcube exited before two distinct frames reached scanout")
                    screenshot.unlink(missing_ok=True)
                    screen(screenshot)
                    capture = cube_surface(screenshot)
                    if capture is None:
                        return False
                    origin, frame = capture
                    if not previous or previous[0] != origin:
                        previous[:] = [origin, frame]
                        screenshot.replace(logs / "cube-first.ppm")
                        return False
                    # Changes must cover more than a cursor or blinking text.
                    return sum(a != b for a, b in zip(previous[1], frame)) > len(frame) // 20
                wait_for(verify_cube)
                print(f"PASS vkcube {output} motion on Honoka", flush=True)
            if args.freebsd_kms or dri3 or output == "wayland-vk" or output in ("kms", "gbm", "x11", "glx11", "atomic", "xfce"):
                screenshot = logs / "triangle.ppm"
                def verify_frame(text):
                    if guest_exit(text):
                        raise RuntimeError(f"{program} exited before a valid triangle appeared")
                    screenshot.unlink(missing_ok=True)
                    screen(screenshot)
                    cursor = "kms" if output in ("kms", "gbm", "atomic") else output
                    return has_triangle(screenshot, cursor=cursor)
                wait_for(verify_frame)
                if output in ("kms", "gbm", "atomic"):
                    print("PASS KMS cursor position, alpha and restored background", flush=True)
                if output == "x11":
                    print("PASS X11 cursor image, position and hotspot", flush=True)
                source = "FreeBSD CPU" if args.freebsd_kms else "Vulkan"
                if output == "glx11":
                    source = "Zink OpenGL"
                print(f"PASS {source} triangle on Honoka display", flush=True)
            if native_client:
                api = "WebGPU" if args.native_webgpu else "Vulkan"
                tag = "webgpu" if args.native_webgpu else "venus"
                def native_device(text):
                    run = text[start:]
                    if re.search(r"\[ *native\.venus\] FAIL", run):
                        raise RuntimeError(f"native {api} client failed")
                    if args.native_webgpu:
                        return re.search(
                            r"\[ *native\.webgpu\] PASS renderer=(\d+) frames=64 checked=4177920 render-ns=[1-9]\d*\n",
                            run)
                    if direct:
                        return re.search(
                            r"\[ *native\.venus\] PASS renderer=(\d+) version=0x[0-9a-f]+ api=0x[0-9a-f]+ "
                            r"vendor=0x[0-9a-f]+ device=0x[0-9a-f]+ type=\d+ name=[^\n]+\n", run)
                    return re.search(
                        r"\[ *native\.venus\] PASS renderer=(\d+) version=0x[0-9a-f]+ api=0x[0-9a-f]+ "
                        r"vendor=0x10005 device=0x[0-9a-f]+ type=4 name=llvmpipe[^\n]*\n", run)
                screenshot = logs / "triangle.ppm"
                def native_frame(text):
                    if application_engine and not trace_engine:
                        application_engine.observe_new()
                    if native_device(text):
                        raise RuntimeError(f"Native {api} window closed before triangle capture")
                    if not re.search(rf"\[ *native\.{tag}\] window ready", text[start:]):
                        return False
                    screenshot.unlink(missing_ok=True)
                    screen(screenshot)
                    return has_triangle(screenshot)
                wait_for(native_frame, interval=0.025 if application_engine else 0.2)
                print(f"PASS native {api} triangle on Honoka display", flush=True)
                device = wait_for(native_device)
                count = 1 if args.native_webgpu else 4
                if not re.search(rf"\[ *native\.{tag}\] Honoka image commits={count}\n",
                                 serial.read_text(errors="replace")[start:]):
                    raise RuntimeError(f"Missing {api} image release receipts")
                if args.native_webgpu:
                    run = serial.read_text(errors="replace")[start:]
                    if webgpu_service:
                        match = re.search(
                            r"\[ *native\.webgpu\] driver=venus type=integrated vendor=0x8086 device=(0x[0-9a-f]+)", run)
                        if not match or int(match[1], 16) != application_engine.device:
                            raise RuntimeError("WebGPU adapter does not match the Intel render node")
                        if not re.search(r"alter\.gpu\] Venus service bound session=\d+ capset=[1-9]\d*", run):
                            raise RuntimeError("Missing the native WebGPU service binding")
                        application_engine.require_progress("native WebGPU")
                    elif not re.search(r"\[ *native\.webgpu\] driver=llvmpipe type=CPU vendor=0x10005 ", run):
                        raise RuntimeError("Missing WebGPU software adapter identity")
                    print(device[0].strip(), flush=True)
            if args.native_vulkan:
                identity = venus_identity(serial.read_text(errors="replace")[start:], "native", args.expect_native_driver)
                if not identity:
                    raise RuntimeError("Missing native Vulkan capability report")
                if application_engine:
                    application_engine.require("native", identity)
                print(identity[0].strip(), flush=True)
                metrics = re.search(
                    r"\[ *native\.venus\] properties=64 single-ns=([1-9]\d*) batch4-ns=([1-9]\d*)\n",
                    serial.read_text(errors="replace")[start:])
                if not metrics:
                    raise RuntimeError("Missing native Venus timing samples")
                transfer = re.search(
                    r"\[ *native\.venus\] family=\d+ verified=65536 map-ns=[1-9]\d* submit-wait-ns=[1-9]\d*\n",
                    serial.read_text(errors="replace")[start:])
                if not transfer:
                    raise RuntimeError("Native Vulkan coherent transfer did not complete")
                frames = re.search(
                    r"\[ *native\.venus\] frames=64 checked=4177920 render-ns=[1-9]\d*\n",
                    serial.read_text(errors="replace")[start:])
                if not frames:
                    raise RuntimeError("Native draw, compute and readback did not complete")
                blends = re.search(
                    r"\[ *native\.venus\] blends=35 pixels=116935 blend-ns=[1-9]\d*\n",
                    serial.read_text(errors="replace")[start:])
                planes = re.search(
                    r"\[ *native\.venus\] plane-pixels=419392 copy-ns=[1-9]\d* mapped-ns=[1-9]\d*\n",
                    serial.read_text(errors="replace")[start:])
                if not planes:
                    raise RuntimeError("Missing mapped versus copied Vulkan composition")
                if not blends:
                    raise RuntimeError("Native Vulkan alpha composition did not match the reference")
                swap = re.search(
                    r"\[ *native\.venus\] images=2 presented=4 present-ns=[1-9]\d*\n",
                    serial.read_text(errors="replace")[start:])
                if not swap:
                    raise RuntimeError("Native swapchain did not present both images twice")
                print(device[0].strip(), metrics[0].strip(), transfer[0].strip(),
                      blends[0].strip(), planes[0].strip(), frames[0].strip(), swap[0].strip(), flush=True)
            if direct:
                report_host(f"program-{index}", host_start)
                # Alpha and driver-manager both report the provider. Their
                # serial writes can interleave with unrelated CPUs. Require
                # a complete executable name and exact PID in either report.
                provider = rf"(?:spawn pid={device[1]} \./bin/virtio-gpu-server |" \
                           rf"driver-manager\] spawned \./bin/virtio-gpu-server pid={device[1]}\n)"
                if not re.search(provider, serial.read_text(errors="replace")):
                    raise RuntimeError("Vulkan provider PID does not match the VirtIO GPU server")
                print(f"PASS native VirtIO Venus ({args.expect_native_driver}, smp={args.smp})", flush=True)
                continue
            exited = wait_for(guest_exit, interval=0.025 if trace_engine else 0.2)
            if trace_engine:
                application_engine.stop()
            report_host(f"program-{index}", host_start)
            if exited[1] != "0":
                if freebsd:
                    # Let the graphics session close and the shell repaint
                    # the terminal with libdrm and EGL diagnostics.
                    time.sleep(1)
                    screen(logs / "screen.png")
                raise RuntimeError(f"{program} exited with status {exited[1]}")
            if args.freebsd_venus:
                run = serial.read_text(errors="replace")[start:]
                if not re.search(r"alter\.gpu\] Venus service bound session=\d+ capset=[1-9]\d*", run):
                    raise RuntimeError("Missing the FreeBSD GPU service binding")
                application_engine.require_progress("Alter/FreeBSD")
                print(f"PASS FreeBSD Mesa Venus {args.freebsd_venus} readback (smp={args.smp})")
            if native_client:
                worker = "webgpu-worker" if args.native_webgpu else "venus-server"
                if not re.search(
                    r'exit pid=' + device[1] + r' syscall=\d+ status=0 [^\n]*tgid='
                    + device[1] + rf' image="{worker}"', exited[0]
                ):
                    raise RuntimeError("Native graphics worker identity or exit mismatch")
            if venus_test or cube or wayland or output in ("x11", "glx11") or args.webgpu_lvp:
                client = "vkcube" if cube else "gl-check" if output == "glx11" else {
                    "vulkan": "vk-check", "info": "vulkaninfo", "zink": "gl-check", "zink-pbo": "gl-check",
                    "webgpu": "webgpu-check", "sync": "sync-check", "blob": "sync-check", "multi": "vk-check", "recovery": "vk-check",
                    "timeline": "vk-check", "transfer": "vk-check", "record": "vk-check", "timestamp": "vk-check", "future": "vk-check", "external": "vk-check", "external-sync": "vk-check",
                    "external-fence": "vk-check",
                }["webgpu" if args.webgpu_lvp else venus_test or "vulkan"]
                run = serial.read_text(errors="replace")[start:]
                if args.venus_service:
                    if not re.search(r"alter\.gpu\] Venus service bound session=\d+ capset=[1-9]\d*", run):
                        raise RuntimeError("Missing the Alter GPU service binding")
                    if service_prime:
                        if not re.search(r"alter\.gpu\] Venus service bound [^\n]*sharing=true", run):
                            raise RuntimeError("Renderer did not advertise shared blobs")
                        if venus_test != "external" and "sharing=true timelines=true" not in run:
                            raise RuntimeError("Renderer did not advertise context timelines")
                        # Independently require the same host resource in two
                        # live contexts and both DETACHes before application exit.
                        live = {}
                        shared = set()
                        for op, ctx, res in re.findall(
                            r"virtio_gpu_cmd_ctx_res_(attach|detach) ctx (0x[0-9a-f]+), res (0x[0-9a-f]+)",
                            (logs / "qemu.log").read_text(errors="replace"),
                        ):
                            owners = live.setdefault(res, set())
                            if op == "attach":
                                owners.add(ctx)
                                if len(owners) >= 2:
                                    shared.add(res)
                            else:
                                owners.discard(ctx)
                        if not shared or any(live[res] for res in shared):
                            raise RuntimeError(f"Missing PRIME attach/detach pair for {shared}")
                        print(f"PASS shared VirtIO resource and release {sorted(shared)}", flush=True)
                        application_engine.require_progress("Alter/Linux PRIME", minimum=2)
                    elif venus_test not in ("info", "sync", "blob"):
                        application_engine.require_progress("Alter/Linux")
                    if not re.search(r'exit pid=(\d+) syscall=\d+ status=0 [^\n]*tgid=\1 image="nanami-gpu"', run):
                        raise RuntimeError("GPU service launcher did not exit cleanly")
                if args.diagnostics and output == "x11":
                    verify_xorg_cursor(run)
                if venus_test in ("multi", "recovery", "external", "external-sync", "external-fence"):
                    leaders = re.findall(
                        r'exit pid=(\d+) syscall=\d+ status=0 [^\n]*tgid=\1 image="vk-check"', run)
                    expected = 2 if venus_test in ("external", "external-sync", "external-fence") else 3
                    if len(set(leaders)) != expected:
                        raise RuntimeError(f"Expected successful exit of {expected} Vulkan processes")
                    if venus_test == "recovery":
                        victims = re.findall(
                            r'exit pid=(\d+) syscall=\d+ status=73 [^\n]*tgid=\1 image="vk-check"', run)
                        if len(victims) != 1 or victims[0] in leaders:
                            raise RuntimeError("Expected a distinct client to exit immediately after submit")
                # xinit can return success even if the server aborted on teardown.
                required = (client, "Xorg", "xinit") if cube or wayland or dri3 or output in ("x11", "glx11", "xfce") else (client,)
                if wayland:
                    required += ("weston",)
                if output == "xfce":
                    required += ("xfwm4", "xfce4-panel", "xfdesktop", "xfce4-session-logout",
                                 "xfce4-session", "dbus-run-session", "wait-desktop")
                for image in required:
                    if not re.search(
                        r'exit pid=(\d+) syscall=\d+ status=0 [^\n]*tgid=\1 image="' + re.escape(image) + '"', run
                    ):
                        raise RuntimeError(f"Missing successful exit of {image}")
            if args.expect_honoka_images:
                image_stream = re.search(
                    r"\[ *alter/linux\] Honoka image stream session=[1-9]\d* extent=[1-9]\d*x[1-9]\d*",
                    serial.read_text(errors="replace")[start:])
                if not image_stream:
                    raise RuntimeError("Missing registered KMS image commit")
                print(f"PASS {image_stream[0]} (smp={args.smp})", flush=True)
            print(f"PASS {program} (smp={args.smp})", flush=True)
            time.sleep(1)
        if programs and (args.profile_composition or args.expect_honoka_vulkan):
            focus_shell()
        if args.profile_composition:
            start = len(serial.read_text(errors="replace"))
            type_command("nanami-info display --profile start")
            wait_for(lambda text: re.search(r"\[\s*honoka\.profile\] start local-clock=[01]", text[start:]))
            time.sleep(1)
            host_start = host_snapshot()
            type_command("echo measured shell damage with translucent windows")
            time.sleep(1)
            report_host("composition", host_start)
            type_command("nanami-info display --profile stop")
            for stage in ("composition", "transfer + vblank"):
                metric = wait_for(lambda text: re.search(
                    r"\[\s*honoka\.profile\] stage=" + re.escape(stage) +
                    r" samples=([1-9]\d*) total-ns=([1-9]\d*) max-ns=([1-9]\d*)\n", text[start:]))
                print(f"PASS {stage} frames={metric[1]} mean-ns={int(metric[2]) // int(metric[1])} "
                      f"max-ns={metric[3]} (smp={args.smp})", flush=True)
            time.sleep(1)
        if args.expect_honoka_vulkan:
            end_tiles, end_pixels = composition_counts()
            if compositor_engine:
                compositor_engine.require("Honoka", driver, resident=True)
            tiles, pixels = end_tiles - before_composition[0], end_pixels - before_composition[1]
            if tiles <= 0 or pixels <= 0:
                raise RuntimeError("No new Vulkan tiles were displayed")
            print(f"PASS Honoka Vulkan type={driver[1]} vendor={driver[2]} "
                  f"tiles={tiles} pixels={pixels} (smp={args.smp})", flush=True)
        if reorder is not None:
            reorder.assert_reordered()
        prompt = ShellPrompt(logs, screen)
        for run_index in range(args.display_bench):
            start = len(serial.read_text(errors="replace"))
            type_command("nanami-info display --bench")
            metric = wait_for(lambda text: DISPLAY_BENCH.search(text, start))
            print(f"PASS {metric[0]} (run={run_index + 1} smp={args.smp})", flush=True)
            # The benchmark writes serial before nanami-info returns. Do
            # not let the next command's first keys reach that child.
            wait_for(prompt.ready)
        if args.gpu_resources:
            start = len(serial.read_text(errors="replace"))
            if args.expect_display_transactions:
                # Both QEMU adapters here lack a physical frame counter.
                type_command("nanami-info display --vblank")
                vblank = wait_for(lambda text: re.search(
                    r"\[ *display\.vblank\] (unsupported|first=)", text[start:]))
                if vblank[1] != "unsupported":
                    raise RuntimeError("Virtual display reported a hardware vblank")
                print(f"PASS no physical vblank on {kind} (smp={args.smp})", flush=True)
            for run_index in range(args.gpu_resource_runs):
                start = len(serial.read_text(errors="replace"))
                peers = args.gpu_channel_peers
                type_keys("nanami-info display --resources" + (f" {peers}" if peers > 1 else ""))
                before = host_snapshot()
                type_keys("\n")
                metric = wait_for(lambda text: re.search(
                    r"\[\s*gpu\.resources\] PASS samples=\d+ local-clock=(?:true|false) mean-ns=\[(?:\d+, ){5}\d+\]",
                    text[start:]))
                peer_record = re.compile(
                    r"\[\s*gpu\.channel\] (?:PASS pid=(\d+) peer=(\d+) samples=64 batch=64 "
                    r"roundtrip-ns=\[([1-9]\d*), ([1-9]\d*)\]|[^\n]*failed[^\n]*)")
                def check_peers(text):
                    records = list(peer_record.finditer(text[start:]))
                    for record in records:
                        if not record[1] or record[1] == record[2]:
                            raise RuntimeError(f"Native GPU channel failed {record[0]}")
                    return records if len(records) >= peers else None

                channels = wait_for(check_peers)
                if (len({c[1] for c in channels}) != 1
                        or len({c[2] for c in channels}) != peers):
                    raise RuntimeError("Expected one sender and distinct peer process IDs")
                report_host(f"resources-{run_index}", before)
                boot = serial.read_text(errors="replace")
                slots = dict(re.findall(r"spawn pid=(\d+) [^\n]*? cpu=(\d+) ", boot[start:]))
                placement = args.expect_channel_placement
                groups = {"same": [], "split": []}
                if peers > 1:
                    print(f"PASS native resource checks (smp={args.smp}) {metric[0]}", flush=True)
                for channel in channels:
                    cpus = [slots.get(pid, "?") for pid in channel.group(1, 2)]
                    if placement and "?" in cpus:
                        raise RuntimeError(f"Missing peer spawn placement for {channel[0]}")
                    if "?" not in cpus:
                        key = "same" if cpus[0] == cpus[1] else "split"
                        groups[key].append(tuple(map(int, channel.group(3, 4))))
                    if peers == 1:
                        print(f"PASS native resource checks (smp={args.smp}) {metric[0]} {channel[0]} "
                              f"spawn-cpus={','.join(cpus)}", flush=True)
                if placement == "bsp":
                    diagnostic = f"all-processes-core=0 kernel-cores={args.smp} kernel-smp-unchanged=true"
                    if (diagnostic not in boot or
                            set(re.findall(r"spawn pid=\d+ [^\n]*? cpu=(\d+) ", boot)) != {"0"}):
                        raise RuntimeError("Expected the BSP-only diagnostic image")
                elif placement == "mixed":
                    if not all(groups.values()):
                        raise RuntimeError("Need same-CPU and cross-CPU samples from this sender")
                elif placement and len(groups[placement]) != peers:
                    raise RuntimeError(f"Expected all {placement} channel peers")
                if peers > 1:
                    for key, values in groups.items():
                        if values:
                            times = [statistics.median(column) for column in zip(*values)]
                            print(f"Channel {key} peers={len(values)} median-ns={times}", flush=True)
                time.sleep(1)
        if args.honoka_layers:
            scenes = [expected_layers(updated) for updated in (False, True)]
            start = len(serial.read_text(errors="replace"))
            type_command("nanami-info display --layers")
            for phase, rows in zip(("initial", "updated"), scenes):
                wait_for(lambda text: re.search(r"\[ *honoka\.layers\] " + phase, text[start:]))
                capture = logs / f"layers-{phase}.ppm"
                deadline = time.monotonic() + 1.4
                while time.monotonic() < deadline:
                    capture.unlink(missing_ok=True)
                    screen(capture)
                    if layers_match(capture, rows):
                        break
                    time.sleep(0.06)
                else:
                    raise RuntimeError(f"Honoka {phase} composition mismatch, see {capture}")
            wait_for(lambda text: re.search(r"\[ *honoka\.layers\] closed", text[start:]))
            if args.expect_honoka_vulkan:
                data = serial.read_text(errors="replace")[start:]
                if not re.search(r"\[ *honoka\] Vulkan fused layers=4 pixels=[1-9]\d*", data):
                    raise RuntimeError("No four-layer Vulkan tile completed")
            print(f"PASS Honoka 5 windows, 43008 pixels, partial damage (smp={args.smp})", flush=True)
        if args.native_info:
            for label, command in [("pci", "pci-info"), ("pci-numeric", "pci-info -n"),
                                   ("pci-verbose", "pci-info -nn -v"), ("network", "net-info"),
                                   ("gpu", "nanami-info display --gpu")]:
                type_command("clear")
                type_command(command)
                time.sleep(2)
                screen(logs / f'native-{label}.png')
            print("Captured native info commands; inspect native-*.png", flush=True)
        if args.nvim_editor:
            start = len(serial.read_text(errors="replace"))
            flags = "-t -d " if args.diagnostics else ""
            type_command(f"alter {flags}/alter/linux/bin/nvim -u /dev/null -i NONE --noplugin /tmp/nvim-editor.txt")
            wait_for(lambda text: re.search(r"managed rootfs process image=nvim pid=(\d+)", text[start:]))
            # Keep strace out of the alternate screen; it is itself terminal output.
            time.sleep(7)
            screen(logs / 'nvim-started.png')
            type_keys("invim-compat-ok")
            send("sendkey esc 50")
            time.sleep(0.5)
            screen(logs / 'nvim-edited.png')
            if args.nvim_pty:
                type_keys(":w\n")
                type_keys(":terminal /bin/busybox sh -i\n")
                time.sleep(3)
                send("sendkey i 50")
                type_keys("echo ui-pty-visible\n")
                time.sleep(1)
                screen(logs / 'nvim-pty-visible.png')
                type_keys("exit\n")
                time.sleep(2)
                send("sendkey ctrl-backslash 50")
                send("sendkey ctrl-n 50")
                type_keys(":bdelete!\n")
                time.sleep(1)
            if args.nvim_colors:
                for label, commands, color in [
                    ("rgb", ["hi Normal guifg=#12ab34 guibg=#253647"], bytes((37, 54, 71))),
                    ("indexed", ["set notermguicolors", "hi Normal ctermfg=196 ctermbg=22"], bytes((0, 95, 0))),
                ]:
                    for command in commands:
                        type_keys(":" + command + "\n")
                    time.sleep(1)
                    screenshot = logs / f"nvim-{label}.ppm"
                    screen(screenshot)
                    verify_ppm_color(screenshot, color)
                print(f"PASS Neovim automatic RGB and indexed-color rendering (smp={args.smp})", flush=True)
            type_keys(":wq\n")
            time.sleep(2)
            screen(logs / 'nvim-after-quit.png')
            start = len(serial.read_text(errors="replace"))
            type_command("alter -t /alter/linux/bin/busybox grep -x nvim-compat-ok /tmp/nvim-editor.txt")

            def verified_file(text):
                text = text[start:]
                spawned = re.search(r"managed rootfs process image=busybox pid=(\d+)", text)
                if not spawned:
                    return None
                # The final name and thread group may arrive in a later
                # serial read than the exit status. Await the whole record.
                return re.search(r"exit pid=" + spawned[1] + r" syscall=\d+ status=(\d+)[^\n]*\n", text)

            verified = wait_for(verified_file)
            if verified[1] != "0":
                raise RuntimeError("Neovim edit/save/quit verification failed")
            mode = "serial-traced" if args.diagnostics else "untraced"
            print(f"PASS {mode} Neovim edit/save/quit and independent readback (smp={args.smp})", flush=True)
        if args.visual_program:
            start = len(serial.read_text(errors="replace"))
            type_command(f"alter /alter/linux/bin/{args.visual_program}")
            wait_for(lambda text: re.search(
                r"managed rootfs process image=" + re.escape(args.visual_program.split()[0]) + r" pid=(\d+)",
                text[start:]))
            # Syscall traces share the application's terminal and disrupt curses
            # rendering. Capture the real untraced screen separately; exit-code
            # verification remains in the checked --program runs above.
            for frame in range(2):
                time.sleep(1)
                screen(logs / f'visual-{frame}.png')
            print(f"Captured untraced {args.visual_program}; inspect visual-*.png", flush=True)
        if args.ui_stress:
            type_command("clear")
            # Repeated help output exceeds the shell's 128-row capacity.
            for _ in range(18):
                type_command("help")
            type_command("echo scroll-bottom-marker")
            # The current shell recognizes unextended navigation scancodes.
            # Keypad keys exercise those paths; PS/2 extended-key handling is
            # a pre-existing, separate limitation.
            send("sendkey kp_9 50")
            time.sleep(1)
            screen(logs / 'scroll-up.png')
            send("sendkey kp_3 50")
            time.sleep(1)
            screen(logs / 'scroll-bottom.png')
            type_command("clear")
            type_command("echo ring-cache-ok")
            send("sendkey kp_8 50")
            time.sleep(0.5)
            send("sendkey ret 50")
            send("mouse_move -120 -80")
            time.sleep(1)
            print(f"UI stress finished; inspect scroll-up.png, scroll-bottom.png, screen.png (smp={args.smp})", flush=True)
        screen(logs / 'screen.png')
        if args.expect_display_transactions:
            text = serial.read_text(errors="replace")
            if "display present failed" in text or "controlq failed" in text:
                raise RuntimeError("Display commit failed during guest activity")
    finally:
        if application_engine:
            application_engine.stop()
        if monitor is not None:
            if args.virtio_venus and not (logs / 'screen.png').exists():
                try:
                    from venus_capture import capture
                    capture(logs / 'screen.png')
                except (OSError, RuntimeError):
                    pass  # Preserve the original boot or rendering error.
            try:
                if not args.virtio_venus:
                    monitor.write(f"screendump {logs / 'screen.png'} -f png\n".encode())
                monitor.write(b"quit\n")
                monitor.flush()
            except OSError:
                pass
            try:
                monitor.close()
            except BrokenPipeError:
                pass
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
        if reorder is not None:
            reorder.close(logs / "network-reorder.json")
