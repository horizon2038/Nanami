"""Validate a syscall-throughput run and combine concurrently timed batches."""

import argparse
import json
from pathlib import Path
from statistics import median

REPEATS = dict(getpid=2048, unix64=128, map_release=128, map_write_release=128)
FAMILY_REPEATS = dict(getpid=2048, getppid=2048, getpgrp=2048, family_mix=2048)
ROUNDS = 7


def parse(text, cpus, workers, *, family=False):
    """Read one boot. The TSC must be synchronized across the guest CPUs."""
    if cpus not in (1, 4) or workers not in (1, 4):
        raise ValueError('expected one or four CPUs and workers')
    records = [line.split() for line in text.splitlines() if line.startswith('TEAM')]
    if not records or records[0][0] not in ('TEAM-CAL', 'TEAM-TRACK-CAL') or records[-1] != ['TEAM-PASS']:
        raise ValueError('incomplete run')
    track = records[0][0] == 'TEAM-TRACK-CAL'
    count, ticks, ns = map(int, records[0][1:])
    if count != workers or min(ticks, ns) <= 0:
        raise ValueError('invalid calibration')
    repeats = FAMILY_REPEATS if family else REPEATS
    batches = {(case, r): {} for case in repeats for r in range(ROUNDS)}
    for row in records[1:-1]:
        marker, case, *fields = row
        if track:
            r, worker, cpu, after, reps, start, end = map(int, fields)
        else:
            r, worker, cpu, reps, start, end = map(int, fields)
            after = cpu
        batch = batches.get((case, r))
        if (marker != ('TEAM-TRACK' if track else 'TEAM') or batch is None or not 0 <= worker < workers
                or worker in batch or not 0 <= cpu < cpus or not 0 <= after < cpus or reps != repeats[case]
                or not 0 <= start < end <= ticks):
            raise ValueError(f'invalid sample {row}')
        batch[worker] = dict(apic=cpu, start=start, end=end)
        if track:
            batch[worker]['apic_after'] = after

    cases = {}
    for case, reps in repeats.items():
        rounds = []
        for r in range(ROUNDS):
            batch = batches[case, r]
            if len(batch) != workers:
                raise ValueError(f'missing worker in {case} round {r}')
            starts = [sample['start'] for sample in batch.values()]
            ends = [sample['end'] for sample in batch.values()]
            # Sum completed operations and retain dispatch skew in the denominator.
            elapsed = (max(ends) - min(starts)) * ns / ticks
            rounds.append(dict(samples=[batch[i] for i in range(workers)],
                               elapsed_ns=elapsed, start_skew_ns=(max(starts) - min(starts)) * ns / ticks,
                               common_interval_ns=max(0, min(ends) - max(starts)) * ns / ticks,
                               ops_per_second=1e9 * reps * workers / elapsed))
        cases[case] = dict(operations_per_worker=reps, rounds=rounds,
                           median_ops_per_second=median(r['ops_per_second'] for r in rounds))
    return dict(vcpus=cpus, workers=workers, ticks=ticks, ns=ns, cases=cases)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('log', type=Path)
    parser.add_argument('--cpus', type=int, required=True)
    parser.add_argument('--workers', type=int, required=True)
    parser.add_argument('--family', action='store_true')
    args = parser.parse_args()
    print(json.dumps(parse(args.log.read_text(), args.cpus, args.workers, family=args.family), indent=2))
