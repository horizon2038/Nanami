import io
import json
import unittest
from unittest.mock import Mock, patch
from host_cpu import interval, qemu_threads, snapshot
from machine import FIELDS, receive


class HostCpu(unittest.TestCase):
    def test_qmp_identity_and_monotone_differences(self):
        threads = qemu_threads(17,lambda command:[{'cpu-index':1,'thread-id':27},
                                                  {'cpu-index':0,'thread-id':26}])
        self.assertEqual(str(threads['vcpu0']),'/proc/17/task/26/schedstat')
        self.assertEqual(str(threads['main']),'/proc/17/task/17/schedstat')
        lo = (11,12,{'vcpu0':(2,3,4)})
        hi = (19,20,{'vcpu0':(10,6,5)})
        self.assertEqual(interval(lo,hi)['threads']['vcpu0'],
                         dict(runtime_ns=8,runnable_wait_ns=3,timeslices=1))
        for invalid in (None,lo,(19,20,{}),(19,20,{'vcpu0':(10,2,4)})):
            self.assertIsNone(interval(lo,invalid))

    def test_unavailable_or_invalid_counters_are_not_zero(self):
        file = Mock()
        file.read_text.side_effect = ['3 5 7\n','3 5','1 0 -1','x',FileNotFoundError()]
        self.assertEqual(snapshot({'main':file})[2],{'main':(3,5,7)})
        for _ in range(4):
            self.assertIsNone(snapshot({'main':file}))

    @patch('host_cpu.snapshot')
    def test_observation_is_per_command_and_only_in_profiles(self,read):
        values = dict.fromkeys(FIELDS,0)
        values.update(end_ns=1000,end_ticks=3000)
        frame = 'READY 1\nBEGIN 0\nEND '+' '.join(map(str,values.values()))
        frame += '\nFILE 0 0\nFILE 0 0\nDONE\n'
        read.side_effect = [(50,51,{'vcpu0':(2,3,4)}),(80,81,{'vcpu0':(25,5,6)})]
        def sample(profile):
            record = dict(samples=[])
            def stats(command):
                self.assertEqual(command,'query-blockstats')
                return [dict(device='disk',stats=dict(rd_bytes=0))]
            serial = Mock()
            serial.stat.return_value.st_size = 0
            receive(io.BytesIO(frame.encode()),'Linux',3_000_000_000,record,1,10,
                    Mock(),serial,stats if profile else None,{'vcpu0':Mock()})
            return record['samples'][0]
        plain = sample(False)
        self.assertNotIn('host_threads',plain)
        read.assert_not_called()
        diagnostic = sample(True)
        self.assertEqual(json.loads(json.dumps(diagnostic,allow_nan=False)),diagnostic)
        self.assertEqual(diagnostic['elapsed_ns'],plain['elapsed_ns'])
        self.assertEqual(read.call_count,2)
        self.assertEqual(diagnostic['host_threads']['threads']['vcpu0'],
                         dict(runtime_ns=23,runnable_wait_ns=2,timeslices=2))
