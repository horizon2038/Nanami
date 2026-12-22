import unittest
from turns import counters


class Attribution(unittest.TestCase):
    def test_other_faults_and_endpoint_changes_are_distinct(self):
        row = dict(upper_ns=10_000,calls=2,elapsed_ns=6000)
        kind = 'fault-continue-receive'
        other = dict(calls=1,elapsed_ns=3000)
        events = {kind:dict(row),'other-fault':other}
        empty = dict(upper_ns=50_000,calls=0,elapsed_ns=0)
        gaps = dict(fault_endpoints={'other-fault':[row],'unpaired':[]},
                    histograms={kind:[row,empty]})
        data = dict(attribution=dict(scope_ns=12000,gaps=gaps,phases=dict(event=events)),calls=3)
        v = counters(data)
        self.assertEqual(v['endpoint_other-fault_ns'],6000)
        self.assertEqual(v['other-fault_ns'],3000)
        self.assertEqual(v['through_50000_ns'],0)
        self.assertEqual(v['endpoint_unpaired_calls'],0)
        events[kind]['calls'] += 1
        with self.assertRaises(ValueError):
            counters(data)
