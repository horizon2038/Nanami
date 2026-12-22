"""Recheck the pinned KVM ABBA and BAAB repeats without pooling the Linux reference."""
import argparse
import hashlib
import json
import math
from pathlib import Path
from statistics import median

from syscall_trend import timestamp


ORDER = 'abbabaab'
MODES = ['utd', 'isolated']


def check_sample(sample, rate, guest_rate):
    counts = sample['tsc_ticks']
    n = sample['n']
    if (type(n) is not int or n < 1 or set(counts) != {'min','max','median','mean','p95','p99'}
            or (counts['p99'] is None) != (n < 1000)):
        raise ValueError('invalid sample size or percentiles')
    ranks = [counts[k] for k in ('min','median','p95','p99','max')
             if k != 'p99' or n >= 1000]
    if (any(type(v) is not int or v < 0 for v in ranks) or ranks != sorted(ranks)
            or not ranks[0] <= counts['mean'] <= ranks[-1]):
        raise ValueError('invalid TSC distribution')
    for field, frequency in [('ns',rate),('guest_ns',guest_rate)]:
        expected = {k: None if v is None else round(v / frequency, 3) for k, v in counts.items()}
        if sample[field] != expected:
            raise ValueError('incorrect TSC conversion in ' + field)


def clock(boot, hz):
    result = boot['result']
    ticks, ns = result['calibration_ticks'], result['calibration_ns']
    rate = hz / 1e9
    if (ticks <= 0 or ns <= 0 or result['tsc_ticks_per_ns'] != round(rate, 8)
            or result['guest_tsc_ticks_per_ns'] != round(ticks / ns, 8)):
        raise ValueError('inconsistent TSC calibration')
    for sample in result['samples'].values():
        check_sample(sample, rate, ticks / ns)
    return dict(position=boot['position'], mode=boot['mode'], arm=boot['arm'],
                launcher_seconds=(timestamp(boot['finish']) - timestamp(boot['start'])).total_seconds(),
                calibration_ns=ns, guest_rate_error_ppm=1e6 * (ticks / ns / rate - 1))


def paired(values, order=ORDER):
    if (order not in (ORDER, ORDER[::-1]) or len(values) != len(order)
            or not all(math.isfinite(x) and x > 0 for x in values)):
        raise ValueError('missing or invalid boot medians')
    ratios = []
    for i in range(0, len(order), 2):
        pair = dict(zip(order[i:i+2], values[i:i+2], strict=True))
        ratios.append(pair['b'] / pair['a'])
    groups = {a: [v for arm, v in zip(order, values, strict=True) if arm == a] for a in 'ab'}
    before, after = (median(groups[arm]) for arm in 'ab')
    return (dict(boots_ns=groups, before=before, after=after, ratio=after / before),
            dict(chronological_ns=values, paired_ratios=ratios,
                 faster_pairs=sum(r < 1 for r in ratios), median_paired_ratio=median(ratios),
                 before_ns=before, after_ns=after, delta_pct=100 * (after / before - 1),
                 review=after / before > 1.10 or after / before < .90))


def verify_source(doc, source):
    """Identify which original service binaries the supplemental run reused."""
    raw = source.read_bytes()
    if source.name != doc['source'] or hashlib.sha256(raw).hexdigest() != doc['source_sha256']:
        raise ValueError('unexpected crossover source')
    prior = json.loads(raw)
    check(prior)
    if doc['components']['run'] != prior['start']:
        raise ValueError('unrelated input manifest')
    fixed = prior['arms']['a']
    identical = {}
    for label,arm in doc['arms'].items():
        original = prior['arms'][label]
        if (arm['base_commit'] != fixed['nanami'] or arm['alpha_sha256'] != fixed['alpha_sha256']
                or arm['sha256'].keys() != fixed['sha256'].keys()
                or any(arm['sha256'][k] != digest for k,digest in fixed['sha256'].items()
                       if k not in ('guest.img','alter-linux'))):
            raise ValueError('different boot service or benchmark fixture')
        identical[label] = (arm['nanami'] == original['nanami'] and
                            arm['loaded']['alter-linux'] == original['loaded']['alter-linux'])
        build = arm.get('alter_only')
        if build is None and not identical[label]:
            raise ValueError('different Alter/Linux build without rebuild provenance')
        if build is not None and build['revision'] != arm['nanami']:
            raise ValueError('unmatched service build revision')
    return dict(source=source.name,source_sha256=doc['source_sha256'],
                fixed_service_revision=fixed['nanami'],same_alter_binary=identical)


