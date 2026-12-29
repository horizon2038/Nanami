"""Require actual Linux i915 execution in QEMU's Venus renderer children."""
import os
import pathlib
import re
import stat
import threading


def venus_identity(text, service, expected):
    # The opening bracket and tag padding can interleave with another
    # CPU's console line. Require the full service name and every field.
    match = re.search(
        rf"(?<![.\w]){service}\.venus\] Vulkan type=(\d+) vendor=(0x[\da-f]+) "
        r"device=(0x[\da-f]+) driver=(\d+) revision=(0x[\da-f]+) api=(0x[\da-f]+) "
        r"features=(0x[\da-f]+) queried=(0x[\da-f]+) uuid=([\da-f]{32}) driver-uuid=([\da-f]{32})\n",
        text)
    if not match:
        return None
    kind, vendor, device, driver, _, api, features, queried = (
        int(field, 0) for field in match.groups()[:8])
    if (api < 0x402000 or queried & 0xf != 0xf or features & ~queried
            or not features & 8 or not int(match[9], 16) or not int(match[10], 16)):
        raise RuntimeError(f"Inconsistent Vulkan device report from {service}: {match[0]}")
    if expected == "lavapipe" and (kind, vendor, driver) != (4, 0x10005, 13):
        raise RuntimeError(f"Expected Mesa Lavapipe from {service}: {match[0]}")
    if expected == "intel" and (kind not in (1, 2) or vendor != 0x8086 or not device or driver != 6):
        raise RuntimeError(f"Expected Mesa Intel Vulkan from {service}: {match[0]}")
    return match


def descendants(process):
    tasks = process / "task"
    try:
        tids = os.listdir(tasks)
    except (FileNotFoundError, ProcessLookupError):
        return
    for tid in tids:
        try:
            with open(f"{tasks}/{tid}/children", "rb") as children:
                pids = children.read().split()
        except (FileNotFoundError, ProcessLookupError):
            continue
        for pid in pids:
            child = process.parent / pid.decode("ascii")
            yield child
            yield from descendants(child)


def _read_render_ns(proc, number, pci):
    # Avoid opening fdinfo for every file, pipe and socket in the renderer.
    # When fd metadata isn't accessible, rely on the fdinfo fields alone.
    try:
        if not stat.S_ISCHR(os.stat(f"{proc}/fd/{number}").st_mode):
            return None
    except OSError:
        pass
    with open(f"{proc}/fdinfo/{number}", "rb") as fd:
        data = fd.read()
    if b"drm-driver:" in data:
        return render_ns(data.decode(errors="replace"), pci)
    return None


def render_ns(data, pci):
    fields = dict(re.findall(r"^(drm-[\w-]+):\s*([^\n]+)$", data, re.MULTILINE))
    if fields.get("drm-driver") != "i915" or fields.get("drm-pdev") != pci:
        return None
    engine = re.fullmatch(r"(\d+) ns", fields.get("drm-engine-render", ""))
    if not engine or "drm-client-id" not in fields:
        return None
    return int(fields["drm-client-id"]), int(engine[1])


class IntelEngine:
    def __init__(self, node, pid):
        device = (pathlib.Path("/sys/class/drm") / node.resolve().name / "device").resolve(strict=True)
        self.pci = device.name
        self.qemu = pathlib.Path("/proc") / str(pid)
        self.device = int((device / "device").read_text(), 0)
        if int((device / "vendor").read_text(), 0) != 0x8086:
            raise RuntimeError(f"Expected an Intel render node, got {device}")
        # Exclude QEMU's own EGL context and any existing Vulkan contexts
        # when measuring the lifetime of a new application.
        self.baseline = self.clients()
        self.first = {}
        self.peak = {}
        self._stop = threading.Event()
        self._worker = None
        self._error = None

    def start(self):
        """Sample independently of keyboard, display and serial waits."""
        def sample():
            try:
                while not self._stop.wait(0.025):
                    self.observe_new()
            except Exception as error:
                self._error = error
        self._worker = threading.Thread(target=sample, daemon=True)
        self._worker.start()

    def stop(self):
        self._stop.set()
        if self._worker is not None:
            self._worker.join()
            self._worker = None

    def clients(self):
        sample = {}
        for proc in descendants(self.qemu):
            try:
                if b"libvulkan_intel.so" not in (proc / "maps").read_bytes():
                    continue
                for number in os.listdir(proc / "fdinfo"):
                    try:
                        reading = _read_render_ns(proc, number, self.pci)
                    except (FileNotFoundError, ProcessLookupError):
                        continue
                    if reading:
                        client, ns = reading
                        sample[int(proc.name), client] = ns
            except (FileNotFoundError, ProcessLookupError):
                continue
        return sample

    def observe_new(self):
        for key, ns in self.clients().items():
            if key not in self.baseline:
                self.first.setdefault(key, ns)
                # i915 may drop accounting for a destroyed GPU context
                # before the rendering process closes its DRM fd. Require
                # an observed increase during the same client's lifetime.
                self.peak[key] = max(ns, self.peak.get(key, 0))

    def require(self, label, identity, *, resident=False):
        if int(identity[3], 0) != self.device:
            raise RuntimeError(f"{label} GPU differs from the selected render node")
        self.require_progress(label, resident=resident)

    def active_clients(self):
        """Count sampled clients with render work, without stopping the sampler."""
        if self._error:
            raise RuntimeError("Intel engine sampling failed") from self._error
        return sum(peak > self.first[key] for key, peak in self.peak.copy().items())

    def require_progress(self, label, *, resident=False, minimum=1):
        self.stop()
        if self._error:
            raise RuntimeError("Intel engine sampling failed") from self._error
        if resident:
            start, end = self.baseline, self.clients()
        else:
            start, end = self.first, self.peak
        active = [(key, end[key] - ns) for key, ns in start.items() if end.get(key, 0) > ns]
        if len(active) < minimum:
            raise RuntimeError(f"Insufficient independent i915 render progress for {label} on {self.pci} "
                               f"({start} -> {end})")
        for (pid, client), delta in active:
            print(f"PASS {label} ANV pid={pid} pci={self.pci} drm-client={client} "
                  f"render-ns={delta}", flush=True)
