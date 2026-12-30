"""Counter validation and DevTools pipe framing, without a browser or network."""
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

    def test_clocksource_is_optional_on_older_images(self):
        with mock.patch("builtins.open", mock.mock_open(read_data=b"hpet\n")):
            self.assertEqual(youtube.clocksource(), "hpet")
        for error in (FileNotFoundError(), PermissionError()):
            with mock.patch("builtins.open", side_effect=error):
                self.assertIsNone(youtube.clocksource())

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
