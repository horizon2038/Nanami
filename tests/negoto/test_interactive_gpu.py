"""Shell input handoff on a moving, scrolling terminal."""
from pathlib import Path
import sys
import unittest
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "alter-linux"))
from interactive_gpu import Animation, Desktop, app_pixels, check_gpu_exits, run_framebuffer
from shell_prompt import ShellPrompt


class GraphicsExitTests(unittest.TestCase):
    def test_only_the_selected_control_can_lack_local_gpu_time(self):
        expected = '[alter/linux] exit pid=20 syscall=231 status=79 tgid=20 image="vk-check"\n'
        check_gpu_exits("", True)
        check_gpu_exits(expected, True)
        with self.assertRaises(RuntimeError):
            check_gpu_exits(expected)
        for serial in (expected + expected, expected.replace("vk-", "gl-"),
                       expected.replace("79", "1"), expected + expected.replace("79", "2")):
            with self.assertRaises(RuntimeError):
                check_gpu_exits(serial, True)


class ApplicationTests(unittest.TestCase):
    empty = (bytes(3),) * 128

    def gears(self, offset):
        colors = (b"\xc0\x20\x10", b"\x10\xc0\x20", b"\x20\x10\xc0")
        return self.empty[:offset] + colors * 16 + self.empty[offset + 48:]

    def test_palette_and_window_position(self):
        self.assertTrue(app_pixels("glxgears", self.empty, self.gears(29)))
        self.assertFalse(app_pixels("glxgears", self.gears(29), self.gears(29)))
        teal = (b"\x00\x30\x38",) * len(self.empty)
        self.assertFalse(app_pixels("glxgears", self.empty, teal))
        self.assertTrue(app_pixels("vkcube", self.empty, teal))
        self.assertFalse(app_pixels("vkcube", self.empty, self.gears(0)))
        with self.assertRaises(RuntimeError):
            app_pixels("vkcube", self.empty, teal[1:])

    def test_moving_frames_need_the_same_new_client_and_a_clean_exit(self):
        resident, first, second = (1, 2), (2, 3), (3, 4)
        app = Animation("glxgears", self.empty, {resident: 1})
        for offset in (0, 10, 20):
            self.assertFalse(app.observe(self.gears(offset), {resident: offset + 1, first: 4}))
        self.assertFalse(app.observe(self.gears(0), {first: 12}))
        self.assertFalse(app.observe(self.gears(10), {first: 13}))
        self.assertFalse(app.observe(self.gears(20), {second: 14}))
        self.assertIsNone(app.verified)
        with patch("builtins.print"):
            self.assertFalse(app.observe(self.gears(20), {first: 15}))
        self.assertEqual(app.verified, first)
        self.assertFalse(app.observe(self.empty, {first: 16}))
        self.assertFalse(app.observe(self.gears(30), {}))
        self.assertTrue(app.observe(self.empty, {}))

    def test_software_motion_requires_three_different_frames_then_disappearance(self):
        desktop = Desktop.__new__(Desktop)
        desktop.logs = Path(".")
        desktop.frame = Mock()
        cube = b"\x00\x30\x38"
        frames = iter([
            [self.gears(offset) for offset in (0, 20, 40)],
            [(cube,) * n + self.empty[n:] for n in (40, 52, 64)],
        ])
        desktop.sample = Mock(return_value=self.empty)
        enter = Mock()

        def observe(check):
            first, second, third = next(frames)
            saved = desktop.frame.replace.call_count
            for frame in (self.empty, first, first, second, first, self.empty):
                desktop.sample.return_value = frame
                self.assertFalse(check(""))
                self.assertEqual(desktop.frame.replace.call_count, saved)
            desktop.sample.return_value = third
            self.assertFalse(check(""))
            self.assertFalse(check(""))
            self.assertEqual(desktop.frame.replace.call_count, saved + 1)
            desktop.sample.return_value = self.empty
            self.assertTrue(check(""))

        with patch("builtins.print"):
            desktop.software_apps(enter, observe)
        self.assertEqual([args[0][0].name for args in desktop.frame.replace.call_args_list],
                         ["xfce-glxgears.ppm", "xfce-vkcube.ppm"])
        self.assertEqual(len(enter.call_args_list), 2)
        for call in enter.call_args_list:
            self.assertIn("llvmpipe", call.args[0])


