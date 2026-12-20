"""Isolate KVM exits for individual x86 context operations, outside the OS."""
import argparse
import hashlib
import json
import mmap
import os
from pathlib import Path
import re
from statistics import median
import struct
import subprocess
import tempfile
import time

from syscall_latency import kvm_tsc_hz, pinned_vm


def exits(call, bsp):
    results = call('query-stats', target='vcpu')
    return next(s['value'] for r in results
                if r['provider'] == 'kvm' and r['qom-path'] == bsp
                for s in r['stats'] if s['name'] == 'exits')


def wait(vm, predicate, name):
    deadline = time.monotonic() + 10
    while not predicate():
        if vm.poll() is not None or time.monotonic() > deadline:
            raise RuntimeError(f'guest failed during {name}')
        time.sleep(0.0001)


def measure(vm, call, mem, names, args):
    def word(offset):
        return struct.unpack_from('<I', mem, offset)[0]

    bsp = next(v['qom-path'] for v in call('query-cpus-fast') if v['cpu-index'] == 0)
    call('cont')
    wait(vm, lambda: word(32) == 0x1234abcd, 'boot')
    if word(24) != 0 or word(28) != len(names):
        raise RuntimeError('unexpected BSP or probe table')
    samples = {name: [] for name in names}
    sequence = 0
    for trial in range(args.samples + 1):
        # Alternate order so neither member of a matched pair always runs first.
        order = range(len(names))
        for index in (reversed(order) if trial % 2 else order):
            name = names[index]
            sequence += 1
            struct.pack_into('<II', mem, 8, index, args.iterations)
            if args.accel == 'kvm':
                before = exits(call, bsp)
            struct.pack_into('<I', mem, 4, sequence)
            wait(vm, lambda: word(0) == sequence, name)
            record = {'tsc': struct.unpack_from('<Q', mem, 16)[0]}
            if args.accel == 'kvm':
                record['exits'] = exits(call, bsp) - before
            if trial:
                samples[name].append(record)
    return samples


def boot(directory, image, names, args):
    sock = directory / 'qmp'
    ram = directory / 'ram'
    cmd = ['taskset', '-c', str(args.helper), 'qemu-system-x86_64',
           '-machine', 'hpet=on,i8042=off,memory-backend=ram',
           '-object', f'memory-backend-file,id=ram,size=4G,share=on,mem-path={ram}',
           '-accel', args.accel, '-cpu', 'host' if args.accel == 'kvm' else 'max',
           '-smp', f'{len(args.cpus)},sockets=1,cores={len(args.cpus)},threads=1', '-S', '-m', '4G',
           '-display', 'none', '-nic', 'none', '-serial', 'none', '-no-reboot',
           '-qmp', f'unix:{sock},server=on,wait=off', '-kernel', image]
    with ram.open('x+b') as backing:
        backing.truncate(4 << 30)
        with mmap.mmap(backing.fileno(), 4096, offset=0x118000) as mailbox, subprocess.Popen(cmd) as vm:
            try:
                wait(vm, sock.exists, 'QMP')
                with pinned_vm(sock, args.cpus, args.accel) as call:
                    rate = None
                    if args.accel == 'kvm':
                        try:
                            rate = kvm_tsc_hz(call)
                        except RuntimeError:
                            pass
                    data = measure(vm, call, mailbox, names, args)
                if os.sched_getaffinity(vm.pid) != {args.helper}:
                    raise RuntimeError('emulator affinity changed')
            finally:
                if vm.poll() is None:
                    vm.terminate()
                    vm.wait(timeout=10)
    return data, rate


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--accel', choices=('kvm', 'tcg'), default='kvm')
    parser.add_argument('--iterations', type=int, default=8192)
    parser.add_argument('--samples', type=int, default=5)
    parser.add_argument('--cpus', type=int, nargs='+', default=[8, 10, 12, 14])
    parser.add_argument('--helper', type=int, default=2)
    args = parser.parse_args()
    if len(args.cpus) not in (1, 4):
        parser.error('choose one or four vCPU pins')
    if min(*args.cpus, args.helper) < 0 or len({*args.cpus, args.helper}) != len(args.cpus) + 1:
        parser.error('choose distinct nonnegative host CPUs for the helper and all vCPUs')
    if not 1 <= args.iterations < 2**32 or args.samples < 1:
        parser.error('invalid iteration or sample count')
    asm = Path(__file__).with_suffix('.asm')
    # The actual indirect-jump table determines the host's case order.
    source = asm.read_text()
    table = source.split('\ncases:\n')[1].split('cases_end:')[0]
    names = [name.strip() for row in table.splitlines()
             for name in row.strip().removeprefix('dq ').split(',')]
    if names != re.findall(r'^begin_case (\w+)$', source, re.M):
        raise RuntimeError('guest table does not match the probes')
    if (args.samples + 1) * len(names) >= 2**32:
        parser.error('sample sequence overflow')
    with tempfile.TemporaryDirectory(dir=Path.cwd(), prefix='probe-') as tmp:
        image = Path(tmp) / 'probe.bin'
        subprocess.run(['nasm', '-f', 'bin', '-o', image, asm], check=True)
        digest = hashlib.sha256(image.read_bytes()).hexdigest()
        data, rate = boot(Path(tmp), image, names, args)
    summary = {name: {key: median(x[key] for x in records) / args.iterations
                      for key in records[0]} for name, records in data.items()}
    if args.accel == 'kvm' and (summary['cpuid_0']['exits'] < 1 or summary['empty']['exits'] >= 1):
        raise RuntimeError('exit calibration failed')
    def difference(left, right):
        delta = [(a['tsc'] - b['tsc']) / args.iterations
                 for a, b in zip(data[left], data[right], strict=True)]
        result = dict(delta_ticks=delta, median_ticks=median(delta))
        if rate:
            result['median_ns'] = median(delta) * 1e9 / rate
        return result

    paired = {}
    savings = {}
    for prefix in ('roundtrip', 'roundtrip_dirty'):
        paired[prefix] = difference(prefix + '_fpu', prefix + '_control')
        savings[prefix] = {case: difference(prefix + '_fpu', prefix + '_' + case)
                           for case in ('ts', 'ts_mov', 'guest', 'discard')}
    print(json.dumps(dict(vars(args), sha256=digest, samples_by_case=data,
                          kvm_tsc_hz=rate, fpu_roundtrip=paired,
                          savings_vs_full_fpu=savings,
                          median_per_iteration=summary), indent=2))


if __name__ == '__main__':
    main()
