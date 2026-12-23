"""Check whether a faster command also reduces elapsed time through final sync."""
import argparse
import json
from pathlib import Path
from statistics import correlation

from analyze import ALTER, LINUX, describe, median_interval
from pool import BLOCK, measurements, pool
from result_time import result_path


DEVICE_COUNTS = ('rd_bytes', 'wr_bytes', 'rd_operations', 'wr_operations', 'flush_operations')


def device_phases(boot, events, disk):
    """Reconcile additive QMP counters. Latencies of overlapping requests can overlap."""
    values = {phase + '_' + k: 0 for phase in ('setup', 'warmup', 'measured', 'verify')
              for k in DEVICE_COUNTS}
    for sample, event in zip(boot['samples'], events, strict=True):
        counts = sample.get('disk', {})
        if (any(type(counts.get(k)) is not int or counts[k] < 0 for k in BLOCK)
                or any(v for k, v in counts.items() if k.startswith(('invalid_', 'failed_')))):
            raise ValueError('invalid command device counters')
        phase = command_phase(event)
        for k in DEVICE_COUNTS:
            values[phase + '_' + k] += counts[k]
    for k in DEVICE_COUNTS:
        other = disk[k] - sum(s['disk'][k] for s in boot['samples'])
        if other < 0:
            raise ValueError('command counters exceed the whole boot')
        values['other_' + k] = other
    return values


def command_phase(event):
    if event['phase'] == 'timed':
        return 'warmup' if event['warmup'] else 'measured'
    if event['phase'] not in ('setup', 'verify'):
        raise ValueError('unknown event phase')
    return event['phase']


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
        phases[command_phase(event) + '_ns'] += ns
    outside = total - sum(phases.values())
    if outside < 0 or not phases['measured_ns']:
        raise ValueError('inconsistent host clocks')
    disk, = [entry['stats'] for entry in boot['blockstats'] if entry['device'] == 'disk']
    if (any(type(disk.get(key)) is not int or disk[key] < 0 for key in BLOCK)
            or any(v for k, v in disk.items() if k.startswith(('invalid_', 'failed_')))):
        raise ValueError('missing or failed device operation')
    device = device_phases(boot, events, disk) if any('disk' in s for s in samples) else {}
    return dict(through_sync_ns=total, outside_commands_ns=outside, **phases, **device,
                **{'boot_' + k: disk[k] for k in BLOCK})


def command_io(boot, events):
    """Sum transfers by phase, keeping latency samples limited to measured trials."""
    if not any('disk' in row for row in boot['samples']):
        return {}
    groups = {}
    phases = {}
    for sample, event in zip(boot['samples'], events, strict=True):
        name, phase = event['workload'], command_phase(event)
        totals = phases.setdefault(name, {}).setdefault(phase, dict.fromkeys(DEVICE_COUNTS, 0))
        for key in DEVICE_COUNTS:
            totals[key] += sample['disk'][key]
        if phase == 'measured':
            groups.setdefault(name, []).append(sample)
    if phases.keys() != groups.keys():
        raise ValueError('workload has no measured device window')
    result = {}
    for name, samples in groups.items():
        volumes = {}
        for row in samples:
            key = tuple(row['disk'][k] for k in DEVICE_COUNTS)
            volumes.setdefault(key, []).append(row['index'])
        elapsed = [row['elapsed_ns'] for row in samples]
        flush = [row['disk']['flush_total_time_ns'] for row in samples]
        # Each point is one timed command. A constant or short series does
        # not identify a correlation. Keep all its volumes and timings.
        varied = len(elapsed) >= 3 and len(set(elapsed)) > 1 and len(set(flush)) > 1
        result[name] = dict(
            phase_totals=phases[name],
            volumes=[dict(counts=dict(zip(DEVICE_COUNTS, key, strict=True)), indices=ids)
                     for key, ids in volumes.items()],
            guest_ns=describe(elapsed), flush_ns=describe(flush),
            guest_flush_pearson_r=correlation(elapsed, flush) if varied else None)
    return result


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
                             values=boot_costs(b, doc['events']),
                             command_io=command_io(b, doc['events'])))
    if any(row['values'].keys() != rows[0]['values'].keys() for row in rows):
        raise ValueError('mixed device counter coverage')
    metrics = {}
    for metric in rows[0]['values']:
        values = [r['values'][metric] for r in rows]
        metrics[metric] = dict(**describe(values), median_ci95=median_interval(values))
    return dict(boots=rows, metrics=metrics)


def timing(records):
    """Report whole-boot disk traffic from one arm of a timing experiment."""
    from audit_boots import related, replay
    from analyze import summary
    if not records:
        raise ValueError('no timing records')
    first = records[0]
    base = first['metadata']
    ids = []
    for doc in records:
        meta = doc['metadata']
        if (doc['status'] != 'completed' or meta['phase'] == 'profile' or 'profile' in meta
                or any('disk' in sample for boot in doc['boots'] for sample in boot['samples'])
                or not replay(doc)['valid'] or not doc['workloads']
                or not all(row['eligible'] for row in summary(doc).values())
                or not all(b['affinity_verified'] for b in doc['boots'])):
            raise ValueError('expected complete, validated timing runs')
        match = related(first, doc)
        if (not match or not match['same_binaries'] or match['same_alter_load'] is False
                or meta['run_id'] in ids or meta['scripts'] != base['scripts']
                or meta.get('build_bundle', {}).get('components') !=
                   base.get('build_bundle', {}).get('components')):
            raise ValueError('duplicate or incompatible timing runs')
        ids.append(meta['run_id'])
    systems = {system: collect(records, system) for system in (LINUX, ALTER)}
    ratios = {}
    for key in ['through_sync_ns', *('boot_' + k for k in DEVICE_COUNTS)]:
        linux, alter = (systems[s]['metrics'][key]['median'] for s in (LINUX, ALTER))
        ratios[key] = alter / linux if linux else None
    return dict(runs=ids, revision=base['commit'], phase=base['phase'], diagnostic=False,
                accel=first['environment']['accel'], cpus=first['environment']['cpus'],
                plan_sha256=base['plan_sha256'], binaries=base['binaries'],
                method='One observation per boot. Virtual disk totals include startup, '
                       'setup, warmup, verification and final sync. Host elapsed time spans '
                       'READY to DONE in ns. Lower is better. Ratios divide the Alter/Linux '
                       'median by the Linux median and are null for a zero denominator.',
                systems=systems, relative_to_linux=ratios)