def compare_replay(doc, source):
    """Compare two independently validated runs without pooling their timings."""
    raw = source.read_bytes()
    if source.name != doc['repeat_of'] or hashlib.sha256(raw).hexdigest() != doc['repeat_sha256']:
        raise ValueError('unexpected repeat source')
    prior = json.loads(raw)
    first = check(prior)
    second = check(doc)
    if (prior['order'] != doc['order'][::-1] or timestamp(prior['finish']) > timestamp(doc['start'])
            or any(first[k] != second[k] for k in ('host_cpus','controller_cpus','helper_cpu',
                                                    'revisions','kvm_tsc_hz'))):
        raise ValueError('expected the reverse order on the same machine')
    for arm in 'ab':
        a,b = prior['arms'][arm], doc['arms'][arm]
        if (any(a[key] != b[key] for key in ('qemu','spencer','A9N','Nun','a9nloader-rs','host',
                                             'host_cpu','build','backing','placement','loaded'))
                or a.get('esp_sha256') != b.get('esp_sha256')
                or a['sha256'].keys() != b['sha256'].keys()
                or any(v != b['sha256'][k] for k,v in a['sha256'].items() if k != 'guest.img')):
            raise ValueError('repeat changed a binary, platform or workload')
    return dict(source=source.name, sha256=doc['repeat_sha256'], identical_binaries=True,
                order=[prior['order'], doc['order']])


