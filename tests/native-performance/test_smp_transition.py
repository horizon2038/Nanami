import unittest

from smp_transition import CASES, parse


def log(cpus):
    ids = ' '.join('/'.join([str(i % cpus)] * 3) for i in range(4))
    rows = [f'RUN {name} {trial} {ids} ns={elapsed}' for name in CASES
            for trial, elapsed in enumerate([100, 10, 30, 20, 50, 40])]
    return '\n'.join([f'AFFINITY cpus=1 sysconf={cpus}', *rows, 'TRANSITION-PASS ab12'])


class Transition(unittest.TestCase):
    def test_validate_topology_and_drop_only_the_warmup(self):
        for cpus in (1, 2, 4):
            trial = parse(log(cpus), cpus, require_spread=True)['cases']['socket']
            self.assertEqual(trial['median_ns'], 30)
            self.assertEqual(trial['trials'][0]['elapsed_ns'], 100)
            self.assertEqual(trial['trials'][1]['cpus_after_burst'], cpus)

    def test_detect_return_to_same_cpu_after_a_clustered_burst(self):
        data = log(4).replace('1/1/1', '1/0/1', 1)
        self.assertEqual(parse(data, 4)['cases']['compute']['trials'][0]['cpus_after_burst'], 3)
        with self.assertRaisesRegex(ValueError, 'workers share'):
            parse(data, 4, require_spread=True)

    def test_incomplete_repeated_and_invalid_samples(self):
        data = log(4)
        for before, after in [('RUN map 1', 'RUN map 2'), ('ns=20', 'ns=0'),
                              ('3/3/3', '3/4/3'), ('2/2/2', '2/2'), ('sysconf=4', 'sysconf=1'),
                              ('TRANSITION-PASS ab12', '')]:
            with self.subTest(field=before), self.assertRaises(ValueError):
                parse(data.replace(before, after, 1), 4)
