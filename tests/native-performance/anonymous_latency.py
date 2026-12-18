"""Validate and summarize anonymous-latency output from matched guest boots."""
import argparse
import hashlib
import json
from collections import defaultdict
from math import ceil
from pathlib import Path
from statistics import median


SIZES = (4, 64, 256, 508, 512, 1024, 2044, 2048, 2052, 8192, 16384, 32768, 65536)
WORK = ('map', 'first', 'write', 'sparse', 'read', 'reuse', 'stride16m', 'cow')


def capture(path, marker):
    raw = path.read_bytes()
    lines = raw.decode('ascii').splitlines()
    if len(lines) < 3 or lines[-1] != marker:
        raise ValueError(f'{path} missing completion marker')
    label, ticks, ns = lines[-2].split()
    if label != 'CAL' or min(int(ns), int(ticks)) <= 0:
        raise ValueError(f'{path} invalid calibration')
    return dict(sha256=hashlib.sha256(raw).hexdigest(),
                nanoseconds_per_tick=int(ns) / int(ticks)), lines[:-2]


def observation(path, scale, size, values):
    mapping, access, release = map(int, values)
    total = mapping + access
    if min(mapping, access, release) < 0 or total == 0:
        raise ValueError(f'{path} invalid counter delta')
    return dict(map_ns=mapping * scale, access_ns=access * scale, unmap_ns=release * scale,
                map_access_ns=total * scale, map_access_unmap_ns=(total + release) * scale,
                map_access_tsc_per_page=total / (size // 4),
                mapped_mib_per_second=size * 1e9 / (1024 * total * scale))


def parse(path, file_test):
    meta, lines = capture(path, 'MEMORY-LATENCY-PASS')
    work = (*WORK, 'file') if file_test else WORK
    rounds, remainder = divmod(len(lines), len(SIZES) * len(work))
    if not rounds or remainder:
        raise ValueError(f'{path} incomplete round or wrong fixture')
    samples = {}
    for index, line in enumerate(lines):
        group, j = divmod(index, len(work))
        r, i = divmod(group, len(SIZES))
        size, kind = SIZES[i], work[j]
        name, trial, kib, key, count, *values = line.split()
        pages = size // 4
        stride = {'stride16m': 4096, 'sparse': 64}.get(kind, 1)
        touched = {'map': 0, 'first': 1}.get(kind, ceil(pages / stride))
        if (name, int(trial), int(kib), key, int(count)) != ('MEM', r, size, kind, touched):
            raise ValueError(f'{path} unexpected row {index + 1}')
        samples[r, size, kind] = observation(path, meta['nanoseconds_per_tick'], size, values)
    return dict(meta, rounds=rounds), samples


def distribution(data):
    values = sorted(data)
    tail = values[ceil(len(values) * .95) - 1] if len(values) >= 20 else None
    return dict(median=round(median(values), 4), p95=round(tail, 4) if tail is not None else None)


def sequence(path):
    meta, lines = capture(path, 'SEQUENCE-PASS')
    if len(lines) != 3 * 32:
        raise ValueError(f'{path} expected three rounds of 32 allocations')
    rounds = []
    for r in range(3):
        offsets, adjacent, rows = [], [], []
        for i in range(32):
            tag, trial, index, follows, offset, *values = lines[r * 32 + i].split()
            if (tag, int(trial), int(index)) != ('SEQ', r, i):
                raise ValueError(f'{path} invalid sequence position')
            flag, page = int(follows), int(offset)
            if (flag not in (0, 1) or not 0 <= page < 64
                    or (flag and (not i or page != offsets[-1]))):
                raise ValueError(f'{path} inconsistent placement')
            offsets.append(page)
            adjacent.append(flag)
            rows.append(observation(path, meta['nanoseconds_per_tick'], 1024, values))
        stats = {}
        for key in rows[0]:
            data = [row[key] for row in rows]
            stats[key] = distribution(data)
            if key.endswith('_ns'):
                stats[key].update(total=round(sum(data), 4), max=round(max(data), 4),
                                  max_index=data.index(max(data)))
        rounds.append(dict(adjacent=adjacent, page_offsets=offsets, **stats))
    return dict(meta, rounds=rounds)


def summarize(paths, file_test):
    boots = []
    groups = defaultdict(list)
    for boot, path in enumerate(paths):
        meta, samples = parse(path, file_test)
        if boots and meta['rounds'] != boots[0]['rounds']:
            raise ValueError(f'{path} inconsistent round count')
        boots.append(meta)
        for (r, size, kind), row in samples.items():
            groups['first' if r == 0 else 'repeat', size, kind].append((boot, r, row))
    results = []
    for (phase, size, kind), rows in groups.items():
        stats = {}
        for key in rows[0][2]:
            stats[key] = distribution(row[key] for _, _, row in rows)
            if key.endswith('_ns'):
                # With 20 observations p95 omits the single slowest request.
                # Preserve its coordinates for correlation with the guest trace.
                boot, trial, row = max(rows, key=lambda sample: sample[2][key])
                stats[key].update(max=round(row[key], 4), max_boot=boot, max_round=trial)
        results.append(dict(phase=phase, kib=size, workload=kind, n=len(rows), **stats))
    return dict(boots=boots, file_fixture=file_test, results=results)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--file-fixture', action='store_true')
    mode.add_argument('--sequence', action='store_true')
    parser.add_argument('boots', nargs='+', type=Path)
    args = parser.parse_args()
    if len({p.resolve() for p in args.boots}) != len(args.boots):
        parser.error('each input must be a separate boot')
    results = (dict(boots=[sequence(path) for path in args.boots]) if args.sequence
               else summarize(args.boots, args.file_fixture))
    print(json.dumps(results, indent=2))


if __name__ == '__main__':
    main()
