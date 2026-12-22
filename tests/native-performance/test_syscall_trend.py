import json
from pathlib import Path
import struct
import tempfile
import unittest

from compare_syscalls import compare
from syscall_payload import audit, payload
from syscall_trend import checked_payloads, report, timestamp


def image(body=b'code', extra=b'', entry=1024):
    header = bytearray(64)
    header[:7] = b'\x7fELF\x02\x01\x01'
    struct.pack_into('<H', header, 18, 62)
    struct.pack_into('<QQ', header, 24, entry, len(header))
    struct.pack_into('<HH', header, 54, 56, 1)
    return header + struct.pack('<II6Q', 1, 5, 120, 1024, 1024, 4, 8, 8) + body + extra


class RunChecks(unittest.TestCase):
    def test_keep_boot_values_and_reject_stale_or_unpinned_runs(self):
        def make_run(root, hour, latency):
            start = f'2026-12-22T{hour}:00:00+09:00'
            digest = dict.fromkeys(['kernel.elf', 'kernelPeriodic', 'syscall-latency', 'latency.dat',
                                     'paper.img', 'boot81', 'launch-81'], '0' * 64)
            systems = ('linux', 'isolated', 'utd')
            hz = 3_000_000_000
            rates = {f'{s}-kvm-{i}': hz for s in systems for i in (1, 2)}
            qemu = dict(vcpu_host_affinity=[8], helper_host_affinity=2, guest_benchmark_cpu=0,
                        kvm_tsc_hz=hz, kvm_tsc_hz_by_boot=rates)
            meta = dict(start=start, finish=f'2026-12-22T{hour}:01:00+09:00', sha256=digest,
                        diagnostics=False, qemu=qemu, guest_vcpus=1, boots_per_mode=2,
                        nanami=str(hour), host='h', host_cpu='cpu', workload_threads=1, A9N='a',
                        spencer='s', placement='0', backing='test', build='release')
            def boot(ns):
                names = ['timer_floor'] + [f'case{i}' for i in range(30)]
                samples = {name: dict(ns=dict(median=ns), n=1024) for name in names}
                return dict(guest_apic_id=0, placement_checks=62, warmup_per_case=48,
                            kvm_tsc_hz=hz, samples=samples)
            runs = {s: [boot(latency), boot(latency + 2)] for s in systems}
            doc = dict(metadata=meta, method='test', schema_version=1,
                       boots=dict(kvm=runs, tcg=runs),
                       comparisons=dict(kvm=compare(runs), tcg=compare(runs)))
            path = root / (start + '-syscall-benchmark.json')
            path.write_text(json.dumps(doc))
            return path
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            a, b = make_run(root, 10, 99), make_run(root, 11, 124)
            row = report(a, b)['changes']['kvm']['case0']['utd']
            self.assertEqual(row['before_boot_ns'], [99, 101])
            self.assertEqual(row['delta_pct'], 25)
            self.assertTrue(row['review'])
            with self.assertRaises(ValueError):
                report(b, a)
            doc = json.loads(b.read_bytes())
            doc['boots']['kvm']['utd'][0]['placement_checks'] -= 1
            b.write_text(json.dumps(doc))
            with self.assertRaisesRegex(ValueError, 'placement'):
                report(a, b)
            doc['boots']['kvm']['utd'][0]['placement_checks'] += 1
            doc['comparisons']['tcg']['case0']['median_ns']['linux'] = 1
            b.write_text(json.dumps(doc))
            with self.assertRaisesRegex(ValueError, 'summaries'):
                report(a, b)

    def test_timestamp_order_and_format(self):
        self.assertLess(timestamp('2026-12-22T00:00:00+09:00'),
                        timestamp('2026-12-21T15:00:01+00:00'))
        for value in ['20261221T150000Z', '2026-12-22T00:00:00', '2026-12-22T00:00:00+00:60']:
            with self.assertRaises(ValueError):
                timestamp(value)

    def test_independent_link_needs_matching_loads_and_full_hashes(self):
        old = payload(image())
        x = {'sha256': {'kernel.elf': old['sha256']}}
        def check(new, recorded=None):
            y = {'sha256': {'kernel.elf': new['sha256']}}
            row = dict(control=old, trial=recorded or new, entry_and_load_ranges_match=True)
            return checked_payloads(x, y, {'artifacts': {'kernel.elf': row}})
        relink = payload(image(extra=b'symbol'))
        self.assertEqual(check(relink), {'kernel.elf': True})
        for changed in [payload(image(body=b'Code')), payload(image(entry=1025))]:
            with self.assertRaises(ValueError):
                check(changed)
            with self.assertRaises(ValueError):
                check(changed, relink)
        with self.assertRaises(ValueError):
            payload(image()[:-1])

    def test_capture_initial_artifacts_and_compare_rebuild(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            kernel = root / 'kernel.elf'
            file = root / 'initial.json'
            kernel.write_bytes(image())
            file.write_text(json.dumps(audit(None, [kernel])))
            kernel.write_bytes(image(extra=b'debug'))
            record = audit(file, [kernel])['artifacts'][kernel.name]
            self.assertNotEqual(record['control']['sha256'], record['trial']['sha256'])
            self.assertTrue(record['entry_and_load_ranges_match'])
            with self.assertRaises(ValueError):
                audit(file, [kernel, kernel])