class WindowSequenceTests(unittest.TestCase):
    def test_audio_requires_the_user_profile_and_every_command_to_succeed(self):
        enter = Mock()
        run_framebuffer(enter, None, None, apps=False, pixels=False, user=True, audio="playback")
        commands = [call.args[0] for call in enter.call_args_list]
        self.assertTrue(commands[0].startswith("id -u | grep -qx 1000"))
        self.assertIn("aplay -l", commands[0])
        self.assertEqual(commands[-1], "test $? -eq 0 && exit")
        self.assertTrue(all(c.startswith("test $? -eq 0 && seq ") for c in commands[1:-2]))
        self.assertTrue(commands[-2].startswith("test $? -eq 0 && head "))

    def test_user_profile_requires_both_ids_and_writable_private_directories(self):
        for desktop in (None, Mock()):
            enter = Mock()
            run_framebuffer(enter, None, desktop, apps=False, pixels=False, user=True)
            line = enter.call_args.args[0]
            self.assertTrue(line.startswith("id -u | grep -qx 1000 && id -g | grep -qx 1000 && "))
            self.assertIn("test -w /home/nanami && test -w /run/user/1000 && ", line)
            self.assertIn("sudo -kn id -u | grep -qx 0 && id -u | grep -qx 1000 && ", line)
            self.assertTrue(line.endswith("&& xfce4-session-logout --logout" if desktop else "&& exit"))

    def test_default_apps_run_before_zink_and_each_exit_gates_the_next_step(self):
        desktop = Mock(spec=Desktop)
        enter = Mock()
        desktop.software_apps.side_effect = lambda *_: enter.assert_not_called()
        run_framebuffer(enter, None, desktop, apps=True, pixels=True)
        desktop.software_apps.assert_called_once()
        self.assertEqual([call.args[1] for call in desktop.software_window.call_args_list],
                         ["Vulkan", "EGL", "GLX"])
        vulkan, egl, glx, logout = [call.args[0] for call in enter.call_args_list]
        for line in (vulkan, egl, glx, logout):
            self.assertTrue(line.startswith("test $? -eq 0 && "))
        self.assertIn("test ! -c /dev/dri/renderD128", vulkan)
        self.assertIn("NANAMI_CHECK_X11=1 vk-check lvp x11", vulkan)
        self.assertIn("export NANAMI_CHECK_X11=1", egl)
        self.assertIn("GALLIUM_DRIVER=zink", egl)
        self.assertTrue(egl.endswith("gl-check lvp x11"))
        self.assertTrue(glx.endswith("gl-check lvp glx"))
        self.assertTrue(logout.endswith("xfce4-session-logout --logout"))

    def test_cpu_window_must_appear_and_disappear(self):
        desktop = Desktop.__new__(Desktop)
        desktop.logs = Path(".")
        desktop.frame = Mock()

        def wait_for(predicate):
            for _ in range(2):
                if predicate(""):
                    return
            raise TimeoutError

        with patch("interactive_gpu.capture"), patch("builtins.print"):
            for frames in ([False, False], [True, True, True]):
                with patch("interactive_gpu.has_triangle", side_effect=frames):
                    with self.assertRaises(TimeoutError):
                        desktop.software_window(wait_for, "GLX")
            desktop.frame.reset_mock()
            with patch("interactive_gpu.has_triangle", side_effect=[False, True, True, False]):
                desktop.software_window(wait_for, "GLX")
            desktop.frame.replace.assert_called_once_with(Path("xfce-GLX.ppm"))

    def test_startup_samples_exclude_typing_and_the_desktop_screenshot(self):
        desktop = Desktop.__new__(Desktop)
        desktop.logs = Path(".")
        desktop.native = desktop.last = (0,)
        events = []

        def sample():
            return events[-1]

        def phase(name):
            return lambda *args: events.append(name)

        with patch("interactive_gpu.capture", phase("capture")):
            samples = desktop.start(phase("typed"), phase("observed"), phase("shortcut"), "", snapshot=sample)
        self.assertEqual(list(samples), ["command", "stream", "desktop", "shortcut", "terminal"])
        self.assertEqual(list(samples.values()), ["typed", "observed", "observed", "capture", "observed"])
        self.assertEqual(events, ["typed", "observed", "observed", "capture", "shortcut", "observed", "capture"])

    def observe(self, frames, *, glx):
        # A new render client can appear before the previous window
        # vanishes from scanout. Only a new presentation counts.
        desktop = Desktop.__new__(Desktop)
        desktop.logs = Path(".")
        desktop.native = (0,)
        desktop.sample = Mock()
        desktop.frame = Mock()
        engine = Mock()
        click = Mock()

        def wait_for(observe):
            for count, visible, closed in frames:
                engine.active_clients.return_value = count
                desktop.sample.return_value = (int(not closed),)
                with patch("interactive_gpu.has_triangle", return_value=visible):
                    if observe(""):
                        return
            self.fail("did not recognize the final desktop exit")

        with patch("builtins.print"), patch("interactive_gpu.capture"):
            desktop.check(wait_for, engine, click, glx=glx)
        click.assert_called_once()
        return [args[0][0].name for args in desktop.frame.replace.call_args_list]

    def test_glx_requires_an_independent_visible_frame(self):
        first = [(1, True, False), (1, False, False), (2, True, False)]
        self.assertEqual(self.observe(first + [(2, False, True)], glx=False),
                         ["xfce-Vulkan.ppm", "xfce-Zink.ppm"])
        with self.assertRaisesRegex(RuntimeError, "GLX"):
            self.observe(first + [(3, True, False), (3, False, True)], glx=True)
        complete = first + [(2, False, False), (3, True, False), (3, False, True)]
        self.assertEqual(self.observe(complete, glx=True),
                         ["xfce-Vulkan.ppm", "xfce-Zink.ppm", "xfce-GLX.ppm"])


