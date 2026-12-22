import unittest

from first_invocation import ALTER, LINUX, first_commands


class FirstInvocation(unittest.TestCase):
    def setUp(self):
        self.doc = dict(
            workloads={'cmd': dict(warmups=1, prepare=[], command=['/bin/cmd'], boots=2)},
            events=[dict(workload='cmd', phase='timed', warmup=True, argv=['/bin/cmd'])],
            boots=[dict(system=system,
                        trials=[dict(valid=True, workload='cmd', warmup=True, index=0),
                                dict(valid=True, workload='cmd', warmup=False, index=1)],
                        samples=[dict(elapsed_ns=ns), dict(elapsed_ns=1)])
                   for system, ns in [(LINUX, 100), (ALTER, 300), (ALTER, 500), (LINUX, 300)]])

    def test_each_boot_contributes_its_first_command(self):
        result = first_commands(self.doc)
        self.assertEqual(result[ALTER]['per_boot'], [300, 500])
        self.assertEqual(result[LINUX]['per_boot'], [100, 300])
        self.assertEqual(result['ratio'], 2)

    def test_reject_preparation_before_a_warmup(self):
        self.doc['workloads']['cmd']['prepare'] = [['/bin/cmd']]
        with self.assertRaises(ValueError):
            first_commands(self.doc)

    def test_reject_stale_first_sample_index(self):
        self.doc['boots'][2]['trials'][0]['index'] = 1
        with self.assertRaises(ValueError):
            first_commands(self.doc)

    def test_reject_other_workload_or_missing_guest(self):
        self.doc['workloads']['other'] = {}
        with self.assertRaises(ValueError):
            first_commands(self.doc)
        del self.doc['workloads']['other']
        self.doc['boots'].pop()
        with self.assertRaises(ValueError):
            first_commands(self.doc)
