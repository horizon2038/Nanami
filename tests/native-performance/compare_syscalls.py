"""Validate syscall-latency captures and compare like-for-like guest accelerators."""
import argparse
import hashlib
import json
from pathlib import Path
import re
from statistics import median


def parse(path):
    raw = path.read_bytes()
    text = raw.decode(errors='replace').replace('\r', '')
    headers = re.findall(r'^COUNTER ticks=(\d+) ns=(\d+) warmup=(\d+) kernel=([^\n]+) release=(\S+)$',
                         text, re.MULTILINE)
    if len(headers) != 1 or text.count('SYSCALL-LATENCY-PASS') != 1 or 'BENCH-ERROR' in text:
        raise ValueError(f'incomplete run in {path}')
    ticks, ns, warm, kernel, release = headers[0]
    if not int(ticks) or not int(ns) or int(warm) != 48:
        raise ValueError(f'invalid calibration or warmup in {path}')
    frequency = int(ticks) / int(ns)
    samples = {}
    for line in text.splitlines():
        if not line.startswith('ROW '):
            continue
        _, name, *fields = line.split()
        n, low, p50, p95, p99, high, total = map(int, fields)
        if (name in samples or n <= 0 or not 0 <= low <= p50 <= p95 <= p99 <= high
                or not low * n <= total <= high * n):
            raise ValueError(f'invalid {name} in {path}')
        counts = dict(min=low, median=p50, p95=p95, p99=p99 if n >= 1000 else None,
                      max=high, mean=round(total / n, 3))
        durations = {k: None if v is None else round(v / frequency, 3) for k, v in counts.items()}
        samples[name] = dict(n=n, tsc_ticks=counts, ns=durations)
    if len(samples) != 31 or 'timer_floor' not in samples:
        raise ValueError(f'missing benchmark rows in {path}')
    placement = re.findall(r'^PLACEMENT apic=(\d+) checks=(\d+)$', text, re.MULTILINE)
    if 'PLACEMENT ' in text and (len(placement) != 1 or int(placement[0][1]) != 2 * len(samples)):
        raise ValueError(f'incomplete CPU verification in {path}')
    return dict(capture_sha256=hashlib.sha256(raw).hexdigest(), kernel=kernel, release=release,
                guest_apic_id=int(placement[0][0]) if placement else None,
                placement_checks=int(placement[0][1]) if placement else 0,
                warmup_per_case=int(warm), calibration_ticks=int(ticks), calibration_ns=int(ns),
                tsc_ticks_per_ns=round(frequency, 8), samples=samples)


def compare(groups):
    cpus = {run['guest_apic_id'] for runs in groups.values() for run in runs}
    if len(cpus) != 1:
        raise ValueError('mismatched guest CPU placement')
    signatures = {tuple((k, v['n']) for k, v in run['samples'].items())
                  for runs in groups.values() for run in runs}
    if len(signatures) != 1 or any(len(runs) < 2 for runs in groups.values()):
        raise ValueError('need matching benchmarks and at least two boots per configuration')
    table = {}
    for key, _ in signatures.pop():
        durations = {name: round(median(r['samples'][key]['ns']['median'] for r in runs), 3)
                     for name, runs in groups.items()}
        def ratio(num, den):
            return round(durations[num] / durations[den], 4) if durations[den] else None
        table[key] = dict(median_ns=durations, utd_over_linux=ratio('utd', 'linux'),
                          isolated_over_linux=ratio('isolated', 'linux'),
                          utd_over_isolated=ratio('utd', 'isolated'))
    return table


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--metadata', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    modes = ('kvm', 'tcg')
    systems = ('linux', 'isolated', 'utd')
    for mode in modes:
        for system in systems:
            parser.add_argument(f'--{mode}-{system}', type=Path, nargs='+', required=True)
    args = parser.parse_args()
    result = dict(schema_version=1, metadata=json.loads(args.metadata.read_text()),
                  method=dict(clock='LFENCE/RDTSC/LFENCE on both sides of one raw x86-64 syscall',
                              calibration='Guest CLOCK_MONOTONIC over all loops, per boot',
                              scope='Elapsed time includes preemption. No subtraction of timer_floor.',
                              aggregation='Median of per-boot nearest-rank medians. Ratios divide elapsed times.',
                              tails='Per-boot nearest ranks. p99 omitted below 1000 samples.',
                              units='ns per operation. timer_floor is an empty bracket.',
                              exclusions='Preparation, result checks, cleanup and printing are outside each sample.'),
                  comparisons={}, boots={})
    seen = set()
    guest_cpu = result['metadata'].get('qemu', {}).get('guest_benchmark_cpu')
    for mode in modes:
        groups = {}
        for system in systems:
            paths = getattr(args, f'{mode}_{system}')
            runs = []
            for path in paths:
                if path.resolve() in seen:
                    raise ValueError(f'duplicate input {path}')
                seen.add(path.resolve())
                capture = parse(path)
                if guest_cpu is not None and capture['guest_apic_id'] != guest_cpu:
                    raise ValueError(f'expected guest CPU {guest_cpu} in {path}')
                expected = 'Linux' if system == 'linux' else 'Nanami Alter/Linux'
                if capture['kernel'] != expected:
                    raise ValueError(f'expected {expected} in {path}')
                runs.append(capture)
            if len({run['release'] for run in runs}) != 1:
                raise ValueError(f'mixed releases for {system} on {mode}')
            groups[system] = runs
        result['comparisons'][mode] = compare(groups)
        result['boots'][mode] = groups
    args.output.write_text(json.dumps(result, ensure_ascii=False, indent=2, allow_nan=False) + '\n')


if __name__ == '__main__':
    main()
