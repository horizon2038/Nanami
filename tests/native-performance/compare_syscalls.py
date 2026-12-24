"""Compare syscall-latency captures from matching VMs or separate physical boots."""
import argparse
import hashlib
import json
from pathlib import Path
import re
from statistics import median


FILE_CASES = {'munmap_file_touched_64k', 'file_map_read_unmap_64k'}
VM_CASES = {'first_write_4096', 'munmap_dirty_4096', 'map_write_unmap_4096'}


def parse(path, *, physical=False, kvm_tsc_hz=None, vm_worker=False, fork_wait=False, file_lifecycle=False):
    raw = path.read_bytes()
    text = raw.decode(errors='replace').replace('\r', '')
    headers = re.findall(r'^COUNTER ticks=(\d+) ns=(\d+) warmup=(\d+) kernel=([^\n]+) release=(\S+)$',
                         text, re.MULTILINE)
    if len(headers) != 1 or text.count('SYSCALL-LATENCY-PASS') != 1 or 'BENCH-ERROR' in text:
        raise ValueError(f'incomplete run in {path}')
    ticks, ns, warm, kernel, release = headers[0]
    if not int(ticks) or not int(ns) or int(warm) != 48:
        raise ValueError(f'invalid calibration or warmup in {path}')
    guest_frequency = int(ticks) / int(ns)
    frequency = guest_frequency
    if kvm_tsc_hz is not None:
        if physical or type(kvm_tsc_hz) is not int or kvm_tsc_hz <= 0:
            raise ValueError('expected a positive integer KVM TSC frequency in Hz for VM captures')
        frequency = kvm_tsc_hz / 1_000_000_000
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
        def durations(rate):
            return {k: None if v is None else round(v / rate, 3) for k, v in counts.items()}
        samples[name] = dict(n=n, tsc_ticks=counts, ns=durations(frequency))
        if kvm_tsc_hz is not None:
            samples[name]['guest_ns'] = durations(guest_frequency)
    extra = VM_CASES if vm_worker else set()
    if file_lifecycle:
        extra = extra | FILE_CASES
    if fork_wait:
        extra = extra | {'fork_and_wait'}
    if (len(samples) != 31 + len(extra) or 'timer_floor' not in samples
            or (VM_CASES | FILE_CASES | {'fork_and_wait'}).intersection(samples) != extra
            or any(samples[key]['n'] != 256 for key in extra)):
        raise ValueError(f'missing benchmark rows in {path}')
    placement = re.findall(r'^PLACEMENT apic=(\d+) checks=(\d+)$', text, re.MULTILINE)
    if 'PLACEMENT ' in text and (len(placement) != 1 or int(placement[0][1]) != 2 * len(samples)):
        raise ValueError(f'incomplete CPU verification in {path}')
    result = dict(capture_sha256=hashlib.sha256(raw).hexdigest(), kernel=kernel, release=release,
                  guest_apic_id=int(placement[0][0]) if placement else None,
                  placement_checks=int(placement[0][1]) if placement else 0,
                  warmup_per_case=int(warm), calibration_ticks=int(ticks), calibration_ns=int(ns),
                  tsc_ticks_per_ns=round(frequency, 8), samples=samples)
    if kvm_tsc_hz is not None:
        result.update(kvm_tsc_hz=kvm_tsc_hz, guest_tsc_ticks_per_ns=round(guest_frequency, 8))
    if physical:
        ids = re.findall(r'^PHYSICAL vendor=([0-9a-f]{24}) signature=([0-9a-f]{8}) '
                         r'topology=([0-9a-f]{8})$', text, re.MULTILINE)
        if len(ids) != 1 or not placement:
            raise ValueError(f'missing physical CPU verification in {path}')
        result['physical_cpu'] = dict(zip(('vendor', 'signature', 'topology'), ids[0]))
    elif re.search(r'^PHYSICAL ', text, re.MULTILINE):
        raise ValueError(f'physical capture in VM inputs: {path}')
    return result


