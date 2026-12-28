"""ALSA playback check for a disposable Debian VM and a private WAV sink."""
import itertools
import struct
import subprocess
import wave


def qemu_arguments(path, qemu=None):
    # Use a file sink only. No microphone or host speaker is involved.
    filename = str(path).replace(",", ",,")
    codec = "hda-output,audiodev=snd"
    if qemu:
        # Match xtask's WAV sink. A delayed host callback can otherwise
        # discard a full codec FIFO before the WAV writer sees the samples.
        probe = subprocess.run([qemu, "-device", "hda-output,help"], capture_output=True)
        if probe.returncode == 0 and any(
            line.lstrip().startswith(b"use-timer=") for line in probe.stdout.splitlines()
        ):
            codec += ",use-timer=off"
    return ["-audiodev", f"wav,id=snd,path={filename},out.frequency=48000,out.channels=2,out.format=s16",
            "-device", "intel-hda,addr=7", "-device", codec]


# Each seven-digit line plus LF spans two stereo frames. The resulting
# non-musical test pattern is unique across multiple wraps of the HDA ring.
STREAMS = (
    (1_000_000, 16_385, "-D hw:0 -f S16_LE -c2"),
    (2_000_000, 16_385, "-M -D hw:0 -f S16_LE -c2"),
    (3_000_000, 2_049, "-D plughw:0 -f U8 -c1"),
)


def guest_commands(mode):
    if mode == "absent":
        return ["test ! -c /dev/snd/controlC0 && test ! -c /dev/snd/pcmC0D0p "
                "&& test ! -e /proc/asound/cards"]
    commands = ["test -c /dev/snd/pcmC0D0p && aplay -l | grep -q Nanami"]
    for start, count, args in STREAMS:
        commands.append(f"seq {start} {start + count - 1} | aplay -q -t raw -r48000 {args}")
    # 0.5 s at 44.1 kHz. The default resampler needs fractional
    # microsecond period and buffer times from the hardware PCM.
    commands.append("head -c 22050 /dev/zero | tr -c X z | "
                    "aplay -q -t raw -D plughw:0 -f U8 -c1 -r44100")
    return commands


def expected(start, count, args):
    data = "".join(f"{n}\n" for n in range(start, start + count)).encode("ascii")
    if "-f U8" in args:
        # libasound expands unsigned mono to signed little-endian stereo.
        return b"".join(bytes((0, x ^ 128)) * 2 for x in data)
    return data


def recording_bytes(path):
    with wave.open(str(path), "rb") as wav:
        if (wav.getnchannels(), wav.getsampwidth(), wav.getframerate()) != (2, 2, 48000):
            raise RuntimeError(f"Unexpected PCM output format {wav.getparams()}")
        recording = wav.readframes(wav.getnframes())
        if len(recording) != 4 * wav.getnframes():
            raise RuntimeError("Truncated PCM recording")
        return recording


def verify(path):
    """Check the finalized header and all submitted frames in playback order."""
    recording = recording_bytes(path)
    cursor = 0
    results = []
    for start, count, args in STREAMS:
        samples = expected(start, count, args)
        offset = recording.find(samples, cursor)
        if offset < 0 or offset % 4:
            raise RuntimeError(f"Missing or misaligned ALSA frames for aplay {args} in {path}")
        results.append(dict(options=args, offset=offset // 4, frames=len(samples) // 4))
        cursor = offset + len(samples)
    # Filter endpoints can differ. Count the stable part of the
    # resampled plateau and reject passthrough at the wrong rate.
    level = (ord("z") - 128) * 256
    frames = sum(abs(left - level) <= 4 and abs(right - level) <= 4
                 for left, right in struct.iter_unpack("<hh", recording[cursor:]))
    if not 23_900 <= frames <= 24_100:
        raise RuntimeError(f"Expected half a second of converted audio in {path}, got {frames} frames")
    results.append(dict(options="U8 mono 44100 to stereo 48000", steady_frames=frames))
    return results


def verify_browser(path, clips):
    """Check the actual stereo output from tests/alter-linux/browser-audio.html."""
    if clips < 1:
        raise ValueError("Specify at least one playback")
    samples = recording_bytes(path)
    # Each browser may add startup silence and round the positive channel
    # one unit differently. Ignore a few transient samples at each 44.1 kHz
    # resampler boundary, but require the full sequence without dropouts.
    def level(pair):
        left, right = pair
        step = (left + 32) // 64
        if 1 <= step <= 8 and abs(left - step * 64) <= 2 and abs(right + step * 64 + 19) <= 2:
            return step
        return 0

    runs = []
    offset = 0
    for step, group in itertools.groupby(struct.iter_unpack("<hh", samples), key=level):
        length = sum(1 for _ in group)
        if step and length > 32:
            runs.append((step, offset, length))
        offset += length
    if len(runs) != clips * 8:
        raise RuntimeError(f"Expected {clips * 8} stereo steps in {path}, got {len(runs)}")
    for index, (step, start, length) in enumerate(runs):
        expected = index % 8
        if step != expected + 1 or abs(length - 12_000) > 32:
            raise RuntimeError(f"Unexpected level {step} or duration {length} at frame {start}")
        if abs(start - runs[index - expected][1] - expected * 12_000) > 32:
            raise RuntimeError(f"Gap before stereo step {step} at frame {start}")
    return [dict(offset=start, frames=end + size - start)
            for (_, start, _), (_, end, size) in zip(runs[::8], runs[7::8])]


if __name__ == "__main__":
    import argparse

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("wav", help="QEMU recording from --audio-wav")
    parser.add_argument("--browser-clips", type=int, metavar="N",
                        help="check N plays of the Web Audio fixture")
    args = parser.parse_args()
    print(verify(args.wav) if args.browser_clips is None else verify_browser(args.wav, args.browser_clips))
