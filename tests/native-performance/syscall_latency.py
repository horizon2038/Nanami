"""Boot a reference Linux kernel with the same static syscall benchmark as Alter."""

import argparse
from contextlib import contextmanager
import hashlib
import json
from pathlib import Path
import os
import socket
import stat
import subprocess
import tempfile
import time


def sha(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def initramfs(executable, fixture):
    """Uncompressed newc with an explicit console, built without host device nodes."""
    archive = bytearray()
    inode = 0

    def put(name, mode, data=b'', major=0, minor=0):
        nonlocal inode
        inode += 1
        name = name.encode() + b'\0'
        fields = (inode, mode, 0, 0, 1, 0, len(data), 0, 0, major, minor, len(name), 0)
        archive.extend(('070701' + ''.join(f'{v:08x}' for v in fields)).encode())
        archive.extend(name)
        archive.extend(bytes(-len(archive) % 4))
        archive.extend(data)
        archive.extend(bytes(-len(archive) % 4))

    for name in ('dev', 'usr', 'usr/local', 'usr/local/bin'):
        put(name, stat.S_IFDIR | 0o755)
    for name, major, minor in [('console', 5, 1), ('null', 1, 3), ('zero', 1, 5)]:
        put('dev/' + name, stat.S_IFCHR | 0o666, major=major, minor=minor)
    put('init', stat.S_IFREG | 0o755, executable.read_bytes())
    put('usr/local/bin/latency.dat', stat.S_IFREG | 0o644, fixture.read_bytes())
    put('TRAILER!!!', 0)
    archive.extend(bytes(-len(archive) % 512))
    return archive


@contextmanager
def pinned_vm(control, cpus, accel):
    with socket.socket(socket.AF_UNIX) as sock:
        # QEMU starts paused. A greeting can arrive before the emulator
        # can answer qmp_capabilities under host memory pressure.
        sock.settimeout(180)
        # A unix socket becomes visible between bind and listen.
        deadline = time.monotonic() + 5
        while True:
            try:
                sock.connect(str(control))
                break
            except ConnectionRefusedError:
                if time.monotonic() >= deadline:
                    raise
                time.sleep(0.02)
        with sock.makefile('rwb') as stream:
            if 'QMP' not in json.loads(stream.readline()):
                raise RuntimeError('missing QMP greeting')

            def call(command, **arguments):
                stream.write(json.dumps({'execute': command, 'arguments': arguments}).encode() + b'\n')
                stream.flush()
                while True:
                    reply = json.loads(stream.readline())
                    if 'error' in reply:
                        raise RuntimeError(reply['error'])
                    if 'return' in reply:
                        return reply['return']

            call('qmp_capabilities')
            vcpus = call('query-cpus-fast')
            if (sorted(r['cpu-index'] for r in vcpus) != list(range(len(cpus)))
                    or len({r['thread-id'] for r in vcpus}) != len(cpus)):
                raise RuntimeError('unexpected vCPU configuration')
            for record in vcpus:
                tid = record['thread-id']
                cpu = cpus[record['cpu-index']]
                os.sched_setaffinity(tid, {cpu})
                if os.sched_getaffinity(tid) != {cpu}:
                    raise RuntimeError('could not pin vCPU')
            if call('query-kvm')['enabled'] != (accel == 'kvm'):
                raise RuntimeError('wrong accelerator')
            sock.settimeout(10)
            yield call
            for record in call('query-cpus-fast'):
                if os.sched_getaffinity(record['thread-id']) != {cpus[record['cpu-index']]}:
                    raise RuntimeError('lost vCPU affinity')


def kvm_tsc_hz(call):
    """Read the configured virtual TSC frequency before resuming a pinned KVM guest."""
    rates = [call('qom-get', path=cpu['qom-path'], property='tsc-frequency')
             for cpu in call('query-cpus-fast')]
    if not rates or any(type(rate) is not int or rate <= 0 or rate != rates[0] for rate in rates):
        return None
    return rates[0]


def boot(args):
    out = args.out.resolve()
    out.mkdir()
    if args.fixture.read_bytes() != b'N' * 65536:
        raise ValueError('expected a 65536-byte fixture filled with N')
    kernel = args.kernel.resolve()
    serial = out / 'serial.log'
    with tempfile.TemporaryDirectory(dir=out) as work:
        ramdisk = Path(work) / 'initrd'
        ramdisk.write_bytes(initramfs(args.executable, args.fixture))
        control = Path(work) / 'q'
        cpu = 'host' if args.accel == 'kvm' else 'max'
        if len(set(args.cpus)) != len(args.cpus) or not 0 <= args.guest_cpu < len(args.cpus):
            raise ValueError('choose distinct host CPUs and an online guest CPU')
        cmd = ['qemu-system-x86_64', '-machine', 'hpet=on,i8042=off', '-cpu', cpu,
               '-accel', args.accel, '-smp', f'{len(args.cpus)},sockets=1,cores={len(args.cpus)},threads=1', '-m', '4G',
               '-display', 'none', '-no-reboot', '-nic', 'none', '-S',
               '-qmp', f'unix:{control},server=on,wait=off',
               '-kernel', str(kernel), '-initrd', str(ramdisk),
               '-append', f'quiet console=ttyS0,115200 rdinit=/init BENCH_GUEST_CPU={args.guest_cpu}',
               '-serial', f'file:{serial}']
        with (out / 'qemu.log').open('wb') as log:
            vm = subprocess.Popen(['taskset', '--cpu-list', args.helpers, *cmd],
                                  stdin=subprocess.DEVNULL, stdout=log, stderr=log)
            try:
                deadline = time.monotonic() + 120
                while not control.exists() and vm.poll() is None and time.monotonic() < deadline:
                    time.sleep(0.01)
                if not os.sched_getaffinity(vm.pid).isdisjoint(args.cpus):
                    raise RuntimeError('reserve different host CPUs for emulator threads and vCPUs')
                with pinned_vm(control, args.cpus, args.accel) as call:
                    manifest = dict(accel=args.accel, cpu=cpu, vcpu_affinity=args.cpus, guest_cpu=args.guest_cpu,
                                    helpers=args.helpers, memory_mib=4096, kernel_sha256=sha(kernel),
                                    executable_sha256=sha(args.executable), fixture_sha256=sha(args.fixture),
                                    initrd_sha256=sha(ramdisk))
                    if args.accel == 'kvm' and not args.throughput:
                        try:
                            manifest['kvm_tsc_hz'] = kvm_tsc_hz(call)
                        except RuntimeError:
                            # Some QEMU builds do not expose tsc-frequency via QOM.
                            manifest['kvm_tsc_hz'] = None
                    if args.throughput:
                        del manifest['guest_cpu']
                        manifest['worker_cpus'] = list(range(len(args.cpus)))
                    (out / 'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')
                    stats = None
                    if args.kvm_stats:
                        from syscall_kvm_stats import BatchStats
                        stats = BatchStats(call, serial)
                    call('cont')
                    while time.monotonic() < deadline and vm.poll() is None:
                        if stats:
                            stats.poll()
                        if serial.exists():
                            text = serial.read_text(errors='replace')
                            if args.throughput and 'TEAM-PASS\n' in text:
                                from syscall_throughput import parse
                                result = parse(text, len(args.cpus), len(args.cpus))
                                for case in result['cases'].values():
                                    for batch in case['rounds']:
                                        if [s['apic'] for s in batch['samples']] != manifest['worker_cpus']:
                                            raise RuntimeError('worker placement changed')
                                (out / 'throughput.json').write_text(json.dumps(result, indent=2) + '\n')
                                return
                            if not args.throughput and 'SYSCALL-LATENCY-PASS\n' in text:
                                checks = (68 if args.vm_worker else 62) + 2 * args.fork_wait + 4 * args.file_lifecycle
                                if f'PLACEMENT apic={args.guest_cpu} checks={checks}\n' not in text:
                                    raise RuntimeError('guest placement was not verified')
                                if stats:
                                    stats.save(out / "kvm-stats.json")
                                return
                            if 'BENCH-ERROR' in text or 'Kernel panic' in text:
                                break
                        time.sleep(0.01 if stats else 0.1)
                    raise RuntimeError(f'benchmark incomplete, see {out}')
            finally:
                if vm.poll() is None:
                    vm.terminate()
                    vm.wait(timeout=10)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--kernel', type=Path, required=True)
    parser.add_argument('--executable', type=Path, required=True)
    parser.add_argument('--fixture', type=Path, required=True)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--accel', choices=('kvm', 'tcg'), required=True)
    parser.add_argument('--cpus', type=int, nargs='+', required=True)
    parser.add_argument('--guest-cpu', type=int, default=0)
    parser.add_argument('--helpers', required=True, help='taskset CPU list for emulator threads')
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--kvm-stats', action='store_true', help='diagnostic BENCH_KVM_STATS executable only')
    mode.add_argument('--vm-worker', action='store_true', help='expect a BENCH_VM_WORKER executable')
    mode.add_argument('--throughput', action='store_true', help='run syscall-throughput with one worker per vCPU')
    parser.add_argument('--file-lifecycle', action='store_true', help='expect both BENCH_FILE_LIFECYCLE rows')
    parser.add_argument('--fork-wait', action='store_true', help='expect the BENCH_FORK_WAIT lifecycle row')
    args = parser.parse_args()
    if (args.fork_wait or args.file_lifecycle) and (args.throughput or args.kvm_stats):
        parser.error('lifecycle rows require a latency measurement without KVM statistics')
    if args.throughput and (len(args.cpus) not in (1, 4) or args.guest_cpu != 0):
        parser.error('throughput requires 1 or 4 vCPUs and uses all guest CPUs')
    if args.kvm_stats and args.accel != 'kvm':
        parser.error('--kvm-stats requires --accel kvm')
    boot(args)
