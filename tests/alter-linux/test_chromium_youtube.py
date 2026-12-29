"""Counter validation and DevTools pipe framing, without a browser or network."""
import importlib.util
import json
import os
from pathlib import Path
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
