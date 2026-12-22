import unittest
from syscall_gaps import aggregate,command,seek_stats
from turns import counters


class Attribution(unittest.TestCase):
    def test_sparse_commands_and_equal_boot_weights(self):
        row = dict(syscall={'8':dict(calls=4,elapsed_ns=100)},
            attribution=dict(gaps=dict(syscall_pairs={'8':{
                'same-syscall':dict(calls=2,elapsed_ns=600),
                'other-syscall':dict(calls=1,elapsed_ns=10)}})))
        a = command(row)
        stats = aggregate({0:[a,a],1:[{},a]})
        self.assertEqual(stats['8']['same_ns'],450)
        self.assertEqual(stats['8']['other_ns'],7.5)
        self.assertEqual(stats['8']['dispatches'],3)
        row['attribution']['gaps']['syscall_pairs'] = None
        with self.assertRaises(ValueError):
            command(row)

    def test_optional_seek_decisions_match_the_command_epoch(self):
        line = ('[ alter.scope-seeks] epoch=8 seen=30 eligible=15 attempted=2 accepted=1 '
                'release=2 restored=1 local=4 tracked=10')
        sample = dict(scope=dict(epoch=8),profile=[line])
        self.assertEqual(seek_stats(sample)['restored'],1)
        for bad in ([line,line],[line.replace('epoch=8','epoch=9')],[line.replace('accepted=1','accepted=3')]):
            with self.assertRaises(ValueError):
                seek_stats(dict(sample,profile=bad))
        self.assertIsNone(seek_stats(dict(sample,profile=[])))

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
