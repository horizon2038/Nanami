"""Decode completed Alter fork phases from a pinned KVM diagnostic boot."""
import argparse
import hashlib
import json
from pathlib import Path
import re
from statistics import median

PHASES = ('setup', 'stop', 'views', 'create', 'registers', 'install',
          'tid', 'files', 'mappings', 'resume')
RECORD = re.compile(r'\[\s*alter\.fork\] ' + ' '.join(
    key + r'=([0-9]+)' for key in ('parent', 'child', *PHASES)))


def summarize(doc, parent, warmup, samples):
    if doc['status'] != 'completed' or doc['diagnostics'] is not True:
        raise ValueError('expected a completed diagnostic boot')
    hz = doc['manifest']['kvm_tsc_hz']
    if type(hz) is not int or hz <= 0:
        raise ValueError('missing KVM counter frequency')
    if parent <= 0 or warmup < 0 or samples <= 0:
        raise ValueError('invalid sample selection')
    rows = []
    for line in doc['worker']:
        if 'alter.fork' not in line:
            continue
        match = RECORD.fullmatch(line.strip())
        if not match:
            raise ValueError('malformed fork record')
        pid, child, *ticks = map(int, match.groups())
        if not pid or not child or pid == child or not sum(ticks):
            raise ValueError('invalid fork identifiers or clock')
        if pid == parent:
            rows.append(dict(zip((*PHASES, 'total'), (*ticks, sum(ticks)), strict=True)))
    if len(rows) != warmup + samples:
        raise ValueError(f'expected {warmup + samples} fork records, found {len(rows)}')
    timed = rows[warmup:]
    # Each total is a sum from one fork. The medians of the intervals
    # generally do not sum to the median of their totals.
    return dict(parent=parent, warmup=warmup, samples=samples, tsc_hz=hz,
                median_us={name: median(row[name] for row in timed) * 1e6 / hz
                           for name in timed[0]})


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('boot', type=Path)
    parser.add_argument('--parent', type=int, required=True)
    parser.add_argument('--warmup', type=int, default=0)
    parser.add_argument('--samples', type=int, required=True)
    args = parser.parse_args()
    data = args.boot.read_bytes()
    result = summarize(json.loads(data), args.parent, args.warmup, args.samples)
    result.update(boot=args.boot.name, sha256=hashlib.sha256(data).hexdigest())
    print(json.dumps(result, indent=2, allow_nan=False))
