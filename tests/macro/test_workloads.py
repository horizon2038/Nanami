import unittest
from workloads import cases,plan


class Workloads(unittest.TestCase):
    def test_repeated_file_read_has_one_process_and_sixteen_checked_results(self):
        commands = cases()
        one, repeated = [commands[k] for k in ('read-hash','read-hash-16')]
        self.assertEqual(repeated.command,[one.command[0]] + one.command[1:]*16)
        self.assertEqual(repeated.amount,16*one.amount)
        self.assertEqual(repeated.stdout,16*one.stdout)
        self.assertLessEqual(len(repeated.stdout.encode()),4096)
        _,events = plan({'read-hash-16':repeated},1,3)
        self.assertEqual([e['iteration'] for e in events],[-1,0,1,2])
        self.assertTrue(all(e['phase']=='timed' and e['expected_stdout']==repeated.stdout
                            for e in events))