def check(doc):
    if (doc['status'] != 'completed' or doc['accel'] != 'kvm' or doc['order'] not in (ORDER, ORDER[::-1])
            or doc['modes'] != MODES or len(doc['boots']) != 2 * len(ORDER)):
        raise ValueError('expected all sixteen boots')
    a, b = (doc['arms'][key] for key in 'ab')
    if (a['nanami'] == b['nanami'] or any(a[k] != b[k] for k in
            ('qemu', 'spencer', 'A9N', 'Nun', 'a9nloader-rs', 'placement', 'build', 'backing',
             'workload_threads', 'guest_vcpus', 'boots_per_mode', 'host', 'host_cpu'))):
        raise ValueError('incompatible revisions or machines')
    cpus = a['qemu']['vcpu_host_affinity']
    if (len(set(cpus)) != 4 or len(cpus) != 4 or a['qemu']['helper_host_affinity'] in cpus
            or a['guest_vcpus'] != 4 or a['boots_per_mode'] != 4 or a['workload_threads'] != 1):
        raise ValueError('wrong CPU topology')
    for k in ('kernelPeriodic', 'syscall-latency', 'latency.dat', 'boot81', 'launch-81', 'paper.img'):
        if a['sha256'][k] != b['sha256'][k]:
            raise ValueError('different input ' + k)
    matching = {}
    for key in a['loaded'].keys() | b['loaded'].keys():
        for arm in (a, b):
            sha = arm['alpha_sha256'] if key == 'alpha' else arm['sha256'][key]
            if not arm['loaded'][key]['loads'] or arm['loaded'][key]['sha256'] != sha:
                raise ValueError('inconsistent binary ' + key)
        matching[key] = all(a['loaded'][key][k] == b['loaded'][key][k] for k in ('entry', 'loads'))
    if not matching['kernel.elf'] or matching != doc['entry_and_load_ranges_match']:
        raise ValueError('different kernel or inconsistent load records')
    if 'components' in doc:
        inputs = doc['components']['sha256']
        stable = ('posix_server','negoto','alter','ext2_server')
        if (doc['components']['owner'] != 'nanami-verified-crossover'
                or set(matching) != {'alpha','kernel.elf','alter-linux',*stable}
                or any(a['sha256'][name] != inputs['a-'+name] for name in stable)
                or inputs['syscall-latency'] != a['sha256']['syscall-latency']
                or any(flag != (name != 'alter-linux') for name, flag in matching.items())
                or a['alpha_sha256'] != b['alpha_sha256']
                or a['sha256'].keys() != b['sha256'].keys()
                or {k for k, v in a['sha256'].items() if v != b['sha256'][k]} != {'guest.img', 'alter-linux'}
                or any(r['base_commit'] != a['nanami'] or r['esp_sha256'] != inputs['esp.bin']
                       or r['sha256']['alter-linux'] != inputs[k + '-alter-linux']
                       for k, r in doc['arms'].items())):
            raise ValueError('unmatched service comparison')
    prior = timestamp(doc['start'])
    hz = doc['boots'][0]['manifest']['kvm_tsc_hz']
    if type(hz) is not int or hz <= 0:
        raise ValueError('missing KVM TSC')
    groups = {m: [] for m in MODES}
    cases = None
    clocks = []
    for i, boot in enumerate(doc['boots']):
        index = i // 2
        mode = MODES[(i % 2) ^ (index % 2)]
        arm = doc['order'][index]
        image = doc['arms'][arm]['sha256']['guest.img']
        controller = boot['manifest']['affinity']
        args = boot['manifest']['args']
        if 'alter_only' in a:
            if (boot['manifest'].get('vcpu_pins') != {str(i):c for i,c in enumerate(cpus)}
                    or boot['manifest'].get('pins_checked_after') is not True):
                raise ValueError('unverified vCPU pinning')
        if (not controller or set(controller).intersection([*cpus,a['qemu']['helper_host_affinity']])
                or controller != doc['boots'][0]['manifest']['affinity']
                or any(args.count(flag) != 1 or args[args.index(flag)+1:args.index(flag)+2] != [value]
                       for flag,value in [('-cpu','host'),('-accel','kvm'),('-m','4G'),
                                          ('-smp','4,sockets=1,cores=4,threads=1')])):
            raise ValueError('inconsistent launcher arguments or overlapping CPU assignment')
        if ((boot['position'], boot['arm'], boot['mode']) != (index, arm, mode)
                or boot['status'] != 'completed' or boot['exit'] != 0
                or boot['manifest']['image_sha256'] != image or boot['manifest']['kvm_tsc_hz'] != hz
                or not prior <= timestamp(boot['start']) <= timestamp(boot['finish'])):
            raise ValueError('wrong order, clock, image or failed boot')
        prior = timestamp(boot['finish'])
        result = boot['result']
        samples = result['samples']
        if (result['kernel'] != 'Nanami Alter/Linux' or result['guest_apic_id'] != 0 or result['placement_checks'] != 62
                or result['warmup_per_case'] != 48 or result['kvm_tsc_hz'] != hz
                or len(samples) != 31 or 'timer_floor' not in samples):
            raise ValueError('incomplete pinned measurement')
        if cases is None:
            cases = samples.keys()
        if cases != samples.keys():
            raise ValueError('different benchmark cases')
        clocks.append(clock(boot, hz))
        groups[mode].append(samples)
    if timestamp(doc['finish']) < prior:
        raise ValueError('invalid finish time')
    results = {}
    for mode, group in groups.items():
        rows = results[mode] = {}
        raw = {}
        for case in cases:
            if len({s[case]['n'] for s in group}) != 1:
                raise ValueError('different sample counts')
            raw[case], rows[case] = paired([s[case]['ns']['median'] for s in group],doc['order'])
        if raw != doc['measurements'][mode]:
            raise ValueError('stale measurements')
    return dict(start=doc['start'], order=doc['order'], revisions=[a['nanami'], b['nanami']], kvm_tsc_hz=hz,
                host_cpus=cpus, controller_cpus=controller, helper_cpu=a['qemu']['helper_host_affinity'],
                entry_and_load_ranges_match=matching, results=results, clocks=clocks,
                method='KVM only, no Linux guest in this supplemental crossover. Lower ns is better. '
                       'Four boot medians per build and mode. Consecutive A/B or B/A boots within '
                       'each mode form the four paired ratios. Review absolute changes above 10%. '
                       'Independent links and the small boot count limit attribution.')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('source', type=Path)
    parser.add_argument('--original', type=Path, help='verify the source of a service-only crossover')
    parser.add_argument('--repeat-of', type=Path, help='verify identical binaries and reversed order')
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    raw = args.source.read_bytes()
    data = json.loads(raw)
    report = check(data)
    if args.original:
        report['original'] = verify_source(data,args.original)
    if args.repeat_of:
        report['repeat'] = compare_replay(data,args.repeat_of)
    elif 'repeat_of' in data:
        parser.error('--repeat-of is required for a matched repeat')
    report.update(source=args.source.name, source_sha256=hashlib.sha256(raw).hexdigest())
    data = json.dumps(report, allow_nan=False, indent=2)
    if json.loads(data) != report:
        raise ValueError('invalid report')
    with args.output.open('x') as f:
        f.write(data+'\n')
    for mode, rows in report['results'].items():
        for key, row in rows.items():
            if row['review'] or key.startswith('mmap_anon'):
                print(mode, key, round(row['delta_pct'], 2), '%', row['faster_pairs'], 'faster pairs')
