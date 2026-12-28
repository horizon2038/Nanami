import pathlib
import struct
import tempfile
import unittest
import wave
from unittest.mock import patch

import audio_playback as audio


class PlaybackTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.path = pathlib.Path(tmp.name) / "pcm.wav"
        self.plateau = b"\x00\xfa" * 2 * 24_000
        self.streams = [audio.expected(*stream) for stream in audio.STREAMS]

    def record(self, payload, rate=48000):
        with wave.open(str(self.path), "wb") as wav:
            wav.setparams((2, 2, rate, 0, "NONE", ""))
            wav.writeframes(payload)

    def test_wav_sink_is_output_only_and_escapes_the_private_directory(self):
        args = audio.qemu_arguments("a,b/pcm.wav")
        self.assertIn("path=a,,b/pcm.wav,", args[1])
        self.assertIn("intel-hda,addr=7", args)
        self.assertIn("hda-output,audiodev=snd", args)

    @patch("audio_playback.subprocess.run")
    def test_wav_capture_uses_callbacks_only_if_the_selected_codec_supports_them(self, probe):
        probe.return_value.returncode = 0
        probe.return_value.stdout = b"hda-output options:\n  use-timer=<bool> - on/off\n"
        self.assertEqual(audio.qemu_arguments(self.path, "my-qemu")[-1],
                         "hda-output,audiodev=snd,use-timer=off")
        probe.assert_called_once_with(["my-qemu", "-device", "hda-output,help"], capture_output=True)
        for code, text in [(0, b"  no-use-timer=<bool>"), (1, b"use-timer=<bool>")]:
            probe.return_value.returncode = code
            probe.return_value.stdout = text
            self.assertEqual(audio.qemu_arguments(self.path, "my-qemu"), audio.qemu_arguments(self.path))

    def test_all_stereo_samples_survive_wrap_and_conversion(self):
        silence = bytes(4096)
        self.record(silence + silence.join(self.streams) + self.plateau)
        report = audio.verify(self.path)
        self.assertEqual(len(report), 4)
        self.assertEqual(report[-1]["steady_frames"], 24_000)
        self.assertEqual(report[0]["offset"], 1024)
        self.assertEqual([x["frames"] for x in report[:3]], [32770, 32770, 16392])
        self.assertEqual(self.streams[0][:8], b"1000000\n")
        self.assertEqual(self.streams[2][:4], b"\x00\xb3" * 2)

    def test_silent_output_missing_frame_wrong_alignment_order_or_rate_fails(self):
        raw, mmap, mono = self.streams
        all_frames = raw + mmap + mono
        for payload in [bytes(len(all_frames)), raw + mmap + mono[:-4],
                        raw + mmap[:-4] + mono, raw + mono + mmap,
                        raw + b"x" + mmap + mono + b"xxx"]:
            self.record(payload + self.plateau)
            with self.assertRaises(RuntimeError):
                audio.verify(self.path)
        self.record(all_frames + self.plateau[:22_050 * 4])
        with self.assertRaises(RuntimeError):
            audio.verify(self.path)
        self.record(all_frames + self.plateau, rate=44100)
        with self.assertRaises(RuntimeError):
            audio.verify(self.path)

    def test_browser_wav_requires_the_complete_timed_stereo_pattern(self):
        samples = [struct.pack("<hh", step * 64 - 1, -step * 64 - 19) * 12_000
                   for step in range(1, 9)]
        full = b"".join(samples)
        silence = bytes(4096)
        self.record(silence + full + silence + full)
        self.assertEqual(audio.verify_browser(self.path, 2),
                         [dict(offset=1024, frames=96_000), dict(offset=98_048, frames=96_000)])
        for payload in [silence, full[:-1024], full[2:] + bytes(2),
                        b"".join(reversed(samples)), samples[0] + silence + b"".join(samples[1:])]:
            self.record(payload)
            with self.assertRaises(RuntimeError):
                audio.verify_browser(self.path, 1)
        self.record(full)
        with self.assertRaises(RuntimeError):
            audio.verify_browser(self.path, 2)

    def test_control_has_no_playback_command(self):
        control = " ".join(audio.guest_commands("absent"))
        self.assertNotIn("aplay", control)
        self.assertIn("test ! -c /dev/snd/pcmC0D0p", control)
        commands = audio.guest_commands("playback")
        self.assertIn("aplay -l", commands[0])
        self.assertIn("-M", commands[2])
        self.assertIn("plughw", commands[3])
        self.assertIn("-r44100", commands[4])
