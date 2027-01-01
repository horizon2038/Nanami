"""Counter validation and DevTools pipe framing, without a browser or network."""
import errno
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import unittest
from unittest import mock

spec = importlib.util.spec_from_file_location(
    "youtube", Path(__file__).with_name("chromium-youtube.py"))
youtube = importlib.util.module_from_spec(spec)
spec.loader.exec_module(youtube)


class YouTube(unittest.TestCase):
    def test_display_sampling_checks_driver_and_keeps_one_descriptor(self):
        import ctypes
        driver = b"nanami"

        def ioctl(card, request, data):
            self.assertIs(card, device.return_value)
            if request == 0xc0406400:
                self.assertEqual(len(data), 8)
                self.assertGreaterEqual(data[2], len(driver))
                ctypes.memmove(data[3], driver, len(driver))
                data[2] = len(driver)
            else:
                self.assertEqual(request, 0x80206460)
                self.assertEqual(len(data), 4)
                data[0], data[3] = 305, 191

        with mock.patch("builtins.open") as device, \
                mock.patch.object(youtube.fcntl, "ioctl", side_effect=ioctl) as query:
            device.return_value.__enter__.return_value = device.return_value
            with youtube.display_card() as card:
                self.assertEqual(youtube.display_sample(card)[1:], (305, 0, 0, 191))
            driver = b"nanami-other"
            with youtube.display_card() as card:
                self.assertIsNone(youtube.display_sample(card))
            self.assertEqual(query.call_count, 3)
            query.side_effect = OSError()
            self.assertIsNone(youtube.display_sample(device.return_value))
            with self.assertRaisesRegex(OSError, "player"), youtube.display_card() as card:
                self.assertIsNone(card)
                raise OSError("player")

    def test_display_sampling_retries_only_an_unknown_counter_layout(self):
        def old(card, request, data):
            if request == 0x80206460:
                raise OSError(errno.ENOTTY, "unsupported size")
            self.assertEqual((request, len(data)), (0x80186460, 3))
            data[0] = 15

        with mock.patch.object(youtube.fcntl, "ioctl", side_effect=old) as query:
            self.assertEqual(youtube.display_sample(object())[1:], (15, 0, 0))
            self.assertEqual(query.call_count, 2)
            query.reset_mock()
            query.side_effect = OSError(errno.EIO, "device lost")
            self.assertIsNone(youtube.display_sample(object()))
            query.assert_called_once()

    def test_renderer_backed_commits_require_a_consistent_pair_of_samples(self):
        start = (100, 10, 0, 0, 8)
        end = (100000100, 17, 0, 0)
        local = dict(windowMs=100, kmsCommits=7)
        for delta in (0, 5, 7):
            self.assertEqual(youtube.display_counts(start, (*end, 8 + delta)),
                             dict(local, renderBufferCommits=delta))
        for sample in (end, (*end, 7), (*end, 16)):
            self.assertEqual(youtube.display_counts(start, sample), local)
        self.assertEqual(youtube.display_counts(start[:4], (*end, 14)), local)

    def test_display_deltas_require_one_profile_and_forward_counters(self):
        sample = youtube.display_counts
        start = (100, 10, 4 << 32 | 0xfffffffe, 0xfffffffe << 32 | 0xffffffff)
        end = (100000100, 17, 4 << 32 | 4, 2 << 32 | 4)
        local = dict(windowMs=100, kmsCommits=7)
        self.assertEqual(sample(start, end), dict(local, pipeRefreshes=6, latched=5, consecutive=4))
        for pipe, latch in ((5 << 32 | 4, 0), (0, 0), (start[2] - 1, 0),
                            (end[2], 11), (end[2], 8 << 32 | 4)):
            self.assertEqual(sample(start, (*end[:2], pipe, latch)), local)
        self.assertEqual(sample((100, 10, 0, 0), (*end[:2], 0, 0)), local)
        self.assertIsNone(sample(None, end))
        self.assertIsNone(sample(start, None))
        self.assertIsNone(sample(start, start))
        self.assertIsNone(sample(start, (end[0], 9, *end[2:])))

    def test_replay_includes_waiting_time_and_uses_drop_counters(self):
        sample = dict(duration=30.021, seconds=32, total=1800, dropped=104, callbacks=1200)
        self.assertEqual(youtube.measure(sample), 53)
        self.assertEqual(youtube.measure(dict(sample, seconds=30.021, dropped=0)), 59.96)
        for changes in [dict(error="hidden"), dict(duration=5), dict(seconds=1),
                        dict(total=1799), dict(total=1801), dict(dropped=-1),
                        dict(dropped=1801), dict(callbacks=0)]:
            with self.subTest(changes=changes), self.assertRaises(RuntimeError):
                youtube.measure(dict(sample, **changes))

    @unittest.skipUnless(shutil.which("node"), "use Node to exercise the player scripts")
    def test_wait_for_fullscreen_and_reject_resizes_during_replay(self):
        scripts = "const prepare = () => {\n" + youtube.PLAYER + youtube.PREPARE + "}\n"
        scripts += "const replay = () => {\n" + youtube.PLAYER + youtube.REPLAY + "}\n"
        scenario = """
const assert = require('node:assert/strict');
let clock = 0, clicks = 0, starts = 0, frame, end;
const performance = {now: () => clock};
const video = {paused:true, readyState:4, videoWidth:1920, videoHeight:1080,
    clientWidth:1348, clientHeight:758, playbackRate:1, ended:false,
    requestVideoFrameCallback(cb) { frame = cb; },
    getVideoPlaybackQuality: () => ({}),
    addEventListener(name, handler) { if (name === 'ended') end = handler; }};
const player = {getVideoData: () => ({video_id:VIDEO}), classList:{contains: () => false},
    playVideo() { starts++; },
    querySelector(sel) {
        if (sel === 'video.html5-main-video') return video;
        if (sel === '.ytp-fullscreen-button') return {click() { clicks++; }};
    }};
const window = {};
const document = {getElementById: () => player, hidden:false, addEventListener() {}};
prepare();
clock = 1000;
prepare();
assert.equal(clicks, 1);
document.fullscreenElement = player;
let exits = 0;
document.exitFullscreen = async () => { exits++; document.fullscreenElement = null; };
prepare();
assert.equal(starts, 0);
// A slow transition may finish, or it can stick at the old player size
// even while the browser reports a fullscreen element.
clock = 7000;
prepare();
assert.equal(exits, 0);
document.hidden = true;
clock = 11000;
prepare();
document.hidden = false;
clock = 16000;
prepare();
assert.equal(exits, 0);
clock = 24500;
prepare();
assert.equal(exits, 1);
assert.equal(starts, 0);
clock = 25000;
prepare();
assert.equal(clicks, 1);
clock = 26000;
prepare();
assert.equal(clicks, 2);
document.fullscreenElement = player;
prepare();
clock = 34000;
prepare();
assert.equal(exits, 2);
clock = 35000;
prepare();
assert.equal(clicks, 3);
document.fullscreenElement = player;
prepare();
clock = 45000;
prepare();
assert.equal(exits, 2);
assert.equal(starts, 0);
video.clientWidth = 1920;
video.clientHeight = 1080;
assert.equal(prepare(), 'warmup');
assert.equal(starts, 1);
// A stopped frame near the end of setup must never count as an ended
// video. A moving clock, active seek or player ad must not be disturbed.
video.duration = 30.021;
video.currentTime = 29.7;
clock = 47000;
assert.equal(prepare(), 'warmup');
video.currentTime = 29.9;
clock = 51000;
assert.equal(prepare(), 'warmup');
clock = 58000;
assert.equal(prepare(), 'warmup');
clock = 60000;
video.seeking = true;
assert.equal(prepare(), 'warmup');
video.seeking = false;
player.classList.contains = () => true;
assert.equal(prepare(), 'waiting for test video');
assert.equal(starts, 1);
player.classList.contains = () => false;
assert.equal(prepare(), 'restarting stalled warmup');
assert.equal(video.currentTime, 0);
assert.equal(starts, 2);
video.currentTime = 29.9;
assert.equal(prepare(), 'warmup');
clock = 71000;
assert.equal(prepare(), 'warmup');
assert.equal(starts, 2);
video.ended = true;
document.fullscreenElement = null;
clock = 72000;
assert.notEqual(prepare(), 'ready');
assert.equal(clicks, 4);
document.fullscreenElement = player;
assert.equal(prepare(), 'ready');
const result = replay();
frame(clock + 105, {presentedFrames:107, presentationTime:clock + 93});
frame(clock + 122, {presentedFrames:108, presentationTime:clock + 110});
frame(clock + 172, {presentedFrames:111, presentationTime:clock + 166});
frame(clock + 223, {presentedFrames:112, presentationTime:clock + 218});
video.clientWidth = 1919;
frame(clock + 350);
result.then(report => {
    assert.match(report.error, /box=1919x1080/);
    assert.equal(report.firstCallbackMs, 105);
    assert.equal(report.maxBetweenCallbacksMs, 51);
    assert.equal(report.callbackGapsOver50Ms, 1);
    assert.equal(report.maxCallbackGapMs, 105);
    assert.deepEqual(report.submissions, {frames:6, fps:40, unobserved:2, gapsOver50Ms:1});
});
video.clientWidth = 1920;
const complete = replay();
frame(clock + 100, {presentedFrames:120, presentationTime:clock + 80});
frame(clock + 180, {presentedFrames:124, presentationTime:clock + 150});
frame(clock + 199, {presentedFrames:125, presentationTime:clock + 165});
end();
complete.then(report => {
    assert.equal(report.error, null);
    assert.equal(report.callbackGapsOver50Ms, 1);
    assert.deepEqual(report.submissions, {frames:6, fps:58.82, unobserved:3, gapsOver50Ms:0});
});
for (const sample of [undefined, {presentedFrames:10, presentationTime:1},
                      {presentedFrames:11, presentationTime:0}]) {
    const broken = replay();
    frame(clock + 1, {presentedFrames:10, presentationTime:1});
    frame(clock + 2, sample);
    end();
    broken.then(report => assert.equal(report.submissions, null));
}
"""
        subprocess.run(["node", "--unhandled-rejections=strict", "-e",
                        "const VIDEO = " + json.dumps(youtube.VIDEO) + ";\n" + scripts + scenario],
                       check=True, timeout=10)

    def test_summary_uses_all_wall_time_and_separate_output_windows(self):
        a = dict(total=1800, dropped=0, seconds=30,
                 display=dict(windowMs=30100, kmsCommits=1740, latched=1680))
        b = dict(total=1800, dropped=300, seconds=36,
                 display=dict(windowMs=36100, kmsCommits=1500, latched=1320))
        with mock.patch("builtins.print") as output:
            youtube.summarize([a, b], launch=3, min_fps=50, min_latched_fps=45)
            report = json.loads(output.call_args.args[0])
            self.assertEqual(report["launch"], 3)
            self.assertEqual(report["summary"], dict(
                replays=2, total=3600, dropped=300, seconds=66, nonDroppedFps=50,
                display=dict(windowMs=66200, kmsCommitsPerSecond=48.94, latchedPerSecond=45.32)))
            # Check the unrounded rates. Neither KMS nor the display refresh
            # rate can substitute for confirmed physical latches.
            for limit, latch, message in [(50.001, 45, "nonDroppedFps"), (50, 46, "latchedPerSecond")]:
                with self.assertRaisesRegex(RuntimeError, message):
                    youtube.summarize([a, b], 3, limit, latch)
            del b["display"]["latched"]
            with self.assertRaisesRegex(RuntimeError, "unavailable"):
                youtube.summarize([a, b], 3, 50, 1)
            del a["display"]
            youtube.summarize([a, b], 3, 50, None)
            self.assertNotIn("display", json.loads(output.call_args.args[0])["summary"])

    def test_video_requires_stable_hardware_when_checking_a_target(self):
        good = dict(gpuPids=[2], compositor="enabled", vulkan="enabled_on",
                    renderer="ANGLE (Intel, Vulkan (Virtio-GPU Venus))")
        youtube.check_gpu(good, good)
        for change in [dict(gpuPids=[]), dict(gpuPids=[5]), dict(vulkan="disabled_off"),
                       dict(renderer="ANGLE (Vulkan, SwiftShader Device)"), dict(renderer=None),
                       dict(compositor="disabled_software"), dict(renderer="llvmpipe")]:
            bad = dict(good, **change)
            for pair in [(good, bad), (bad, good)]:
                with self.subTest(change=change), self.assertRaises(RuntimeError):
                    youtube.check_gpu(*pair)

    def test_local_document_uses_only_the_resolved_video_uri(self):
        import tempfile
        with tempfile.TemporaryDirectory() as folder:
            video = Path(folder) / """test "#?<'&.webm"""
            video.touch()
            page = youtube.local_document(folder, video)
            self.assertEqual(page.parent, Path(folder))
            self.assertEqual(page.read_text().count("<video"), 1)
            self.assertIn('src="' + video.resolve().as_uri() + '"', page.read_text())
            self.assertNotIn("https:", page.read_text())
            with self.assertRaisesRegex(RuntimeError, "video"):
                youtube.local_document(folder, Path(folder))

    @unittest.skipUnless(shutil.which("node"), "use Node to exercise the local player")
    def test_local_video_waits_for_real_fullscreen_and_warmup(self):
        scripts = "const prepare = () => {\n" + youtube.LOCAL_PLAYER + youtube.LOCAL_PREPARE + "}\n"
        scenario = """
const assert = require('node:assert/strict');
let requests = 0, starts = 0;
const video = {src:'file:///clip.webm', currentSrc:'file:///clip.webm', paused:true,
    readyState:3, videoWidth:1920, videoHeight:1080, clientWidth:1920, clientHeight:1080,
    playbackRate:1, ended:false, duration:30,
    requestFullscreen() { requests++; return Promise.resolve(); },
    play() { starts++; this.paused=false; return Promise.resolve(); }};
const document = {querySelector:() => video, fullscreenElement:null, hidden:false};
(async () => {
    assert.match(await prepare(), /fullscreen/);
    assert.equal(requests, 1);
    assert.equal(starts, 0);
    document.fullscreenElement = video;
    assert.equal(await prepare(), 'warmup');
    assert.equal(starts, 1);
    assert.equal(await prepare(), 'warmup');
    video.ended = true;
    assert.equal(await prepare(), 'ready');
    document.hidden = true;
    assert.notEqual(await prepare(), 'ready');
    document.hidden = false;
    video.videoWidth = 1280;
    assert.notEqual(await prepare(), 'ready');
})();
"""
        subprocess.run(["node", "--unhandled-rejections=strict", "-e",
                        scripts + scenario], check=True)

    def test_clocksource_is_optional_on_older_images(self):
        with mock.patch("builtins.open", mock.mock_open(read_data=b"hpet\n")):
            self.assertEqual(youtube.clocksource(), "hpet")
        for error in (FileNotFoundError(), PermissionError()):
            with mock.patch("builtins.open", side_effect=error):
                self.assertIsNone(youtube.clocksource())

    def test_relaunches_use_one_temporary_profile_and_stop_on_failure(self):
        calls = []

        def browser(profile, launch, replays):
            self.assertTrue(Path(profile).is_dir())
            calls.append((profile, launch, replays))
            if launch == 3:
                raise RuntimeError("pipe closed")

        with mock.patch.object(youtube, "run_browser", side_effect=browser):
            with self.assertRaisesRegex(RuntimeError, "launch 3 of 4 failed .*pipe closed"):
                youtube.run(2, 4)
            first = calls[0][0]
            self.assertEqual(calls, [(first, n, 2) for n in (1, 2, 3)])
            self.assertFalse(Path(first).exists())
            youtube.run(1)
            self.assertNotEqual(calls[-1][0], first)
            self.assertEqual(calls[-1][1:], (1, 1))

    def test_report_child_exit_and_do_not_lose_an_existing_failure(self):
        with mock.patch.object(os, "fork", return_value=42), \
             mock.patch.object(youtube.Browser, "call", return_value={}), \
             mock.patch.object(os, "waitpid", side_effect=[(42, 0), (42, 7 << 8), (42, 11), (42, 127 << 8)]), \
             mock.patch("builtins.print") as output:
            with youtube.chromium("/unused", 1):
                pass
            with self.assertRaisesRegex(RuntimeError, "status 7"):
                with youtube.chromium("/unused", 2):
                    pass
            with self.assertRaisesRegex(RuntimeError, "signal 11"):
                with youtube.chromium("/unused", 3):
                    pass
            with self.assertRaisesRegex(RuntimeError, "startup"):
                with youtube.chromium("/unused", 4):
                    raise RuntimeError("startup")
        self.assertEqual([json.loads(c.args[0]) for c in output.call_args_list],
                         [dict(launch=i, pid=42, exitCode=code)
                          for i, code in enumerate((0, 7, -11, 127), 1)])

    def test_malformed_reply_is_reported_and_does_not_skip_reaping(self):
        with mock.patch.object(os, "fork", return_value=42), \
             mock.patch.object(os, "waitpid", return_value=(42, 0)) as wait, \
             mock.patch.object(os, "write", side_effect=lambda fd, data: len(data)), \
             mock.patch("builtins.print"):
            with self.assertRaisesRegex(RuntimeError, "invalid DevTools message"):
                with youtube.chromium("/unused", 1) as browser:
                    browser.buffer.extend(b"broken\0broken\0")
                    browser.call("Browser.getVersion")
        wait.assert_called_once_with(42, os.WNOHANG)

    def test_timeout_reaps_only_the_launched_child(self):
        with mock.patch.object(os, "waitpid", side_effect=[(0, 0), (42, 9)]) as wait, \
             mock.patch.object(os, "kill") as kill, \
             mock.patch.object(youtube.time, "monotonic", side_effect=[1, 11]):
            with self.assertRaisesRegex(RuntimeError, "did not exit"):
                youtube.wait_for_exit(42)
        kill.assert_called_once_with(42, youtube.signal.SIGKILL)
        self.assertEqual(wait.call_args_list, [mock.call(42, os.WNOHANG), mock.call(42, 0)])

    def test_shutdown_drains_late_events_before_closing_the_pipes(self):
        commands, send = os.pipe()
        receive, replies = os.pipe()
        os.write(replies, b"late event\0")
        status = iter([(0, 0), (42, 0)])

        def wait(pid, flags):
            os.fstat(send)
            os.fstat(receive)
            return next(status)

        with mock.patch.object(os, "pipe", side_effect=[(commands, send), (receive, replies)]), \
             mock.patch.object(os, "fork", return_value=42), mock.patch.object(os, "waitpid", side_effect=wait), \
             mock.patch.object(youtube.Browser, "call", return_value={}), \
             mock.patch.object(os, "read", wraps=os.read) as read, mock.patch("builtins.print"):
            with youtube.chromium("/unused", 1):
                pass
            read.assert_called_once_with(receive, 65536)
        for fd in (send, receive):
            with self.assertRaises(OSError):
                os.fstat(fd)

    def test_gpu_sample_reports_only_gpu_process_ids_and_the_stage(self):
        info = {"gpu": {"auxAttributes": {"glRenderer": "ANGLE"},
                        "featureStatus": {"gpu_compositing": "enabled", "vulkan": "enabled"}}}
        processes = {"processInfo": [{"type": "GPU", "id": 190}, {"type": "renderer", "id": 201}]}
        browser = youtube.Browser(1, 2)
        with mock.patch.object(browser, "call", side_effect=[info, processes]), \
             mock.patch.object(youtube, "clocksource", return_value="tsc"), \
             mock.patch("builtins.print") as output:
            browser.gpu(3, "after")
        self.assertEqual(json.loads(output.call_args.args[0]),
                         dict(renderer="ANGLE", compositor="enabled", vulkan="enabled",
                              rasterization=None, clocksource="tsc", launch=3, stage="after",
                              gpuPids=[190]))

    def test_webgl_stays_local_and_waits_for_pixels(self):
        with mock.patch.object(youtube, "chromium") as chromium, \
             mock.patch.object(youtube.time, "sleep"), mock.patch("builtins.print"):
            browser = chromium.return_value.__enter__.return_value
            browser.call.side_effect = [
                {"product": "Chromium"},
                {"targetInfos": [{"type": "page", "url": "about:blank", "targetId": "page"}]},
                {"sessionId": "tab"}, {}, {},
            ]
            browser.gpu.return_value = dict(gpuPids=[191], compositor="enabled", vulkan="enabled_on",
                                            renderer="ANGLE (Vulkan, Venus)")
            browser.evaluate.side_effect = ["", "Nanami-WebGL-Passed", "Pixels OK"]
            youtube.run_browser("profile", 3, 0)
            self.assertEqual(browser.call.call_args_list[-1], mock.call(
                "Page.navigate", {"url": "file:///usr/local/share/nanami/browser-webgl.html"}, timeout=60))
            self.assertNotIn(mock.call("Media.enable"), browser.call.call_args_list)
            self.assertEqual(browser.gpu.call_args_list, [mock.call(3, "before"), mock.call(3, "after")])
            self.assertEqual(browser.evaluate.call_count, 3)

    def test_webgl_failure_reports_gpu_loss_and_fallback(self):
        before = dict(gpuPids=[191], compositor="enabled", vulkan="enabled_on",
                      renderer="ANGLE (Vulkan, Venus)")
        for title, changes, message in [
                ("Passed", {"gpuPids": [192]}, "GPU process"),
                ("Passed", {"gpuPids": []}, "GPU process"),
                ("Failed", {}, "pixel checks"),
                ("Passed", {"vulkan": "disabled_off"}, "vulkan disabled"),
                ("Passed", {"compositor": "unavailable_software"}, "compositor disabled")]:
            browser = mock.Mock()
            browser.call.return_value = {}
            browser.gpu.return_value = dict(before, **changes)
            browser.evaluate.side_effect = ["Nanami-WebGL-" + title, "details"]
            with self.subTest(message=message), mock.patch.object(youtube.time, "sleep"), \
                 mock.patch("builtins.print"), self.assertRaisesRegex(RuntimeError, message):
                youtube.check_webgl(browser, 1, before)

    def test_local_replay_uses_the_same_counters_and_fails_a_missed_target(self):
        import tempfile
        with tempfile.TemporaryDirectory() as profile, mock.patch.object(youtube, "chromium") as launched, \
                mock.patch.object(youtube.time, "sleep"), mock.patch.object(youtube, "display_card"), \
                mock.patch.object(youtube, "display_sample", return_value=None), \
                mock.patch("builtins.print") as output:
            video = Path(profile) / "clip.webm"
            video.touch()
            browser = launched.return_value.__enter__.return_value
            browser.call.side_effect = [
                {"product": "Chromium"},
                {"targetInfos": [{"type": "page", "url": "about:blank", "targetId": "page"}]},
                {"sessionId": "tab"}, {}, {}, {},
            ]
            browser.players = {}
            browser.gpu.return_value = dict(gpuPids=[191], compositor="enabled", vulkan="enabled_on",
                                            renderer="ANGLE (Vulkan, Venus)")
            browser.evaluate.side_effect = [
                "ready", dict(error=None, duration=30, total=1800, dropped=300,
                              seconds=30.0001, callbacks=1010)]
            with self.assertRaisesRegex(RuntimeError, "nonDroppedFps"):
                youtube.run_browser(profile, 2, 1, local_video=video, min_fps=50)
            self.assertEqual(browser.call.call_args_list[-1], mock.call(
                "Page.navigate", {"url": (Path(profile) / "replay.html").as_uri()}, timeout=60))
            self.assertEqual(browser.evaluate.call_args_list, [
                mock.call(youtube.LOCAL_PREPARE), mock.call(youtube.REPLAY, timeout=120)])
            self.assertEqual(json.loads(output.call_args.args[0])["summary"]["nonDroppedFps"], 50)

    def test_only_expected_session_media_properties_appear(self):
        browser = youtube.Browser(12, 13)
        browser.session = "tab"
        event = dict(method="Media.playerPropertiesChanged", sessionId="tab",
                     params=dict(playerId="movie", properties=[
                         dict(name="kVideoDecoderName", value="Dav1dVideoDecoder"),
                         dict(name="kFrameUrl", value="private")]))
        messages = [dict(event, sessionId="different",
                         params=dict(event["params"], playerId="other")), event,
                    dict(id=1, result=dict(done=True)), dict(id=2, error=dict(code=-1))]
        raw = b"".join(json.dumps(msg).encode() + b"\0" for msg in messages)
        commands = bytearray()

        def write(fd, data):
            self.assertEqual(fd, 12)
            commands.extend(data[:7])
            return min(len(data), 7)

        with mock.patch.object(os, "write", side_effect=write), \
             mock.patch.object(os, "read", side_effect=[raw[:8], raw[8:]]), \
             mock.patch.object(youtube.select, "select", return_value=([13], [], [])):
            self.assertEqual(browser.call("Page.bringToFront"), {"done": True})
            with self.assertRaisesRegex(RuntimeError, "SystemInfo.getInfo failed"):
                browser.call("SystemInfo.getInfo")
        page, info, tail = commands.split(b"\0")
        self.assertEqual(json.loads(page)["sessionId"], "tab")
        self.assertNotIn("sessionId", json.loads(info))
        self.assertFalse(tail)
        self.assertEqual(browser.players, {"movie": {"kVideoDecoderName": "Dav1dVideoDecoder"}})


if __name__ == "__main__":
    unittest.main()
