import contextlib
import io
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

import compare_syscalls as bench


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