class ShellPromptTests(unittest.TestCase):
    def frame(self, x=8, y=12, cursor=True, status=0, clock=0, width=200):
        rgb = bytearray(width * 96 * 3)
        rgb[2] = clock
        for row in range(12):
            start = ((y + 12 + row) * width + x) * 3
            rgb[start:start + 3] = b'abc'  # prompt
            if cursor:
                rgb[start + 48:start + 72] = b'abc' * 8
            above = start - width * 12 * 3
            rgb[above:above + 3] = b'def'
            rgb[above + 118 * 3] = status
        # The previous line can overlap the top scanline.
        rgb[(y * width + x + 114) * 3] = clock
        return width, 96, bytes(rgb)

    def test_scroll_and_clock_change(self):
        prompt = ShellPrompt(Path("."), None)
        self.assertFalse(prompt.observe(*self.frame()))
        self.assertFalse(prompt.observe(*self.frame(clock=1)))
        self.assertTrue(prompt.observe(*self.frame(clock=2, cursor=False)))
        self.assertFalse(prompt.observe(*self.frame(x=40, y=36)))
        self.assertTrue(prompt.observe(*self.frame(x=40, y=36, cursor=False, clock=3)))

    def test_each_command_needs_a_fresh_cursor_transition(self):
        prompt = ShellPrompt(Path("."), None)
        for _ in range(2):
            self.assertFalse(prompt.observe(*self.frame()))
            self.assertTrue(prompt.observe(*self.frame(cursor=False)))

    def test_error_exit_is_not_a_successful_handoff(self):
        prompt = ShellPrompt(Path("."), None)
        self.assertFalse(prompt.observe(*self.frame()))
        self.assertTrue(prompt.observe(*self.frame(cursor=False)))
        self.assertFalse(prompt.observe(*self.frame(status=1)))
        self.assertFalse(prompt.observe(*self.frame(status=1, cursor=False)))
        with self.assertRaises(RuntimeError):
            prompt.observe(*self.frame(width=220))