def single(doc):
    """Reconcile one paired QMP profile without introducing a second revision."""
    from audit_boots import replay
    meta = doc['metadata']
    if (doc['status'] != 'completed' or meta['phase'] != 'profile' or
            not meta.get('profile') or not replay(doc)['valid']):
        raise ValueError('expected a complete replayable paired profile')
    if not all('disk' in s for b in doc['boots'] for s in b['samples']):
        raise ValueError('missing command device windows')
    systems = {}
    for system in (LINUX, ALTER):
        data = collect([doc], system)
        data['workloads'] = {name: measurements([doc], system, name, True)
                             for name in doc['workloads']}
        systems[system] = data
    return dict(run_id=meta['run_id'], revision=meta['commit'], profile=meta['profile'],
                diagnostic=True, accel=doc['environment']['accel'], cpus=doc['environment']['cpus'],
                method='One paired diagnostic, including observer overhead. Timed commands '
                       'exclude warm-ups and use equal boot weights. Durations in ns, lower '
                       'is better. QMP snapshots at host receipt of BEGIN and END can miss '
                       'early I/O or include background work. Device times can overlap. '
                       'Never subtract them from wall time. Command volumes retain all timed '
                       'indices. Flush correlations describe individual boots only. Host '
                       'totals run from READY through sync and DONE. Device totals include '
                       'boot before READY. Other device counts include all unsampled work.',
                systems=systems)


def report(record, directory):
    def source(run_id):
        data = json.loads(result_path(directory, run_id).read_bytes())
        if data['metadata']['run_id'] != run_id:
            raise ValueError('wrong run ID')
        from audit_boots import replay
        if not replay(data)['valid']:
            raise ValueError('incomplete or inconsistent boot record')
        return data
    if record['excluded'] or 'independent' in record:
        raise ValueError('whole-plan comparison requires complete plans')
    arms = [[source(run) for run in ids] for ids in record['runs']]
    if pool(*arms) != record:
        raise ValueError('stale aggregate')
    systems = {}
    for system in (LINUX, ALTER):
        a, b = [collect(arm, system) for arm in arms]
        if a['metrics'].keys() != b['metrics'].keys():
            raise ValueError('mixed device counter coverage')
        x, y = [arm['metrics']['through_sync_ns']['median'] for arm in (a, b)]
        systems[system] = dict(before=a, after=b, through_sync_delta_pct=100 * (y / x - 1))
    return dict(runs=record['runs'], revisions=record['revisions'], diagnostic=record['diagnostic'],
                method='Lower elapsed time is better. One observation per boot from READY through '
                       'DONE after sync, in host monotonic ns. Command intervals use host BEGIN '
                       'and END receipts. Warm-up setup and verification count in their respective '
                       'phases. The remainder includes protocol work and final sync. Device totals '
                       'include boot before READY. With QMP per command, other device counts '
                       'cover boot and activity outside the sampled windows including final sync. '
                       'Each command_io entry groups all timed indices in one boot by QMP counts. '
                       'Pearson r describes association between guest elapsed time and QMP flush '
                       'time within that boot. Counters can include unrelated concurrent I/O. '
                       'Device times may overlap. Diagnostic records '
                       'include observation overhead. Medians of phases need not sum.',
                systems=systems)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('comparison', type=Path)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument('--bench', type=Path, help='resolve original runs for a pool.py comparison')
    mode.add_argument('--single', action='store_true', help='read one paired QMP profile')
    mode.add_argument('--timing', nargs='*', type=Path, metavar='MORE',
                      help='read a normal timing run and optional repeats of the same build')
    parser.add_argument('--output', required=True, type=Path)
    args = parser.parse_args()
    record = json.loads(args.comparison.read_bytes())
    if args.timing is not None:
        result = timing([record, *(json.loads(p.read_bytes()) for p in args.timing)])
    else:
        result = single(record) if args.single else report(record, args.bench)
    raw = json.dumps(result, indent=2, allow_nan=False)
    if json.loads(raw) != result:
        raise ValueError('invalid report')
    with args.output.open('x') as out:
        out.write(raw + '\n')
    for system, data in result['systems'].items():
        if args.timing is not None:
            metrics = data['metrics']
            print(system, 'reads', metrics['boot_rd_operations']['median'],
                  'bytes read', metrics['boot_rd_bytes']['median'],
                  'through sync (ms)', round(metrics['through_sync_ns']['median']/1e6, 2))
            continue
        if result['diagnostic']:
            groups = [data] if args.single else [data[k] for k in ('before','after')]
            print(system, 'whole boot QMP', ' -> '.join(
                f"{group['metrics']['boot_rd_operations']['median']} reads, "
                f"{group['metrics']['boot_rd_bytes']['median']} bytes read, "
                f"{group['metrics']['boot_wr_bytes']['median']} bytes written"
                for group in groups))
            continue
        print(system, 'through sync (ms)',
              *[round(data[k]['metrics']['through_sync_ns']['median']/1e6, 2)
                for k in ('before', 'after')], round(data['through_sync_delta_pct'], 2), '%')
