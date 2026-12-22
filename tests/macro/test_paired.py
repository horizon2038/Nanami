import hashlib
import json
from pathlib import Path
import tempfile
import unittest

from analyze import summary
from audit_boots import audit, replay
from paired import coverage, plan_matches, SYSTEMS, UNTIMED_DONE
from run import initial_checkpoint, validate


class Paired(unittest.TestCase):
    def setUp(self):
        events = [dict(workload='cmd',iteration=i,warmup=i<0,phase='timed',expected_stdout='',argv=['cmd'])
                  for i in (-1,0)]
        case = dict(amount=1,unit='file',boots=1,iterations=1,warmups=1,
                    command=['cmd'],stdout='',prepare=[],verify=[])
        meta = dict(phase='baseline',plan_sha256=hashlib.sha256(b'cmd\ncmd\n').hexdigest())
        self.doc = dict(schema_version=1,metadata=meta,workloads={'cmd':case},
                        status='completed',boots=[],events=events,
                        environment=dict(accel='kvm',vcpus=1,cpus=[8],helper=2,ram_mib=4096))
        for name in SYSTEMS:
            rows = []
            for i in (0,1):
                stream = dict(truncated=False,base64='',size=0)
                rows.append(dict(index=i,elapsed_ns=1,monotonic_ns=1,host_elapsed_ns=1,
                                 start_ns=2,end_ns=3,start_ticks=4,end_ticks=6,
                                 exit_code=0,wait_status=0,stdout=stream,stderr=stream))
            b = dict(pair=0,system=name,status='completed',affinity_verified=True,
                     done_monotonic_ns=2,stop_monotonic_ns=3,tsc_hz=2_000_000_000,
                     ready_monotonic_ns=1,samples=rows,vcpu_host_affinity=[8],
                     helper=2,accel='kvm',memory_mib=4096)
            validate(b,events)
            self.doc['boots'].append(b)

    def test_mismatched_command_or_oracle_excludes_even_two_complete_guests(self):
        event = self.doc['events'][1]
        for key,value in [('argv',['skip']),('expected_stdout','ok\n')]:
            with self.subTest(key=key):
                saved = event[key]
                event[key] = value
                self.assertFalse(coverage(self.doc)['plan_matches'])
                self.assertFalse(summary(self.doc)['cmd']['eligible'])
                event[key] = saved
        self.doc['metadata']['plan_sha256'] = '0'*64
        self.assertFalse(replay(self.doc)['valid'])
        del self.doc['metadata']['plan_sha256']
        self.assertFalse(plan_matches(self.doc))

    def test_scope_marks_only_timed_commands_and_checks_setup_and_verify_order(self):
        case = self.doc['workloads']['cmd']
        case.update(prepare=[[['rm','old'],'']],verify=[[['check'],'verified\n']])
        events = []
        for timed in self.doc['events']:
            events.extend([dict(timed,phase='setup',argv=['rm','old']),timed,
                           dict(timed,phase='verify',argv=['check'],expected_stdout='verified\n')])
        self.doc['events'] = events
        self.doc['metadata'].update(profile=dict(feature='syscall-scope'),
            plan_sha256=hashlib.sha256(b'rm\told\n@cmd\ncheck\n'*2).hexdigest())
        self.assertTrue(plan_matches(self.doc))
        events.pop()
        self.assertFalse(plan_matches(self.doc))
        self.assertFalse(coverage(self.doc)['valid'])

    def test_replay_checks_outputs_independently_of_saved_flags(self):
        self.assertTrue(replay(self.doc)['valid'])
        self.assertTrue(summary(self.doc)['cmd']['eligible'])
        row = self.doc['boots'][1]['samples'][1]
        row['stdout'] = dict(truncated=False,base64='WA==',size=1)
        self.assertFalse(replay(self.doc)['valid'])
        self.assertFalse(summary(self.doc)['cmd']['eligible'])
        self.assertEqual(row['errors'],[])

    def test_summary_rejects_a_stale_index_and_suppresses_pilot_ratios(self):
        for version in (None,0,2):
            self.assertFalse(summary(dict(self.doc,schema_version=version))['cmd']['eligible'])
        self.doc['metadata']['phase'] = 'pilot'
        row = summary(self.doc)['cmd']
        self.assertTrue(row['Linux']['complete'])
        self.assertFalse(row['eligible'])
        self.assertNotIn('relative',row)
        self.doc['metadata']['phase'] = 'candidate'
        self.assertTrue(summary(self.doc)['cmd']['eligible'])
        for index in (0,100):
            self.doc['boots'][0]['trials'][1]['index'] = index
            row = summary(self.doc)['cmd']
            self.assertFalse(row['eligible'])
            self.assertIsNone(row['Linux']['elapsed_ns']['boots'])

    def test_scoped_plan_is_auditable_even_before_image_preparation(self):
        self.doc.update(status='running',boots=[])
        self.doc['metadata'].update(phase='profile',plan_sha256=hashlib.sha256(b'@cmd\n@cmd\n').hexdigest())
        self.doc['workloads']['cmd']['command'] = ('cmd',)
        with self.assertRaisesRegex(ValueError,'plan'):
            initial_checkpoint(self.doc,False)
        first = initial_checkpoint(self.doc,True)
        self.assertEqual(json.loads(json.dumps(first)),first)
        progress = coverage(first)
        self.assertTrue(progress['plan_matches'])
        self.assertFalse(progress['valid'])
        self.assertEqual(progress['missing'],[[0,'Linux'],[0,'Alter/Linux']])
        self.assertNotIn('server_sha256',first['metadata']['profile'])

    def test_unfinished_first_checkpoint_cannot_silently_leave_the_archive(self):
        ident = '2026-12-22T11:48:24+09:00'
        self.doc['metadata']['run_id'] = ident
        self.doc['status'] = 'running'
        self.doc['boots'].pop()
        first, = self.doc['boots']
        # A checkpoint before validation, then the same one after validation.
        trials = first.pop('trials')
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp)/(ident+'-macro-benchmark.json')
            for expected in (0,2):
                path.write_text(json.dumps(self.doc))
                report = audit([path])
                self.assertEqual(report['errors'],[])
                self.assertEqual(report['running'],[ident])
                self.assertEqual(report['runs'],[])
                pending, = report['checkpoints']
                self.assertEqual(pending['missing'],[[0,'Alter/Linux']])
                self.assertEqual(pending['boots'][0]['trials'],expected)
                self.assertFalse(pending['valid'])
                first['trials'] = trials

    def test_inventory_separates_missing_guest_from_failed_trial_and_excludes_profiles(self):
        from audit_boots import inventory
        def row(ident,eligible):
            data = replay(self.doc)
            return dict(run_id=ident,accel='kvm',vcpus=1,status=self.doc['status'],
                        timed_iterations={'cmd':1},eligible_workloads=['cmd'] if eligible else [],**data)
        normal = row('ok',True)
        diagnostic = row('profile',False)
        b = self.doc['boots'][1]
        b['samples'][1]['exit_code'] = 1
        b['samples'][1]['wait_status'] = 256
        validate(b,self.doc['events'])
        self.doc['status'] = 'partial'
        partial = row('partial',False)
        self.doc['boots'].pop()
        self.doc['status'] = 'failed'
        failed = row('failed',False)
        group, = inventory([normal,diagnostic,partial,failed])
        self.assertEqual(group['guests']['Linux']['complete'],4)
        self.assertEqual(group['guests']['Alter/Linux'],
                         dict(planned=4,recorded=3,ready=3,complete=3,absent=1))
        self.assertEqual(group['workloads']['cmd'],
                         dict(plans=4,eligible_runs=['ok'],boot_pairs=1,timed_per_system=1))
        self.assertEqual(group['status'],dict(completed=2,partial=1,failed=1))

    def test_finished_inventory_rejects_an_inconsistent_vcpu_count(self):
        ident = '2026-12-22T11:48:24+09:00'
        self.doc['metadata'].update(run_id=ident,commit='control',finish=ident)
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp)/(ident+'-macro-benchmark.json')
            path.write_text(json.dumps(self.doc))
            group, = audit([path])['inventory']
            self.assertEqual(group['workloads']['cmd']['eligible_runs'],[ident])
            self.doc['environment']['vcpus'] = 4
            path.write_text(json.dumps(self.doc))
            report = audit([path])
            self.assertEqual(report['inventory'],[])
            self.assertIn('vCPU count',report['errors'][0]['error'])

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
        self.doc['boots'][1].pop('done_monotonic_ns')
        self.assertFalse(summary(self.doc)['cmd']['eligible'])
        self.doc['metadata']['scripts'] = {'machine.py': 'unknown'}
        self.assertFalse(replay(self.doc)['valid'])
        self.doc['metadata']['scripts']['machine.py'] = next(iter(UNTIMED_DONE))
        self.assertTrue(replay(self.doc)['valid'])
        self.assertFalse(coverage(self.doc,require_done=True)['valid'])
        for b in self.doc['boots']:
            b.update(done_monotonic_ns=2,stop_monotonic_ns=3)
        self.assertTrue(coverage(self.doc,require_done=True)['valid'])
        b['vcpu_host_affinity'] = [10]
        self.assertFalse(coverage(self.doc,require_done=True)['valid'])

    def test_stale_success_and_derived_times_are_rejected(self):
        b = self.doc['boots'][1]
        row = b['samples'][1]
        for key,value in [('wait_status',256),('end_ticks',12),('start_ns',1),
                          ('host_elapsed_ns',0),('stdout',dict(row['stdout'],size=1))]:
            with self.subTest(key=key):
                previous = row[key]
                row[key] = value
                result = replay(self.doc)
                self.assertFalse(result['valid'])
                self.assertEqual(result['boots'][1]['raw_mismatches'],[1])
                self.assertFalse(summary(self.doc)['cmd']['eligible'])
                row[key] = previous
        self.doc['environment']['accel'] = 'tcg'
        for boot in self.doc['boots']:
            boot.update(accel='tcg',tsc_hz=None)
        self.assertTrue(replay(self.doc)['valid'])
        row['elapsed_ns'] = 5
        validate(b,self.doc['events'])
        self.assertFalse(replay(self.doc)['valid'])

    def test_failed_command_distinct_from_missing_boot(self):
        b = self.doc['boots'][1]
        b['samples'][0]['exit_code'] = 1
        b['samples'][0]['wait_status'] = 256
        validate(b,self.doc['events'])
        report = replay(self.doc)
        self.assertTrue(report['paired'])
        self.assertFalse(report['valid'])
        self.assertTrue(report['boots'][1]['validation_matches'])

    def test_single_run_clock_review_retains_divergent_commands(self):
        from clock_check import single
        self.doc['metadata'].update(commit='tested',run_id='run')
        for boot in self.doc['boots']:
            boot['samples'][0]['host_elapsed_ns'] = 20
        self.doc['boots'][1]['samples'][1]['host_elapsed_ns'] = 3
        row = single(self.doc)['workloads']['cmd']
        self.assertEqual(row['normalized_time']['elapsed_ns'],1)
        self.assertEqual(row['normalized_time']['host_elapsed_ns'],3)
        self.assertEqual(row['systems']['Linux']['review'],[])
        self.assertEqual(len(row['systems']['Alter/Linux']['review']),1)
        self.doc['metadata']['phase'] = 'profile'
        with self.assertRaises(ValueError):
            single(self.doc)
        self.doc['metadata']['phase'] = 'baseline'
        self.doc['boots'].pop()
        with self.assertRaises(ValueError):
            single(self.doc)
