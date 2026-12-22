import unittest
from workloads import cases,plan


class Workloads(unittest.TestCase):
    def test_request_size_sweep_keeps_identical_input_and_checks_every_output(self):
        commands = cases()
        for kib in (4, 8, 16, 32, 64, 128):
            name = f'copy-{kib}k'
            case = commands[name]
            self.assertEqual(case.amount,commands['read-hash'].amount)
            self.assertEqual(case.command,['/usr/bin/dd','if=/opt/records','of=/tmp/records.dd',
                                           f'bs={kib}K','iflag=fullblock','status=none'])
            _, events = plan({name:case},1,3)
            self.assertEqual(len(events),12)
            for i in range(0,12,3):
                setup, copy, verify = events[i:i+3]
                self.assertEqual(setup['argv'],['/usr/bin/rm','-f','/tmp/records.dd'])
                self.assertEqual(copy['phase'],'timed')
                self.assertEqual(verify['argv'],['/usr/bin/sha256sum','/tmp/records.dd'])
                self.assertEqual(verify['expected_stdout'],
                                 commands['read-hash'].stdout.replace('/opt/records','/tmp/records.dd'))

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
