"""Validate placement and timing from a single smp-transition guest run."""

import argparse
import json
import re
from pathlib import Path
from statistics import median

CASES = ('compute', 'socket', 'map', 'tid')
TRIALS = 6
WORKERS = 4


def parse(text, cpus, *, require_spread=False):
    lines = [line for line in text.splitlines()
             if line.startswith(('AFFINITY ', 'RUN ', 'TRANSITION-'))]
    if len(lines) != 2 + len(CASES) * TRIALS or not re.fullmatch(
            r'TRANSITION-PASS [0-9a-f]{1,16}', lines[-1]):
        raise ValueError('incomplete transition run')
    header = re.fullmatch(r'AFFINITY cpus=(\d+) sysconf=(\d+)', lines[0])
    if (not header or cpus not in (1, 2, 4) or int(header[2]) != cpus
            or not 1 <= int(header[1]) <= cpus):
        raise ValueError('invalid guest CPU count')
    cases = {}
    rows = iter(lines[1:-1])
    for case in CASES:
        samples = []
        for trial in range(TRIALS):
            line = next(rows)
            row = line.split()
            if (len(row) != WORKERS + 4 or row[:3] != ['RUN', case, str(trial)]
                    or not re.fullmatch(r'ns=[1-9]\d*', row[-1])):
                raise ValueError(f'invalid trial {line}')
            workers = [list(map(int, triple.split('/'))) for triple in row[3:-1]]
            if any(len(w) != 3 or any(not 0 <= cpu < cpus for cpu in w) for w in workers):
                raise ValueError(f'invalid APIC IDs {line}')
            # Check the instant immediately after the burst. Workers can
            # move back to their original CPUs before the final sample.
            width = len({w[1] for w in workers})
            if require_spread and width != cpus:
                raise ValueError(f'workers share CPUs after {case} in trial {trial}')
            samples.append(dict(elapsed_ns=int(row[-1][3:]), workers=workers, cpus_after_burst=width))
        cases[case] = dict(median_ns=median(s['elapsed_ns'] for s in samples[1:]), trials=samples)
    return dict(vcpus=cpus, affinity=int(header[1]), cases=cases)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('log', type=Path)
    parser.add_argument('--cpus', required=True, type=int, choices=(1, 2, 4))
    parser.add_argument('--require-spread', action='store_true')
    args = parser.parse_args()
    print(json.dumps(parse(args.log.read_text(), args.cpus,
                           require_spread=args.require_spread), indent=2))
