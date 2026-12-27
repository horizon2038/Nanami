"""Exercise the unmodified Debian profiles over the emulated USB keyboard."""
import re
import time

from graphics_pixels import has_triangle, read_ppm
from venus_capture import capture


def check_gpu_exits(serial, expect_no_local=False, final=False):
    """Allow only the designated Vulkan negative control from engine.h."""
    errors = re.findall(
        r'alter/linux\] exit pid=\d+ syscall=\d+ status=([1-9]\d*) [^\n]*image="(vk|gl)-check"',
        serial,
    )
    expected = [("79", "vk")] if expect_no_local else []
    if (errors or final) and errors != expected:
        raise RuntimeError(f"Unexpected GPU test exits {errors}, expected {expected}")


def app_pixels(name, before, current):
    """Find the new gears or cube texture anywhere on the sampled desktop."""
    if len(current) != len(before):
        raise RuntimeError("Scanout size changed during the application test")
    if name not in ("glxgears", "vkcube"):
        raise ValueError(name)
    colors = [0, 0, 0]
    texture = set()
    for pos, (old, rgb) in enumerate(zip(before, current)):
        if old == rgb:
            continue
        r, g, b = rgb
        if name == "glxgears":
            # Require all three gears. Ignore white text, the clock and
            # subtle highlights on window borders.
            if max(rgb) > 80 and max(rgb) * 3 > sum(rgb) * 2:
                colors[rgb.index(max(rgb))] += 1
                texture.add(pos)
        elif r * 2 < g <= b < 128 and g > 24:
            # Trixie's vkcube shows dark cyan faces on a grey background.
            texture.add(pos)
    if name == "glxgears" and min(colors) < 8:
        return set()
    return texture if len(texture) >= 32 else set()


class Animation:
    """Match motion to increasing render time on a single new client."""
    def __init__(self, name, before, existing):
        self.name = name
        self.before = before
        self.existing = existing
        self.samples = {}
        self.verified = None

    def observe(self, frame, clients):
        pixels = app_pixels(self.name, self.before, frame)
        if self.verified is not None:
            return not pixels and self.verified not in clients
        if not pixels:
            return False
        for key, now in clients.items():
            if key in self.existing:
                continue
            count, first, last, old = self.samples.setdefault(key, (1, now, now, pixels))
            if now <= last or len(pixels ^ old) < 8:
                continue
            self.samples[key] = (count + 1, first, now, pixels)
            if count + 1 == 3:
                self.verified = key
                print(f"PASS Xfce {self.name} motion pid={key[0]} drm-client={key[1]} "
                      f"render-ns={now - first}", flush=True)
                break
        return False


class Desktop:
    def __init__(self, logs):
        self.logs = logs
        self.frame = logs / "desktop.ppm"
        self.native = self.sample()
        self.last = self.native
        self.since = time.monotonic()

    def sample(self):
        # Small, regularly spaced RGB samples for input timing only. The
        # actual pixel assertion below examines the full display.
        capture(self.frame)
        _, _, rgb = read_ppm(self.frame)
        return tuple(rgb[i:i + 3] for i in range(0, len(rgb) - 2, 3 * 103))

    @staticmethod
    def difference(a, b):
        if len(a) != len(b):
            raise RuntimeError("Scanout size changed during the desktop test")
        return sum(x != y for x, y in zip(a, b)) / len(a)

    def settled(self, _):
        current = self.sample()
        if self.difference(current, self.last) > .01:
            self.since = time.monotonic()
            self.last = current
        return self.difference(current, self.native) > .2 and time.monotonic() - self.since >= 2

    def start(self, enter, wait_for, send, *, gpu=True):
        profile = "debian-desktop-gpu" if gpu else "debian-desktop"
        enter(f"negoto run -b /alter/linux/{profile} --resolution 1280x720 x")
        wait_for(lambda text: "Honoka image stream session=" in text and "extent=1280x720" in text)
        # The blank X root can remain entirely still while Xfce loads.
        # Wait for the richer palette of the stock desktop background.
        palette = len(set(self.native))
        wait_for(lambda text: self.settled(text) and len(set(self.last)) > palette)
        # Use Xfce's default terminal shortcut. A newly opened terminal
        # changes a large part of the wallpaper. Recheck after it settles.
        desktop = self.last
        capture(self.logs / "xfce.png")
        send("sendkey ctrl-alt-t 60")
        wait_for(lambda text: self.settled(text) and self.difference(self.last, desktop) > .05)
        capture(self.logs / "xfce-terminal.png")

    def apps(self, enter, wait_for, engine):
        # These are stock Debian binaries. Do not alter their environment,
        # window geometry, the X server or the driver's loader selection.
        for name, command in (
            ("glxgears", "timeout 16 glxgears"),
            ("vkcube", "test $? -eq 124 && vkcube --c 180"),
        ):
            animation = Animation(name, self.sample(), engine.clients())
            enter(command, interval=0.19)

            def observe(_):
                previous = animation.verified
                finished = animation.observe(self.sample(), engine.clients())
                if previous is None and animation.verified is not None:
                    self.frame.replace(self.logs / f"xfce-{name}.ppm")
                return finished

            wait_for(observe)

    def check(self, wait_for, engine, click_at, *, glx=False):
        labels = ("Vulkan", "Zink", "GLX") if glx else ("Vulkan", "Zink")
        verified = set()
        missing = []
        previous_visible = False
        started = {}

        def observe(_):
            nonlocal previous_visible
            count = engine.active_clients()
            current = self.sample()
            if 1 <= count <= len(labels) and count not in verified:
                visible = has_triangle(self.frame)
                label = labels[count - 1]
                before = started.setdefault(count, time.monotonic())
                sample = self.logs / f"xfce-{label}.png"
                if time.monotonic() - before > 3 and not sample.exists():
                    capture(sample)
                # Each program closes its window before the next starts.
                # Require a disappearance before accepting a new triangle.
                if visible and not previous_visible:
                    verified.add(count)
                    self.frame.replace(self.logs / f"xfce-{label}.ppm")
                    print(f"PASS Xfce {label} triangle on Honoka scanout", flush=True)
                previous_visible = visible
            elif previous_visible:
                previous_visible = has_triangle(self.frame)
            return count >= len(labels) and self.difference(current, self.native) < .1

        wait_for(observe)
        for index, label in enumerate(labels, 1):
            if index not in verified:
                missing.append(label)
        if missing:
            raise RuntimeError(f"No verified Xfce triangle on scanout for {', '.join(missing)}")
        # Closing the desktop leaves no window focused. Explicitly
        # select the original Nanami terminal before the native probe.
        click_at(160, 95)
