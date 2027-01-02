#!/usr/bin/env python3
"""Measure end-to-end file I/O in a booted Debian guest, without raw device access."""

import argparse
from contextlib import contextmanager
import os
import stat
from time import monotonic, sleep


MIB = 1024 * 1024
PAGE = 4096
DATA = bytes(range(256)) * (PAGE // 256)


def report(name, start, size=0):
    seconds = monotonic() - start
    rate = f"  {size / MIB / seconds:.2f} MiB/s" if size and seconds else ""
    print(f"{name:<32} {seconds * 1000:9.2f} ms{rate}", flush=True)


def sequential(fd, step, size):
    start = monotonic()
    for _ in range(size // step):
        if len(os.read(fd, step)) != step:
            raise OSError("short sequential read")
    report(f"read {size // MIB} MiB in {step // 1024} KiB calls", start, size)


def read_tests(source, stream_mib):
    size = (stream_mib or 64) * MIB
    info = os.stat(source)
    if not stat.S_ISREG(info.st_mode) or info.st_size < size:
        raise ValueError(f"--source must be a regular file of at least {size // MIB} MiB")
    fd = os.open(source, os.O_RDONLY)
    try:
        if stream_mib:
            sequential(fd, 64 * 1024, size)
            os.lseek(fd, 0, os.SEEK_SET)
        sequential(fd, MIB, size)
        if info.st_size >= size + 12 * MIB:
            sequential(fd, PAGE, 12 * MIB)

        pages = min(info.st_size // PAGE, 80000)
        # Keep the prime stride coprime to the page count. Otherwise a
        # source with e.g. 19562 pages would alternate between two pages.
        stride = 9781
        if pages % stride == 0:
            pages -= 1
        start = monotonic()
        for i in range(512):
            os.lseek(fd, (i * stride % pages) * PAGE, os.SEEK_SET)
            if len(os.read(fd, PAGE)) != PAGE:
                raise OSError("short random read")
        report("512 scattered 4 KiB reads", start, 512 * PAGE)
    finally:
        os.close(fd)


def write(fd, data):
    if os.write(fd, data) != len(data):
        raise OSError("short write")


def check(fd, data):
    if os.read(fd, len(data)) != data:
        raise OSError("readback mismatch")


def stream(fd, step, size, phase=None):
    buf = bytearray(DATA * (step // PAGE))

    def stamp(index):
        if phase is None:
            buf[:8] = index.to_bytes(8, "little")
            return
        # Each page identifies both its file position and its generation.
        first = index * (step // PAGE)
        for page in range(step // PAGE):
            tag = (first + page) * 2 + (phase == "overwrite")
            at = page * PAGE
            buf[at:at + 8] = tag.to_bytes(8, "little")

    os.lseek(fd, 0, os.SEEK_SET)
    start = monotonic()
    for i in range(size // step):
        stamp(i)
        write(fd, buf)
    os.fsync(fd)
    report(f"{phase or 'write'} + fsync ({step // 1024} KiB calls)", start, size)
    os.lseek(fd, 0, os.SEEK_SET)
    start = monotonic()
    for i in range(size // step):
        stamp(i)
        check(fd, buf)
    if phase:
        report(f"verify after {phase}", start, size)


def hot_reads(fd):
    write(fd, DATA)
    os.fsync(fd)
    chunk = DATA * (MIB // PAGE)
    for _ in range(8):
        write(fd, chunk)
    samples = []
    start = monotonic()
    while monotonic() - start < 2.25:
        before = monotonic()
        if os.pread(fd, PAGE, 0) != DATA or os.fstat(fd).st_size != PAGE + 8 * MIB:
            raise OSError("cached read mismatch")
        samples.append((monotonic() - before) * 1000)
        sleep(0.002)
    samples.sort()
    print(f"cached read + fstat ({len(samples)} samples)  "
          f"p99 {samples[len(samples) * 99 // 100]:.2f} ms  max {samples[-1]:.2f} ms",
          flush=True)
    os.fsync(fd)


def write_tests(directory, stream_mib):
    path = os.path.join(directory, f".nanami-io-{os.getpid()}")
    created = []

    @contextmanager
    def new_file(name):
        filename = os.path.join(path, name)
        fd = os.open(filename, os.O_CREAT | os.O_EXCL | os.O_RDWR, 0o600)
        created.append(filename)
        try:
            yield fd
        finally:
            os.close(fd)

    os.mkdir(path, 0o700)
    try:
        with new_file("large") as fd:
            if stream_mib:
                stream(fd, MIB, stream_mib * MIB, "create")
                stream(fd, MIB, stream_mib * MIB, "overwrite")
            else:
                stream(fd, MIB, 32 * MIB)
        with new_file("small") as fd:
            stream(fd, PAGE, 8 * MIB)

        parent = os.open(path, os.O_RDONLY | os.O_DIRECTORY)
        try:
            start = monotonic()
            for i in range(256):
                with new_file(str(i)) as fd:
                    write(fd, DATA)
            os.fsync(parent)
            report("create 256 files + dir fsync", start, MIB)
        finally:
            os.close(parent)

        with new_file("sync") as fd:
            start = monotonic()
            for _ in range(40):
                write(fd, DATA)
                os.fsync(fd)
            report("40 x (4 KiB write + fsync)", start)
        with new_file("latency") as fd:
            hot_reads(fd)
    finally:
        for filename in created:
            os.unlink(filename)
        os.rmdir(path)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", help="existing regular file, opened read-only (default >=64 MiB)")
    parser.add_argument("--directory", help="enable temporary write tests here (default 64 MiB free)")
    parser.add_argument("--stream-mib", type=int, metavar="N", help=(
        "test N MiB with 64 KiB and 1 MiB reads, plus creation, overwrite and verification "
        "when --directory is set (allow N + 32 MiB free)"
    ))
    args = parser.parse_args()
    if not args.source and not args.directory:
        parser.error("provide --source, --directory, or both")
    if args.stream_mib is not None and args.stream_mib <= 0:
        parser.error("--stream-mib must be positive")
    if args.source:
        read_tests(args.source, args.stream_mib)
    if args.directory:
        write_tests(args.directory, args.stream_mib)


if __name__ == "__main__":
    main()