def compare(groups):
    cpus = {(run['guest_apic_id'], tuple(sorted(run.get('physical_cpu', {}).items())))
            for runs in groups.values() for run in runs}
    if len(cpus) != 1:
        raise ValueError('mismatched CPU identity or placement')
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
    parser.add_argument('--file-lifecycle', action='store_true', help='expect both BENCH_FILE_LIFECYCLE rows')
    parser.add_argument('--fork-wait', action='store_true', help='expect the BENCH_FORK_WAIT lifecycle row')
    parser.add_argument('--vm-worker', action='store_true', help='expect the three BENCH_VM_WORKER cases')
    parser.add_argument('--bare-metal', action='store_true',
                        help='compare physical boots only, using --linux, --isolated and --utd')
    systems = ('linux', 'isolated', 'utd')
    inputs = {'kvm': 'kvm_', 'tcg': 'tcg_', 'bare_metal': ''}
    for prefix in inputs.values():
        for system in systems:
            option = (prefix + system).replace('_', '-')
            parser.add_argument(f'--{option}', type=Path, nargs='+')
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
    if args.vm_worker:
        result['method'].update(
            clock='LFENCE/RDTSC/LFENCE around each operation',
            vm_worker='Includes first write, dirty release and the complete map/write/unmap cycle. '
                      'Only the complete cycle includes the zero and write checks.')
    if args.file_lifecycle:
        result['method'].update(
            file_lifecycle='Both file rows map 64 KiB privately and read the first byte. '
                           'The teardown row times only munmap. The complete row includes the byte check.',
            exclusions='Preparation and printing are outside each sample. Composite rows include their internal checks.')
    if args.fork_wait:
        result['method'].update(
            clock='LFENCE/RDTSC/LFENCE around each operation',
            fork_and_wait='Includes fork, child exit, waitpid and matching the returned PID. '
                          'The parent checks the exit status after the sample.',
            exclusions='Preparation and printing are outside each sample. Composite rows include their internal checks.')
    seen = set()
    qemu = result['metadata'].get('qemu', {})
    guest_cpu = qemu.get('guest_benchmark_cpu')
    kvm_tsc_hz = qemu.get('kvm_tsc_hz')
    if kvm_tsc_hz is not None:
        result['method']['calibration'] = (
            'KVM uses the verified virtual TSC frequency in metadata.qemu.kvm_tsc_hz. '
            'guest_ns retains the per-boot CLOCK_MONOTONIC conversion. TCG uses the guest clock.')
    if args.bare_metal:
        hardware = result['metadata'].get('bare_metal', {})
        guest_cpu = hardware.get('apic_id')
        if ('qemu' in result['metadata'] or not hardware.get('machine')
                or type(guest_cpu) is not int or guest_cpu < 0):
            parser.error('physical measurements need bare_metal.machine, bare_metal.apic_id and no qemu metadata')
    for mode, prefix in inputs.items():
        if (mode == 'bare_metal') != args.bare_metal:
            if any(getattr(args, prefix + system) for system in systems):
                parser.error('supply physical and VM captures separately')
            continue
        groups = {}
        for system in systems:
            paths = getattr(args, prefix + system)
            if not paths:
                parser.error('missing --' + (prefix + system).replace('_', '-'))
            runs = []
            for path in paths:
                capture = parse(path, physical=args.bare_metal, vm_worker=args.vm_worker, fork_wait=args.fork_wait,
                                file_lifecycle=args.file_lifecycle,
                                kvm_tsc_hz=kvm_tsc_hz if mode == 'kvm' else None)
                if capture['capture_sha256'] in seen:
                    raise ValueError(f'repeated capture in {path}')
                seen.add(capture['capture_sha256'])
                if guest_cpu is not None and capture['guest_apic_id'] != guest_cpu:
                    raise ValueError(f'expected APIC ID {guest_cpu} in {path}')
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
