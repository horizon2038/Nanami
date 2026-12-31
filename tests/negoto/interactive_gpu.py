"""Exercise the unmodified Debian profiles over the emulated USB keyboard."""
import re
import time

from graphics_pixels import has_triangle, read_ppm
from venus_capture import capture


def check_gpu_exits(serial, expect_no_local=False):
    """Cross-check optional exit diagnostics against the guest-side status test."""
    errors = re.findall(
        r'alter/linux\] exit pid=\d+ syscall=\d+ status=([1-9]\d*) [^\n]*image="(vk|gl)-check"',
        serial,
    )
    expected = [("79", "vk")] if expect_no_local else []
    if errors and errors != expected:
        raise RuntimeError(f"Unexpected GPU test exits {errors}, expected {expected}")


def check_user(command):
    """Guard the existing guest-side exit test against a root fallback."""
    return ("id -u | grep -qx 1000 && id -g | grep -qx 1000 && "
            "test -w /home/nanami && test -w /run/user/1000 && "
            "sudo -kn id -u | grep -qx 0 && id -u | grep -qx 1000 && " + command)


def run_framebuffer(enter, wait_for, desktop, *, apps, pixels, user=False, audio=None):
    """Only leave the shell if every selected display-only check passed."""
    command = "test ! -c /dev/dri/renderD128 && dpkg --print-architecture && "
    if user:
        command = check_user(command)
    if apps:
        desktop.software_apps(enter, wait_for)
        command = "test $? -eq 0 && " + command
    if pixels:
        # Run the default applications before explicitly choosing Zink.
        # The lvp checks verify the CPU backend without overriding the ICD.
        zink = "LIBGL_ALWAYS_SOFTWARE=1 MESA_LOADER_DRIVER_OVERRIDE=zink GALLIUM_DRIVER=zink"
        if desktop:
            for label, line in (
                ("Vulkan", command + "NANAMI_CHECK_X11=1 vk-check lvp x11"),
                ("EGL", f"test $? -eq 0 && export NANAMI_CHECK_X11=1 LIBGL_KOPPER_DRI2=true {zink} "
                        "&& gl-check lvp x11"),
                ("GLX", "test $? -eq 0 && gl-check lvp glx"),
            ):
                enter(line, interval=0.19)
                desktop.software_window(wait_for, label)
            command = "test $? -eq 0 && "
        else:
            command += f"vk-check lvp && {zink} gl-check lvp && "
    if audio:
        from audio_playback import guest_commands
        for check in guest_commands(audio):
            enter(command + check, interval=0.15)
            command = "test $? -eq 0 && "
    enter(command + ("xfce4-session-logout --logout" if desktop else "exit"), interval=0.19)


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

    def start(self, enter, wait_for, send, suffix, *, snapshot=None):
        samples = {}

        def mark(stage):
            if snapshot is not None:
                samples[stage] = snapshot()

        enter(f"negoto run -b /alter/linux/debian-desktop{suffix} --resolution 1280x720 x")
        mark("command")
        wait_for(lambda text: "Honoka image stream session=" in text and "extent=1280x720" in text)
        mark("stream")
        # The blank X root can remain entirely still while Xfce loads.
        # Wait for the richer palette of the stock desktop background.
        palette = len(set(self.native))
        wait_for(lambda text: self.settled(text) and len(set(self.last)) > palette)
        mark("desktop")
        # Use Xfce's default terminal shortcut. A newly opened terminal
        # changes a large part of the wallpaper. Recheck after it settles.
        desktop = self.last
        capture(self.logs / "xfce.png")
        mark("shortcut")
        send("sendkey ctrl-alt-t 60")
        wait_for(lambda text: self.settled(text) and self.difference(self.last, desktop) > .05)
        mark("terminal")
        capture(self.logs / "xfce-terminal.png")
        return samples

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

    def software_apps(self, enter, wait_for):
        # Check Mesa's default choices in the terminal. Bash pipefail
        # preserves failures of the program feeding each renderer check.
        for name, command in (
            ("glxgears", "set -o pipefail && glxinfo -B | grep -i 'OpenGL renderer string: llvmpipe' "
                         "&& timeout 16 glxgears"),
            ("vkcube", "test $? -eq 124 && vkcube --c 180 2>&1 | grep -i 'Selected GPU .*llvmpipe.*cpu'"),
        ):
            before = self.sample()
            samples = []
            enter(command, interval=0.19)

            def observe(_):
                pixels = app_pixels(name, before, self.sample())
                if len(samples) == 3:
                    return not pixels
                if pixels and all(len(old ^ pixels) >= 8 for old in samples):
                    samples.append(pixels)
                    if len(samples) == 3:
                        self.frame.replace(self.logs / f"xfce-{name}.ppm")
                        print(f"PASS Xfce {name} motion on software display", flush=True)
                return False

            wait_for(observe)

    def software_window(self, wait_for, label):
        # There is no render node to count clients on. Run one program
        # at a time and require its triangle to leave the display.
        def visible(_):
            capture(self.frame)
            return has_triangle(self.frame)

        wait_for(visible)
        self.frame.replace(self.logs / f"xfce-{label}.ppm")
        wait_for(lambda text: not visible(text))
        print(f"PASS Xfce software {label} triangle on Honoka scanout", flush=True)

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
