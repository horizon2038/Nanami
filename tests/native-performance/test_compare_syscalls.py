import contextlib
import io
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

import compare_syscalls as bench
from syscall_latency import kvm_tsc_hz, pinned_vm


class VirtualClock(unittest.TestCase):
    @patch('syscall_latency.os.sched_getaffinity', return_value={8})
    @patch('syscall_latency.os.sched_setaffinity')
    @patch('syscall_latency.socket.socket')
    def test_paused_setup_deadline_covers_negotiation_and_pinning(self, socket, pin, affinity):
        sock = socket.return_value.__enter__.return_value
        stream = sock.makefile.return_value.__enter__.return_value
        cpus = [{'cpu-index': 0, 'thread-id': 17}]
        replies = iter([{'QMP': {}}, {'return': {}}, {'return': cpus},
                        {'return': {'enabled': True}}, {'return': cpus}])
        observed = []
        def receive():
            observed.append(sock.settimeout.call_args.args[0])
            return json.dumps(next(replies))
        stream.readline.side_effect = receive
        with pinned_vm('control', [8], 'kvm'):
            pin.assert_called_once_with(17, {8})
            self.assertEqual(sock.settimeout.call_args.args, (10,))
        self.assertEqual(observed, [180, 180, 180, 180, 10])
        self.assertEqual(affinity.call_count, 2)

    def test_qmp_requires_one_rate_for_all_vcpus(self):
        def query(rates):
            def call(command, **args):
                if command == 'query-cpus-fast':
                    return [{'qom-path': f'/vm/{i}'} for i in range(len(rates))]
                self.assertEqual((command, args['property']), ('qom-get', 'tsc-frequency'))
                return rates[int(args['path'].split('/')[-1])]
            return kvm_tsc_hz(call)
        self.assertEqual(query([3_200_000_000] * 4), 3_200_000_000)
        for rates in ([], [0], [None], [True], [1000, 2000], [1000, 1000.0]):
            self.assertIsNone(query(rates))

    def test_fork_wait_is_explicit_and_composes_with_vm_worker(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'probe'
            for vm in (False, True):
                names = ['timer_floor'] + [f'case{i}' for i in range(30)]
                if vm:
                    names.extend(sorted(bench.VM_CASES))
                names.append('fork_and_wait')
                text = (f'PLACEMENT apic=1 checks={2 * len(names)}\n'
                        'COUNTER ticks=3000 ns=1000 warmup=48 kernel=Linux release=1\n'
                        + ''.join(f'ROW {name} 256 3 3 3 3 3 768\n' for name in names)
                        + 'SYSCALL-LATENCY-PASS\n')
                path.write_text(text)
                capture = bench.parse(path, vm_worker=vm, fork_wait=True)
                self.assertEqual(capture['samples']['fork_and_wait']['n'], 256)
                with self.assertRaises(ValueError):
                    bench.parse(path, vm_worker=vm)
                for bad in [text.replace('fork_and_wait', 'missing'),
                            text.replace('256 3 3 3 3 3 768', '64 3 3 3 3 3 192'),
                            text.replace('checks=', 'checks=5')]:
                    path.write_text(bad)
                    with self.assertRaises(ValueError):
                        bench.parse(path, vm_worker=vm, fork_wait=True)

    def test_file_lifecycle_checks_both_rows_and_placement(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'probe'
            for vm in (False, True):
                for wait in (False, True):
                    opts = dict(vm_worker=vm, fork_wait=wait)
                    names = ['timer_floor'] + [f'case{i}' for i in range(30)]
                    if vm:
                        names.extend(sorted(bench.VM_CASES))
                    if wait:
                        names.append('fork_and_wait')
                    names.extend(sorted(bench.FILE_CASES))
                    text = (f'PLACEMENT apic=1 checks={2 * len(names)}\n'
                            'COUNTER ticks=3000 ns=1000 warmup=48 kernel=Linux release=1\n'
                            + ''.join(f'ROW {name} 256 3 3 3 3 3 768\n' for name in names)
                            + 'SYSCALL-LATENCY-PASS\n')
                    path.write_text(text)
                    parsed = bench.parse(path, **opts, file_lifecycle=True)
                    self.assertEqual(parsed['placement_checks'], 2 * len(names))
                    with self.assertRaises(ValueError):
                        bench.parse(path, **opts)
                    for row in bench.FILE_CASES:
                        for bad in [text.replace(row, 'unknown'), text.replace('checks=', 'checks=5'),
                                    text.replace(row + ' 256 3 3 3 3 3 768', row + ' 64 3 3 3 3 3 192')]:
                            path.write_text(bad)
                            with self.assertRaises(ValueError):
                                bench.parse(path, **opts, file_lifecycle=True)

    def test_vm_extension_is_explicit_and_requires_all_three_cases(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'probe'
            names = ['timer_floor'] + [f'case{i}' for i in range(30)] + sorted(bench.VM_CASES)
            text = ('PLACEMENT apic=1 checks=68\n'
                    'COUNTER ticks=3000 ns=1000 warmup=48 kernel=Linux release=1\n'
                    + ''.join(f'ROW {name} 256 3 3 3 3 3 768\n' for name in names)
                    + 'SYSCALL-LATENCY-PASS\n')
            path.write_text(text)
            result = bench.parse(path, vm_worker=True)
            self.assertEqual(result['samples']['first_write_4096']['ns']['median'], 1)
            with self.assertRaises(ValueError):
                bench.parse(path)
            for before, after in [('first_write_4096', 'other'), ('checks=68', 'checks=62'),
                                  ('munmap_dirty_4096 256', 'munmap_dirty_4096 255')]:
                path.write_text(text.replace(before, after))
                with self.assertRaises(ValueError):
                    bench.parse(path, vm_worker=True)

    def test_mixed_clocks_use_qmp_only_for_kvm(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            meta, out = root / 'meta', root / 'out'
            meta.write_text(json.dumps({'qemu': {'kvm_tsc_hz': 3_200_000_000}}))
            args = ['compare_syscalls', '--metadata', str(meta), '--output', str(out)]
            for mode in ('kvm', 'tcg'):
                for system in ('linux', 'isolated', 'utd'):
                    args.append('--' + mode + '-' + system)
                    kernel = 'Linux' if system == 'linux' else 'Nanami Alter/Linux'
                    for boot in range(2):
                        path = root / f'{mode}-{system}-{boot}'
                        args.append(str(path))
                        path.write_text(
                            f'{path.name}\nCOUNTER ticks=3000 ns=1000 warmup=48 kernel={kernel} release=1\n'
                            'ROW timer_floor 1 96 96 96 96 96 96\n'
                            + ''.join(f'ROW case{i} 1 1984 1984 1984 1984 1984 1984\n' for i in range(30))
                            + 'SYSCALL-LATENCY-PASS\n')
            with patch.object(sys, 'argv', args):
                bench.main()
            result = json.loads(out.read_text())
            for system in ('linux', 'isolated', 'utd'):
                self.assertEqual(result['comparisons']['kvm']['case0']['median_ns'][system], 620)
                self.assertEqual(result['comparisons']['tcg']['case0']['median_ns'][system], 661.333)
            run = result['boots']['kvm']['utd'][0]
            self.assertEqual(run['guest_tsc_ticks_per_ns'], 3)
            self.assertEqual(run['samples']['case0']['tsc_ticks']['median'], 1984)
            self.assertEqual(run['samples']['case0']['guest_ns']['median'], 661.333)
            self.assertIsNone(run['samples']['case0']['ns']['p99'])
            for bad in (0, -1, True, 3.2, '3200000000'):
                with self.assertRaisesRegex(ValueError, 'KVM TSC'):
                    bench.parse(path, kvm_tsc_hz=bad)


class PhysicalComparison(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = Path(directory.name)
        meta = root / 'metadata.json'
        meta.write_text(json.dumps({'bare_metal': {'machine': 'fixture', 'apic_id': 11}}))
        self.output = root / 'result.json'
        self.args = ['compare_syscalls', '--bare-metal', '--metadata', str(meta),
                     '--output', str(self.output)]
        rows = ['timer_floor'] + [f'case{i}' for i in range(30)]
        self.paths = []
        for system in ('linux', 'isolated', 'utd'):
            self.args.append('--' + system)
            kernel = 'Linux' if system == 'linux' else 'Nanami Alter/Linux'
            for boot in range(2):
                path = root / f'{system}-{boot}'
                self.args.append(str(path))
                self.paths.append(path)
                path.write_text(
                    'PHYSICAL vendor=1234567890abcdef12345678 signature=00123456 topology=0000000b\n'
                    'PLACEMENT apic=11 checks=62\n'
                    f'COUNTER ticks={3000 + len(self.paths)} ns=1000 warmup=48 kernel={kernel} release=1\n'
                    + ''.join(f'ROW {name} 1 3 3 3 3 3 3\n' for name in rows)
                    + 'SYSCALL-LATENCY-PASS\n')

    def collect(self):
        with patch.object(sys, 'argv', self.args):
            bench.main()
        return json.loads(self.output.read_text())

    def test_separate_table(self):
        result = self.collect()
        self.assertEqual(list(result['comparisons']), ['bare_metal'])
        self.assertEqual(len(result['comparisons']['bare_metal']), 31)
        self.assertEqual(result['boots']['bare_metal']['utd'][0]['guest_apic_id'], 11)

    def test_mismatched_cpu(self):
        path = self.paths[-1]
        original = path.read_text()
        for before, after in [('apic=11', 'apic=12'), ('00123456', '00123457'),
                              ('checks=62', 'checks=61'), ('PHYSICAL', 'VIRTUAL')]:
            with self.subTest(before=before), self.assertRaises(ValueError):
                path.write_text(original.replace(before, after))
                self.collect()

    def test_vm_rejects_physical(self):
        with self.assertRaisesRegex(ValueError, 'physical capture'):
            bench.parse(self.paths[0])

    def test_no_mixing(self):
        self.args.extend(['--tcg-linux', str(self.paths[0])])
        with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            self.collect()
        self.assertFalse(self.output.exists())

    def test_copied_log_is_not_a_second_boot(self):
        self.paths[1].write_bytes(self.paths[0].read_bytes())
        with self.assertRaisesRegex(ValueError, 'repeated capture'):
            self.collect()


if __name__ == '__main__':
    unittest.main()
