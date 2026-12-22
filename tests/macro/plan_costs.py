"""Check whether a faster command also reduces elapsed time through final sync."""
import argparse
import json
from pathlib import Path

from analyze import ALTER, LINUX, describe, median_interval
from pool import BLOCK, pool
from result_time import result_path


def boot_costs(boot, events):
    samples = boot['samples']
    if len(samples) != len(events) or not events:
        raise ValueError('missing command intervals')
    timed = [i for i,e in enumerate(events) if e['phase']=='timed']
    if (boot['status']!='completed' or not all(t['valid'] for t in boot['trials'])
            or sorted(t['index'] for t in boot['trials'])!=timed):
        raise ValueError('failed trial')
    # Use the host clock throughout. BEGIN/END pairs never overlap on this
    # channel. The time outside pairs includes protocol work and final sync.
    total = boot['done_monotonic_ns'] - boot['ready_monotonic_ns']
    phases = dict(setup_ns=0, warmup_ns=0, measured_ns=0, verify_ns=0)
    for i, (event, sample) in enumerate(zip(events, samples, strict=True)):
        ns = sample['host_elapsed_ns']
        if (sample['index'] != i or ns <= 0 or sample['errors'] or
                sample.get('unsupported') or sample['exit_code'] != 0):
            raise ValueError('invalid event')
        key = event['phase']
        if key == 'timed':
            key = 'warmup' if event['warmup'] else 'measured'
        elif key not in ('setup', 'verify'):
            raise ValueError('unknown event phase')
        phases[key + '_ns'] += ns
    outside = total - sum(phases.values())
    if outside < 0 or not phases['measured_ns']:
        raise ValueError('inconsistent host clocks')
    disk, = [entry['stats'] for entry in boot['blockstats'] if entry['device'] == 'disk']
    if (any(type(disk.get(key)) is not int or disk[key] < 0 for key in BLOCK)
            or any(v for k, v in disk.items() if k.startswith(('invalid_', 'failed_')))):
        raise ValueError('missing or failed device operation')
    return dict(through_sync_ns=total, outside_commands_ns=outside, **phases,
                **{'boot_' + k: disk[k] for k in BLOCK})


def collect(records, system):
    rows = []
    for doc in records:
        boots = [b for b in doc['boots'] if b['system'] == system]
        n = len(boots)
        if (not n or any(case['boots'] != n for case in doc['workloads'].values())
                or sorted(b['pair'] for b in boots) != list(range(n))):
            raise ValueError('missing or duplicated boot pair')
        for b in boots:
            rows.append(dict(run_id=doc['metadata']['run_id'], pair=b['pair'],
                             values=boot_costs(b, doc['events'])))
    metrics = {}
    for metric in rows[0]['values']:
        values = [r['values'][metric] for r in rows]
        metrics[metric] = dict(**describe(values), median_ci95=median_interval(values))
    return dict(boots=rows, metrics=metrics)


def report(record, directory):
    def source(run_id):
        data = json.loads(result_path(directory, run_id).read_bytes())
        if data['metadata']['run_id'] != run_id:
            raise ValueError('wrong run ID')
        return data
    if record['excluded'] or 'independent' in record:
        raise ValueError('whole-plan comparison requires complete plans')
    arms = [[source(run) for run in ids] for ids in record['runs']]
    if pool(*arms) != record:
        raise ValueError('stale aggregate')
    systems = {}
    for system in (LINUX, ALTER):
        a, b = [collect(arm, system) for arm in arms]
        x, y = [arm['metrics']['through_sync_ns']['median'] for arm in (a, b)]
        systems[system] = dict(before=a, after=b, through_sync_delta_pct=100 * (y / x - 1))
    return dict(runs=record['runs'], revisions=record['revisions'], diagnostic=record['diagnostic'],
                method='Lower elapsed time is better. One observation per boot from READY through '
                       'DONE after sync, in host monotonic ns. Command intervals use host BEGIN '
                       'and END receipts. Warm-up setup and verification count in their respective '
                       'phases. The remainder includes protocol work and final sync. Device totals '
                       'include boot before READY. Device times may overlap. Diagnostic records '
                       'include observation overhead. Medians of phases need not sum.',
                systems=systems)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('comparison', type=Path)
    parser.add_argument('--bench', required=True, type=Path)
    parser.add_argument('--output', required=True, type=Path)
    args = parser.parse_args()
    result = report(json.loads(args.comparison.read_bytes()), args.bench)
    raw = json.dumps(result, indent=2, allow_nan=False)
    if json.loads(raw) != result:
        raise ValueError('invalid report')
    with args.output.open('x') as out:
        out.write(raw + '\n')
    for system, data in result['systems'].items():
        print(system, 'through sync (ms)',
              *[round(data[k]['metrics']['through_sync_ns']['median']/1e6, 2)
                for k in ('before', 'after')], round(data['through_sync_delta_pct'], 2), '%')
