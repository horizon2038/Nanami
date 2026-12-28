"""ALSA playback check for a disposable Debian VM and a private WAV sink."""
import wave


def qemu_arguments(path):
    # Use a file sink only. No microphone or host speaker is involved.
    filename = str(path).replace(",", ",,")
    return ["-audiodev", f"wav,id=snd,path={filename},out.frequency=48000,out.channels=2,out.format=s16",
            "-device", "intel-hda,addr=7", "-device", "hda-output,audiodev=snd"]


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
    return commands


def expected(start, count, args):
    data = "".join(f"{n}\n" for n in range(start, start + count)).encode("ascii")
    if "-f U8" in args:
        # libasound expands unsigned mono to signed little-endian stereo.
        return b"".join(bytes((0, x ^ 128)) * 2 for x in data)
    return data


def verify(path):
    """Check the finalized header and all submitted frames in playback order."""
    with wave.open(str(path), "rb") as wav:
        if (wav.getnchannels(), wav.getsampwidth(), wav.getframerate()) != (2, 2, 48000):
            raise RuntimeError(f"Unexpected PCM output format {wav.getparams()}")
        recording = wav.readframes(wav.getnframes())
        if len(recording) != 4 * wav.getnframes():
            raise RuntimeError("Truncated PCM recording")
    cursor = 0
    results = []
    for start, count, args in STREAMS:
        samples = expected(start, count, args)
        offset = recording.find(samples, cursor)
        if offset < 0 or offset % 4:
            raise RuntimeError(f"Missing or misaligned ALSA frames for aplay {args} in {path}")
        results.append(dict(options=args, offset=offset // 4, frames=len(samples) // 4))
        cursor = offset + len(samples)
    return results
