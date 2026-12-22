import unittest

from analyze import summary
from audit_boots import replay
from paired import coverage, SYSTEMS
from run import validate


class Paired(unittest.TestCase):
    def setUp(self):
        events = [dict(workload='cmd',iteration=i,warmup=i<0,phase='timed',expected_stdout='')
                  for i in (-1,0)]
        case = dict(amount=1,unit='file',boots=1,iterations=1,warmups=1)
        self.doc = dict(schema_version=1,metadata=dict(phase='baseline'),workloads={'cmd':case},
                        status='completed',boots=[],events=events,
                        environment=dict(accel='kvm',cpus=[8],helper=2,ram_mib=4096))
        for name in SYSTEMS:
            rows = []
            for i in (0,1):
                stream = dict(truncated=False,base64='')
                rows.append(dict(index=i,elapsed_ns=1,monotonic_ns=1,host_elapsed_ns=1,
                                 exit_code=0,stdout=stream,stderr=stream))
            b = dict(pair=0,system=name,status='completed',affinity_verified=True,
                     ready_monotonic_ns=1,samples=rows,vcpu_host_affinity=[8],
                     helper=2,accel='kvm',memory_mib=4096)
            validate(b,events)
            self.doc['boots'].append(b)

    def test_replay_checks_outputs_independently_of_saved_flags(self):
        self.assertTrue(replay(self.doc)['valid'])
        self.assertTrue(summary(self.doc)['cmd']['eligible'])
        row = self.doc['boots'][1]['samples'][1]
        row['stdout'] = dict(truncated=False,base64='WA==')
        self.assertFalse(replay(self.doc)['valid'])
        self.assertEqual(row['errors'],[])

    def test_linux_only_and_duplicate_pair_are_both_incomplete(self):
        self.doc['boots'].pop()
        self.assertEqual(coverage(self.doc)['missing'],[[0,'Alter/Linux']])
        self.assertFalse(summary(self.doc)['cmd']['eligible'])
        self.doc['boots'].append(dict(self.doc['boots'][0],system='Alter/Linux',pair=1))
        self.assertEqual(coverage(self.doc)['unexpected'],[[1,'Alter/Linux']])
        self.assertFalse(summary(self.doc)['cmd']['eligible'])

    def test_missing_warmup_and_empty_trials(self):
        trials = self.doc['boots'][1]['trials']
        trials.pop(0)
        self.assertFalse(summary(self.doc)['cmd']['eligible'])
        trials.clear()
        self.assertFalse(coverage(self.doc)['valid'])

    def test_missing_affinity_and_reordered_samples(self):
        b = self.doc['boots'][0]
        b['affinity_verified'] = False
        self.assertFalse(coverage(self.doc)['paired'])
        b['affinity_verified'] = True
        b['samples'].reverse()
        self.assertFalse(coverage(self.doc)['paired'])

    def test_current_boot_requires_done_and_matching_cpu_pins(self):
        self.assertFalse(coverage(self.doc,require_done=True)['valid'])
        for b in self.doc['boots']:
            b.update(done_monotonic_ns=2,stop_monotonic_ns=3)
        self.assertTrue(coverage(self.doc,require_done=True)['valid'])
        b['vcpu_host_affinity'] = [10]
        self.assertFalse(coverage(self.doc,require_done=True)['valid'])

    def test_failed_command_distinct_from_missing_boot(self):
        b = self.doc['boots'][1]
        b['samples'][0]['exit_code'] = 1
        validate(b,self.doc['events'])
        report = replay(self.doc)
        self.assertTrue(report['paired'])
        self.assertFalse(report['valid'])
        self.assertTrue(report['boots'][1]['validation_matches'])
