import unittest
from unittest.mock import patch
from plan_costs import boot_costs, collect, command_io, single, timing, BLOCK


class PlanCosts(unittest.TestCase):
    def setUp(self):
        self.events = [dict(phase=phase,warmup=i<2)
                       for i,phase in enumerate(('setup','timed','timed','verify'))]
        samples = [dict(index=i,host_elapsed_ns=i+1,elapsed_ns=100,exit_code=0,errors=[])
                   for i in range(4)]
        self.boot = dict(system='Linux',status='completed',pair=0,samples=samples,
                         trials=[dict(valid=True,index=i) for i in (1,2)],
                         ready_monotonic_ns=3,done_monotonic_ns=20,
                         blockstats=[dict(device='disk',stats=dict.fromkeys(BLOCK,0))])

    def test_use_host_time_and_include_unattributed_tail_once(self):
        data = boot_costs(self.boot,self.events)
        self.assertEqual(data['through_sync_ns'],17)
        self.assertEqual([data[k+'_ns'] for k in ('setup','warmup','measured','verify',
                                                'outside_commands')],[1,2,3,4,7])

    def test_reject_duplicate_pairs(self):
        doc = dict(workloads={'x':dict(boots=2)},boots=[self.boot]*2)
        with self.assertRaisesRegex(ValueError,'duplicated'):
            collect([doc],'Linux')

    @patch('analyze.summary', return_value={'copy': {'eligible': True}})
    @patch('audit_boots.compatible', return_value=True)
    @patch('audit_boots.replay', return_value={'valid': True})
    def test_timing_checks_runs_and_keeps_whole_disk_totals(self, replay, compatible, summary):
        def run(name, count):
            def boot(system, reads):
                stats = dict.fromkeys(BLOCK, 0)
                stats.update(rd_operations=reads, rd_bytes=4096*reads)
                return dict(self.boot, system=system, affinity_verified=True,
                            blockstats=[dict(device='disk', stats=stats)])
            return dict(metadata=dict(run_id=name, commit='rev', phase='baseline',
                                      plan_sha256='plan', scripts={}, binaries={'alpha': 'elf'}),
                        environment=dict(accel='kvm', cpus=[8]), status='completed',
                        events=self.events, workloads=dict(copy=dict(boots=1)),
                        boots=[boot('Linux', 2), boot('Alter/Linux', count)])

        first, second = run('a', 4), run('b', 8)
        result = timing([first, second])
        self.assertEqual(result['relative_to_linux']['boot_rd_operations'], 3)
        self.assertIsNone(result['relative_to_linux']['boot_wr_bytes'])
        rows = result['systems']['Alter/Linux']['boots']
        self.assertEqual([b['values']['boot_rd_bytes'] for b in rows], [16384, 32768])
        self.assertEqual([b['run_id'] for b in rows], ['a', 'b'])
        with self.assertRaisesRegex(ValueError, 'duplicate'):
            timing([first, first])
        second['metadata']['binaries']['alpha'] = 'other'
        with self.assertRaisesRegex(ValueError, 'incompatible'):
            timing([first, second])
        for bad in (dict(first, status='partial'),
                    dict(first, metadata=dict(first['metadata'], phase='profile'))):
            with self.assertRaisesRegex(ValueError, 'timing runs'):
                timing([bad])
        replay.return_value = {'valid': False}
        with self.assertRaisesRegex(ValueError, 'timing runs'):
            timing([first])

    @patch('audit_boots.replay',return_value={'valid':True})
    def test_single_requires_replay_and_every_window(self,replay):
        events = [dict(e,workload='bulk') for e in self.events]
        for sample in self.boot['samples']:
            sample['disk'] = dict.fromkeys(BLOCK,0)
        self.boot['samples'][1]['disk']['rd_bytes'] = 4096
        self.boot['blockstats'][0]['stats']['rd_bytes'] = 8192
        for trial in self.boot['trials']:
            trial.update(workload='bulk',warmup=trial['index']==1)
        doc = dict(metadata=dict(run_id='id',commit='base',phase='profile',
                                 profile=dict(observer='QMP')),
                   environment=dict(accel='kvm',cpus=[8]),status='completed',
                   events=events,workloads=dict(bulk=dict(boots=1)),
                   boots=[self.boot,dict(self.boot,system='Alter/Linux')])
        result = single(doc)
        self.assertTrue(result['diagnostic'])
        self.assertEqual(set(result['systems']),{'Linux','Alter/Linux'})
        for row in result['systems'].values():
            self.assertEqual(row['workloads']['bulk']['rd_bytes']['per_boot'],[0])
            self.assertEqual(row['metrics']['warmup_rd_bytes']['median'],4096)
            self.assertEqual(row['metrics']['other_rd_bytes']['median'],4096)
            phases = row['boots'][0]['command_io']['bulk']['phase_totals']
            self.assertEqual(phases['warmup']['rd_bytes'], 4096)
            self.assertEqual(sum(v['rd_bytes'] for v in phases.values()), 4096)
        with self.assertRaisesRegex(ValueError,'paired profile'):
            single(dict(doc,status='partial'))
        replay.return_value = dict(valid=False)
        with self.assertRaisesRegex(ValueError,'paired profile'):
            single(doc)
        replay.return_value = dict(valid=True)
        self.boot['samples'][0].pop('disk')
        with self.assertRaisesRegex(ValueError,'device windows'):
            single(doc)

    def test_reconcile_device_windows_with_boot_including_final_sync(self):
        for i, sample in enumerate(self.boot['samples']):
            sample['disk'] = dict.fromkeys(BLOCK, 0)
            sample['disk']['rd_bytes'] = 1 << i
        device = self.boot['blockstats'][0]['stats']
        device.update(rd_bytes=19,flush_operations=1)
        data = boot_costs(self.boot,self.events)
        self.assertEqual([data[phase+'_rd_bytes'] for phase in
                          ('setup','warmup','measured','verify','other')],[1,2,4,8,4])
        self.assertEqual(data['other_flush_operations'],1)
        device['rd_bytes'] = 14
        with self.assertRaisesRegex(ValueError,'exceed'):
            boot_costs(self.boot,self.events)
        self.boot['samples'][0].pop('disk')
        with self.assertRaisesRegex(ValueError,'command device'):
            boot_costs(self.boot,self.events)

    def test_workload_phase_totals_keep_repeated_setup_and_separate_verification(self):
        events = [dict(e, workload='copy') for e in self.events] * 2
        events += [dict(workload='hash', phase='timed', warmup=False)]
        samples = []
        for i in range(len(events)):
            disk = dict.fromkeys(BLOCK, 0)
            disk.update(rd_operations=i, rd_bytes=4096*i, wr_bytes=512, flush_operations=1)
            samples.append(dict(index=i, elapsed_ns=10, disk=disk))
        data = command_io(dict(samples=samples), events)
        copy = data['copy']['phase_totals']
        self.assertEqual({k:v['rd_operations'] for k,v in copy.items()},
                         dict(setup=4, warmup=6, measured=8, verify=10))
        self.assertEqual(copy['verify']['rd_bytes'], 40960)
        self.assertEqual(copy['setup']['wr_bytes'], 1024)
        self.assertEqual(copy['measured']['flush_operations'], 2)
        self.assertEqual(data['hash']['phase_totals'], dict(measured=dict(
            rd_operations=8, rd_bytes=32768, wr_operations=0, wr_bytes=512, flush_operations=1)))
        self.assertEqual([r['indices'] for r in data['copy']['volumes']], [[2], [6]])
        events[-1]['phase'] = 'setup'
        with self.assertRaisesRegex(ValueError, 'no measured'):
            command_io(dict(samples=samples), events)

    def test_flush_association_keeps_counts_and_excludes_warmups(self):
        events = [dict(workload='write', phase='timed', warmup=i == 0) for i in range(4)]
        self.assertEqual(command_io(self.boot,events),{})
        for i, row in enumerate(self.boot['samples']):
            row.update(elapsed_ns=10 + i, disk=dict.fromkeys(BLOCK,0))
            row['disk'].update(wr_bytes=4096, flush_operations=1 + int(i == 3),
                               flush_total_time_ns=100 if i == 0 else 2 * i)
        result = command_io(self.boot, events)['write']
        self.assertEqual([v['indices'] for v in result['volumes']],[[1,2],[3]])
        self.assertEqual(result['flush_ns']['maximum'],6)
        self.assertAlmostEqual(result['guest_flush_pearson_r'],1.0)
        for row in self.boot['samples']:
            row['disk']['flush_total_time_ns'] = 42
        self.assertIsNone(command_io(self.boot, events)['write']['guest_flush_pearson_r'])
        self.boot['samples'][2]['disk']['flush_total_time_ns'] = -1
        with self.assertRaisesRegex(ValueError,'command device'):
            boot_costs(self.boot,self.events)

    def test_missing_or_invalid_measurements(self):
        for field,value in [('trials',[]),('done_monotonic_ns',12),
                            ('samples',self.boot['samples'][:-1]),('status','error')]:
            with self.subTest(field=field),self.assertRaises(ValueError):
                boot_costs(dict(self.boot,**{field:value}),self.events)
        self.boot['blockstats'][0]['stats']['failed_rd_operations'] = 1
        with self.assertRaisesRegex(ValueError,'device'):
            boot_costs(self.boot,self.events)
