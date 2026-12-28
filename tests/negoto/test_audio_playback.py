import pathlib
import tempfile
import unittest
import wave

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

    def test_control_has_no_playback_command(self):
        control = " ".join(audio.guest_commands("absent"))
        self.assertNotIn("aplay", control)
        self.assertIn("test ! -c /dev/snd/pcmC0D0p", control)
        commands = audio.guest_commands("playback")
        self.assertIn("aplay -l", commands[0])
        self.assertIn("-M", commands[2])
        self.assertIn("plughw", commands[3])
        self.assertIn("-r44100", commands[4])
