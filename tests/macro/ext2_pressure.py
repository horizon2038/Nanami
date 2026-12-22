"""Reconcile ext2 pressure snapshots with whole-boot disk counters."""
import argparse
import json
from pathlib import Path
import re

from analyze import ALTER, describe
from audit_boots import replay
from plan_costs import boot_costs


TAG = '[ext2.pressure]'
FIELDS = ('bytes', 'need', 'data', 'meta', 'released', 'submitted', 'pending')
RECORD = re.compile(' '.join(f'{key}=([0-9]+)' for key in FIELDS))


def snapshot(line):
    # A service name can precede the marker. Do not silently consume a
    # partial or interleaved line, or treat it as a zero count.
    _, marker, payload = line.partition(TAG)
    match = RECORD.fullmatch(payload.strip())
    if not marker or not match:
        raise ValueError('malformed pressure record')
    row = dict(zip(FIELDS, map(int, match.groups()), strict=True))
    dirty = row['data'] + row['meta']
    if (row['bytes'] not in (1024, 2048, 4096) or not row['need'] or not dirty
            or row['released'] > row['data'] or max(row['submitted'], row['pending']) > dirty):
        raise ValueError('inconsistent pressure counts')
    row['dirty_bytes'] = dirty * row['bytes']
    row['released_bytes'] = row['released'] * row['bytes']
    return row


def shape(lines):
    rows = [snapshot(line) for line in lines]
    if not rows or len({r['bytes'] for r in rows}) != 1:
        raise ValueError('missing snapshots or mixed block sizes')
    data = sum(r['data'] for r in rows)
    released = sum(r['released'] for r in rows)
    return dict(observations=len(rows), block_bytes=rows[0]['bytes'],
                with_released_data=sum(r['released'] > 0 for r in rows),
                released_share_of_data=released/data if data else None,
                counts={key:describe([r[key] for r in rows]) for key in rows[0] if key!='bytes'})


def report(doc):
    meta = doc['metadata']
    build = meta.get('ext2_build', {})
    source = build.get('source', {})
    if (doc['status'] != 'completed' or meta['phase'] != 'profile'
            or not meta.get('profile', {}).get('ext2_pressure')
            or not build.get('sha256') or build['sha256'] != meta['binaries']['ext2-server']
            or build.get('commit') != meta['commit'] or source.get('base') != meta['base_commit']
            or any(source.get(k) != build[k] for k in ('sha256', 'commit'))
            or not replay(doc)['valid']):
        raise ValueError('expected a verified paired ext2 pressure profile')
    boots = []
    for boot in doc['boots']:
        io = boot_costs(boot, doc['events'])
        row = dict(system=boot['system'], pair=boot['pair'],
                   device={k:v for k,v in io.items() if k.startswith('boot_')})
        if boot['system'] == ALTER:
            row['pressure'] = shape(boot.get('ext2_pressure', []))
        elif 'ext2_pressure' in boot:
            raise ValueError('unexpected pressure log on Linux')
        boots.append(row)
    return dict(run_id=meta['run_id'], commit=meta['commit'], server_sha256=build['sha256'],
                vcpus=doc['environment']['vcpus'], accel=doc['environment']['accel'],
                method='Whole boot including startup and final sync. Each snapshot precedes '
                       'a pressure flush. Need counts requested blocks including overwrites. '
                       'Released marks dirty data freed without an intervening store. Submitted '
                       'and pending can overlap other counts. Snapshots can repeat a block. '
                       'The share counts observations, not distinct blocks or avoidable writes.',
                boots=boots)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('profile', type=Path)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    record = report(json.loads(args.profile.read_bytes()))
    data = json.dumps(record, indent=2, allow_nan=False)
    if json.loads(data) != record:
        raise ValueError('invalid pressure report')
    with args.output.open('x') as stream:
        stream.write(data + '\n')
