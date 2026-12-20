import unittest

from syscall_throughput import parse, FAMILY_REPEATS, REPEATS, ROUNDS


def stream(workers=4, cases=REPEATS):
    yield f'TEAM-CAL {workers} 100000 50000'
    for r in range(ROUNDS):
        for j, (case, count) in enumerate(cases.items()):
            for worker in range(workers):
                start = (r * len(cases) + j) * 1000 + 100 * worker
                end = start + (500 if r else 700)
                yield f'TEAM {case} {r} {worker} {worker} {count} {start} {end}'
    yield 'TEAM-PASS'


class Throughput(unittest.TestCase):
    def test_wall_time_includes_skew_and_excludes_first_round_outlier_from_median(self):
        text = 'Linux boot\n' + '\n'.join(stream())
        trial = parse(text, 4, 4)['cases']['unix64']
        self.assertEqual(trial['median_ops_per_second'], 512e9 / 400)
        batch = trial['rounds'][1]
        self.assertEqual(batch['elapsed_ns'], 400)
        self.assertEqual(batch['start_skew_ns'], 150)
        self.assertEqual(batch['common_interval_ns'], 100)

    def test_single_and_colocated(self):
        solo = parse('\n'.join(stream(1)), 1, 1)
        self.assertEqual(solo['cases']['getpid']['median_ops_per_second'], 2048e9 / 250)
        colocated = []
        for line in stream():
            fields = line.split()
            if fields[0] == 'TEAM':
                fields[4] = '0'
            colocated.append(' '.join(fields))
        self.assertEqual(parse('\n'.join(colocated), 1, 4)['workers'], 4)

    def test_tracked_batches_require_both_endpoints_and_include_migration_time(self):
        lines = list(stream())
        tracked = [lines[0].replace('TEAM-CAL', 'TEAM-TRACK-CAL')]
        for line in lines[1:-1]:
            fields = line.split()
            fields[0] = 'TEAM-TRACK'
            fields.insert(5, '0')
            tracked.append(' '.join(fields))
        tracked.append(lines[-1])
        case = parse('\n'.join(tracked), 4, 4)['cases']['unix64']
        self.assertEqual(case['median_ops_per_second'], 512e9 / 400)
        worker = case['rounds'][0]['samples'][3]
        self.assertEqual((worker['apic'], worker['apic_after']), (3, 0))
        for malformed in (lines[1], tracked[1].replace('TEAM-TRACK', 'TEAM'),
                          tracked[1].replace(' 0 2048 ', ' 4 2048 ')):
            with self.assertRaises(ValueError):
                parse('\n'.join(tracked[:1] + [malformed] + tracked[2:]), 4, 4)

    def test_family_batches_require_a_complete_matching_suite(self):
        text = '\n'.join(stream(cases=FAMILY_REPEATS))
        cases = parse(text, 4, 4, family=True)['cases']
        self.assertEqual(set(cases), {'getpid', 'getppid', 'getpgrp', 'family_mix'})
        self.assertEqual(cases['family_mix']['median_ops_per_second'], 8192e9 / 400)
        with self.assertRaises(ValueError):
            parse(text, 4, 4)
        with self.assertRaises(ValueError):
            parse(text.replace('getppid', 'getpid', 1), 4, 4, family=True)

    def test_invalid(self):
        lines = list(stream())
        for text in (lines[1:], lines[:-1], lines[:1] + lines[2:],
                     lines[:2] + lines[1:], lines + lines):
            with self.assertRaises(ValueError):
                parse('\n'.join(text), 4, 4)
        for index, value in enumerate(('BAD', 'unsupported', '7', '4', '4', '0', '700', '100001')):
            row = lines[1].split()
            row[index] = value
            with self.subTest(index=index), self.assertRaises(ValueError):
                parse('\n'.join(lines[:1] + [' '.join(row)] + lines[2:]), 4, 4)
        for cpus, workers in [(1, 4), (4, 1)]:
            with self.assertRaises(ValueError):
                parse('\n'.join(lines), cpus, workers)


if __name__ == '__main__':
    unittest.main()
