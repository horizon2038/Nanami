from pathlib import Path
import tempfile
import unittest

import anonymous_latency as bench


class MemoryResults(unittest.TestCase):
    def setUp(self):
        root = tempfile.TemporaryDirectory()
        self.addCleanup(root.cleanup)
        self.root = Path(root.name)

    def fixture(self, name='capture', rounds=1, ns=1000):
        path = self.root / name
        with path.open('w') as out:
            for r in range(rounds):
                for size in bench.SIZES:
                    pages = size // 4
                    for work in bench.WORK:
                        count = dict(map=0, first=1, sparse=(pages + 63) // 64,
                                     stride16m=(pages + 4095) // 4096).get(work, pages)
                        print('MEM', r, size, work, count, 10 + r, 30, 4, file=out)
            print('CAL', 2000, ns, file=out)
            print('MEMORY-LATENCY-PASS', file=out)
        return path

    def test_separate_first_and_repeat_with_per_boot_calibration(self):
        stats = bench.summarize([self.fixture('a', 11), self.fixture('b', 11, 3000)], False)
        self.assertEqual(len(stats['results']), 208)
        first, repeat = [r for r in stats['results'] if r['kib'] == 4 and r['workload'] == 'first']
        self.assertEqual(first['map_access_ns'], dict(median=40, p95=None, max=60, max_boot=1, max_round=0))
        self.assertEqual(first['map_access_unmap_ns']['median'], 44)
        self.assertEqual(repeat['n'], 20)
        self.assertEqual(repeat['map_access_ns']['p95'], 73.5)
        self.assertEqual(repeat['map_access_tsc_per_page']['median'], 45.5)

    def test_single_stall_is_visible_above_repeat_p95(self):
        path = self.fixture(rounds=21)
        data = path.read_text().replace('MEM 2 4 first 1 12 30 4', 'MEM 2 4 first 1 9000 30 4')
        path.write_text(data)
        stats = bench.summarize([path], False)
        case = next(row for row in stats['results'] if row['phase'] == 'repeat'
                    and row['workload'] == 'first' and row['kib'] == 4)
        self.assertEqual(case['map_access_ns']['p95'], 30)
        self.assertEqual(case['map_access_ns']['max'], 4515)
        self.assertEqual(case['map_access_ns']['max_round'], 2)
        self.assertEqual(case['map_access_ns']['max_boot'], 0)
        self.assertEqual(case['unmap_ns']['max'], 2)

    def test_reject_partial_or_mismatched_boot(self):
        path = self.fixture()
        with self.assertRaises(ValueError):
            bench.parse(path, True)
        with self.assertRaises(ValueError):
            bench.summarize([path, self.fixture('second', 2)], False)
        source = path.read_text()
        for old, new in [('MEM 0 4 map', 'MEM 0 4 first'), ('4 write 1', '4 write 2'),
                         ('CAL 2000', 'CAL 0'), ('MEMORY-LATENCY-PASS', '')]:
            with self.subTest(field=old), self.assertRaises(ValueError):
                path.write_text(source.replace(old, new, 1))
                bench.parse(path, False)

    def test_consecutive_maps_preserve_rounds_placement_and_stalls(self):
        path = self.root / 'sequence'
        rows = [f'SEQ {r} {i} {int(i > 0)} 7 {1000 if i == 4 else 10} 30 4'
                for r in range(3) for i in range(32)]
        source = '\n'.join(rows + ['CAL 20000 10000', 'SEQUENCE-PASS', ''])
        path.write_text(source)
        rounds = bench.sequence(path)['rounds']
        self.assertEqual(len(rounds), 3)
        for row in rounds:
            self.assertEqual(sum(row['adjacent']), 31)
            self.assertEqual(row['map_access_ns'], dict(median=20, p95=20, max=515,
                                                        max_index=4, total=1135))
            self.assertEqual(row['map_access_unmap_ns']['total'], 1199)
        for old, new in [('SEQ 0 1 1 7', 'SEQ 0 1 1 8'), ('SEQ 0 0 0', 'SEQ 0 0 1'),
                         ('SEQ 2 4', 'SEQ 2 3'), ('SEQ 2 4 1', 'SEQ 2 4 2'),
                         (' 10 30 4', ' 10 30 -1'), ('SEQUENCE-PASS', 'MEMORY-LATENCY-PASS')]:
            with self.subTest(field=old), self.assertRaises(ValueError):
                path.write_text(source.replace(old, new, 1))
                bench.sequence(path)


if __name__ == '__main__':
    unittest.main()
