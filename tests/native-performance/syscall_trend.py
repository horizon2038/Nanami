"""Compare two pinned syscall runs, keeping each boot and the Linux control."""
import argparse
from datetime import datetime
import hashlib
import json
from pathlib import Path

from compare_syscalls import compare


def timestamp(value):
    instant = datetime.fromisoformat(value)
    if instant.utcoffset() is None or instant.isoformat(timespec='seconds') != value:
        raise ValueError('expected local ISO 8601 seconds with UTC offset')
    return instant


def load(path):
    data = path.read_bytes()
    doc = json.loads(data)
    meta = doc['metadata']
    if (path.name != meta['start'] + '-syscall-benchmark.json' or
            timestamp(meta['start']) > timestamp(meta['finish'])):
        raise ValueError('inconsistent measurement times')
    qemu = meta['qemu']
    cpus = qemu['vcpu_host_affinity']
    if (meta['diagnostics'] or len(set(cpus)) != len(cpus) or len(cpus) != meta['guest_vcpus']
            or qemu['helper_host_affinity'] in cpus or meta['boots_per_mode'] < 2):
        raise ValueError('expected independent pinned boots')
    for mode in ('kvm', 'tcg'):
        group = doc['boots'][mode]
        if set(group) != {'linux', 'isolated', 'utd'} or compare(group) != doc['comparisons'][mode]:
            raise ValueError('inconsistent boot summaries')
        for system, boots in group.items():
            if len(boots) != meta['boots_per_mode']:
                raise ValueError('wrong boot count')
            for i, boot in enumerate(boots, 1):
                if (boot['guest_apic_id'] != qemu['guest_benchmark_cpu'] or
                        boot['placement_checks'] != 62 or boot['warmup_per_case'] != 48 or
                        len(boot['samples']) != 31 or 'timer_floor' not in boot['samples']):
                    raise ValueError('missing placement or benchmark row')
                if mode == 'kvm':
                    hz = qemu['kvm_tsc_hz']
                    if (type(hz) is not int or hz <= 0 or boot['kvm_tsc_hz'] != hz or
                            qemu['kvm_tsc_hz_by_boot'][f'{system}-kvm-{i}'] != hz):
                        raise ValueError('inconsistent KVM TSC')
    source = dict(file=path.name, sha256=hashlib.sha256(data).hexdigest(), commit=meta['nanami'])
    return doc, source


def checked_payloads(x, y, audit):
    status = {}
    for file, record in audit.get('artifacts', {}).items():
        old, new = record['control'], record['trial']
        def digest(run):
            return run['alpha_sha256'] if file == 'alpha' else run['sha256'][file]
        if (old['sha256'], new['sha256']) != (digest(x), digest(y)):
            raise ValueError('unrelated payload audit for ' + file)
        status[file] = bool(old['loads'] and old['entry'] == new['entry'] and
                            old['loads'] == new['loads'])
    if x['sha256']['kernel.elf'] != y['sha256']['kernel.elf'] and not status.get('kernel.elf'):
        raise ValueError('different kernel.elf without matching entry and load ranges')
    return status


def check_inputs(a, b, audit):
    x, y = a['metadata'], b['metadata']
    if timestamp(x['finish']) > timestamp(y['start']):
        raise ValueError('overlapping or reversed runs')
    for field in ('schema_version', 'method'):
        if a[field] != b[field]:
            raise ValueError('different ' + field)
    for field in ('host', 'host_cpu', 'qemu', 'guest_vcpus', 'workload_threads',
                  'A9N', 'spencer', 'boots_per_mode', 'placement', 'backing', 'build'):
        if x[field] != y[field]:
            raise ValueError('different ' + field)
    for file in ('kernelPeriodic', 'syscall-latency', 'latency.dat', 'boot81', 'launch-81', 'paper.img'):
        if x['sha256'][file] != y['sha256'][file]:
            raise ValueError('different ' + file)
    return checked_payloads(x, y, audit)


def report(before, after, audit=None):
    (a, old), (b, new) = load(before), load(after)
    raw = audit.read_bytes() if audit else None
    payloads = check_inputs(a, b, json.loads(raw) if raw is not None else {})
    result = dict(before=old, after=new, vcpus=a['metadata']['guest_vcpus'],
                  audit_sha256=hashlib.sha256(raw).hexdigest() if raw else None,
                  entry_and_load_ranges_match=payloads,
                  method='Median of per-boot medians in ns. Lower is better. Positive change means '
                         'slower. Review changes exceeding 10% in either direction, including '
                         'control drift. These flags do not establish statistical significance. '
                         'Whole-build comparison. Changes may include independent link differences.',
                  changes={})
    for mode in ('kvm', 'tcg'):
        changes = result['changes'][mode] = {}
        if a['comparisons'][mode].keys() != b['comparisons'][mode].keys():
            raise ValueError('different case names')
        for name, row in a['comparisons'][mode].items():
            case = changes[name] = {}
            for system, start in row['median_ns'].items():
                end = b['comparisons'][mode][name]['median_ns'][system]
                left, right = [[run['samples'][name] for run in d['boots'][mode][system]]
                               for d in (a, b)]
                if len({s['n'] for s in left + right}) != 1 or min(start, end) <= 0:
                    raise ValueError('inconsistent samples')
                ratio = end / start
                case[system] = dict(before_ns=start, after_ns=end,
                                    before_boot_ns=[s['ns']['median'] for s in left],
                                    after_boot_ns=[s['ns']['median'] for s in right],
                                    delta_pct=round(100 * (ratio - 1), 3),
                                    review=ratio < .90 or ratio > 1.10)
    return result


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('before', type=Path)
    parser.add_argument('after', type=Path)
    parser.add_argument('--audit', type=Path)
    parser.add_argument('--output', required=True, type=Path)
    args = parser.parse_args()
    data = report(args.before, args.after, args.audit)
    text = json.dumps(data, allow_nan=False, indent=2)
    if json.loads(text) != data:
        raise ValueError('invalid trend JSON')
    with args.output.open('x') as out:
        out.write(text + '\n')
    for mode, cases in data['changes'].items():
        for name, systems in cases.items():
            if any(item['review'] for item in systems.values()):
                print(mode, name, {s: v['delta_pct'] for s, v in systems.items()})
