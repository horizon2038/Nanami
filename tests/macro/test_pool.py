import unittest
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch
from pool import ALTER, LINUX, pool
from boot_variation import readiness,figures


class Balanced(unittest.TestCase):
    def test_readiness_plot_retains_each_boot_and_converts_units(self):
        points = dict(boot_to_ready_ns=[1_000_000_000,2_000_000_000],
                      command_median_ns=[5_000_000,500_000_000])
        rows = {arm:{'build-j1':points} for arm in ('before','after')}
        with TemporaryDirectory() as root:
            out = Path(root)/'plots'
            figures(dict(systems={ALTER:rows,LINUX:rows}),out)
            for name in ['linux','alter-linux']:
                text = (out/(name+'-build-j1.tex')).read_text()
                self.assertEqual(text.count('(1,5)'),2)
                self.assertEqual(text.count('(2,500)'),2)

    def test_readiness_matches_each_boot_without_changing_samples(self):
        boots = [dict(boot_monotonic_ns=i,ready_monotonic_ns=2*i) for i in [4,1,3,2]]
        medians = [10,40,20,30]
        context = readiness(boots,medians)
        self.assertEqual(context['boot_to_ready_ns'],[4,1,3,2])
        self.assertAlmostEqual(context['pearson_r'],-1)
        self.assertIsNone(readiness(boots,[10]*4)['pearson_r'])
        self.assertIsNone(readiness(boots[:3],medians[:3])['pearson_r'])
        self.assertIsNone(readiness([{},{}],[1,2]))
        for altered in [boots[:3],boots[:3]+[{}],boots[:3]+[dict(boot_monotonic_ns=9,ready_monotonic_ns=8)]]:
            with self.assertRaises(ValueError):
                readiness(altered,medians)

    def setUp(self):
        # These fixtures start with decoded timings. test_paired exercises
        # raw command replay separately, including stale saved trial indices.
        self.enterContext(patch('analyze.replayed_pair',return_value=True))

    def pair(self,number,arm):
        meta = dict(commit=arm,run_id=str(number),phase='candidate' if arm else 'baseline',
                    binaries={'alter-linux':arm,'other':1},base_commit=0,firmware={},runner_dependencies={},
                    alter_build=dict(receiver_sha256='same',commit=arm,sha256=arm),
                    scripts={k:1 for k in ('machine.py','measure.c','run.py','images.py')},build='same')
        boots = []
        for name in (LINUX,ALTER):
            ns = 100 if name==LINUX else (200 if arm else 400)
            boots.append(dict(system=name,status='completed',affinity_verified=True,pair=0,
                trials=[dict(valid=True,warmup=False,workload='cmd',index=0)],
                samples=[dict(index=0,elapsed_ns=ns,host_elapsed_ns=ns,monotonic_ns=ns)]))
        return dict(metadata=meta,environment={},status='completed',boots=boots,
                    workloads={'cmd':dict(boots=1,iterations=1,amount=1,unit='test')})

    def bundle(self,number,arm,service):
        doc = self.pair(number,arm)
        m = doc['metadata']
        del m['base_commit'],m['alter_build']
        files = {k:k for k in ('kernel','alpha','ext2-server','alter-linux','alter','posix-server','negoto')}
        files[service] += str(arm)
        esp = {k:files[k] for k in ('kernel','alpha','ext2-server')}
        components = {'/bin/'+k:v for k,v in files.items() if k not in esp}
        components.update({'/nanami/system-list':'system','/nanami/session-list':'session',
                           '/bin/alter-freebsd':'freebsd'})
        esp['disk.img'] = 'disk'+str(number)
        m.update(binaries=files,plan_sha256='plan',submodules={},rustc='rustc',gcc='gcc',clang='clang',
                 linux='linux',debian='debian',image_sha256='image'+str(number),
                 build_bundle=dict(owner='nanami-alpha-core-placement',commit=arm,
                     deb_disk_donor='donor',source='full',placement='default',
                     components=components,file_sha256=esp))
        return doc

    @patch('pool.compatible',return_value=True)
    def test_smp_profiles_require_complete_matching_device_counters(self,_):
        from pool import BLOCK
        a = [self.bundle(i,0,'ext2-server') for i in (1,4)]
        b = [self.bundle(i,1,'ext2-server') for i in (2,3)]
        with patch.dict(a[1]['boots'][0]['samples'][0],disk={}), self.assertRaises(ValueError):
            pool(a,b)
        for doc in a+b:
            doc['metadata'].update(phase='profile',
                profile={'observer':'QMP counters at host receipt of each BEGIN/END'})
            for boot in doc['boots']:
                boot['samples'][0]['disk'] = dict.fromkeys(BLOCK,4)
        result = pool(a,b)
        self.assertTrue(result['diagnostic'])
        row = result['workloads']['cmd'][ALTER]
        self.assertNotIn('time_ratio',row)
        self.assertEqual(row['after']['rd_operations']['per_boot'],[4,4])
        meta,boot = b[1]['metadata'],b[1]['boots'][0]
        sample = boot['samples'][0]
        for target,update in [
                (meta,dict(phase='candidate')),
                (meta['profile'],dict(server_sha256='instrumented')),
                (meta['profile'],dict(observer='different')),
                (boot,dict(block_trace=[])),
                (sample,dict(disk={})),
                (sample['disk'],dict(rd_bytes=True)),
                (sample['disk'],dict(wr_operations=-1)),
                (sample['disk'],dict(failed_rd_operations=1))]:
            with self.subTest(update=update),patch.dict(target,update),self.assertRaises(ValueError):
                pool(a,b)

    @patch('pool.compatible',return_value=True)
    def test_full_builds_require_one_changed_service_and_fixed_inputs(self,_):
        for service in ('alpha','ext2-server','alter-linux'):
            a = [self.bundle(i,0,service) for i in (1,4)]
            b = [self.bundle(i,1,service) for i in (2,3)]
            result = pool(a,b)
            self.assertEqual(result['workloads']['cmd'][ALTER]['time_ratio'],.5)
            self.assertEqual(result['smp_builds'][1][1]['disk'],'disk3')
            for doc in b:
                doc['metadata']['build_bundle']['components']['/bin/alter-freebsd'] = 'rebuilt'
            if service=='alter-linux':
                self.assertEqual(pool(a,b)['component_changes']['/bin/alter-freebsd'],['freebsd','rebuilt'])
                for doc in b:
                    doc['metadata']['build_bundle']['components']['/nanami/system-list'] = 'changed'
                with self.assertRaisesRegex(ValueError,'unexpected SMP components'):
                    pool(a,b)
            else:
                with self.assertRaisesRegex(ValueError,'unexpected SMP components'):
                    pool(a,b)
            for doc in b:
                doc['metadata']['build_bundle']['components'].update(
                    {'/bin/alter-freebsd':'freebsd','/nanami/system-list':'system'})
            with self.assertRaisesRegex(ValueError,'mixed SMP'):
                pool([self.pair(1,0),a[1]],b)
            m = b[1]['metadata']
            d = m['build_bundle']
            for target,key in ((m,'plan_sha256'),(m,'rustc'),(d,'placement'),(d,'commit'),
                               (d,'deb_disk_donor'),(d['components'],'/bin/other'),
                               (d['file_sha256'],service),(m['binaries'],'kernel')):
                with self.subTest(service=service,key=key),patch.dict(target,{key:'different'}):
                    with self.assertRaises(ValueError):
                        pool(a,b)
            for doc in b:
                m = doc['metadata']
                m['binaries']['kernel'] = m['build_bundle']['file_sha256']['kernel'] = 'new'
            with self.assertRaisesRegex(ValueError,'one Alpha, ext2 or Alter/Linux'):
                pool(a,b)

    @patch('pool.compatible',return_value=True)
    def test_reject_changed_validation_logic(self,_):
        a,b = [self.pair(i,0) for i in (1,4)],[self.pair(i,1) for i in (2,3)]
        for doc in a+b:
            doc['metadata']['scripts']['validation.py'] = 'first'
        pool(a,b)
        b[0]['metadata']['scripts']['validation.py'] = 'other'
        with self.assertRaisesRegex(ValueError,'measurement code'):
            pool(a,b)

    @patch('pool.compatible',return_value=True)
    def test_distinct_links_preserve_build_identity_and_missing_load_hashes(self,_):
        a,b = [self.pair(i,0) for i in (1,4)],[self.pair(i,1) for i in (2,3)]
        self.assertNotIn('alter_rebuilds',pool(a,b))
        m = b[1]['metadata']
        m['binaries']['alter-linux'] = 2
        m['alter_build'].update(sha256=2,loaded_sha256='load')
        builds = pool(a,b)['alter_rebuilds']
        self.assertEqual(builds['sha256'],[[0,0],[1,2]])
        self.assertEqual(builds['loaded_sha256'],[[None,None],[None,'load']])

    @patch('pool.compatible',return_value=True)
    def test_independent_reports_omit_every_boot_of_an_unsupported_package(self,_):
        a,b = [self.pair(i,0) for i in (1,4)],[self.pair(i,1) for i in (2,3)]
        for doc in a+b:
            doc['events'] = [dict(workload=name) for name in ('cmd','other','same-package')]
            for name in ('other','same-package'):
                doc['workloads'][name] = dict(doc['workloads']['cmd'],package='other')
                for boot in doc['boots']:
                    index = len(boot['samples'])
                    boot['trials'].append(dict(boot['trials'][0],workload=name,index=index))
                    boot['samples'].append(dict(boot['samples'][0],index=index))
        bad = b[1]['boots'][1]
        bad['samples'][1]['unsupported'] = ['unsupported syscall 444']
        bad['trials'][1].update(valid=False,iteration=-1,warmup=True,errors=['unsupported syscall'])
        b[1]['status'] = 'partial'
        with self.assertRaises(ValueError):
            pool(a,b)
        row = pool(a,b,independent=True)
        self.assertEqual(set(row['workloads']),{'cmd'})
        self.assertEqual(set(row['excluded']),{'other','same-package'})
        self.assertEqual(row['independent']['run_status']['3'],'partial')
        self.assertEqual(row['independent']['invalid']['other']['3']['invalid'][ALTER][0]['iteration'],-1)
        bad['status'] = 'failed'
        with self.assertRaises(ValueError):
            pool(a,b,independent=True)
        bad['status'] = 'completed'
        bad['diagnostics'] = bad['samples'][1].pop('unsupported')
        with self.assertRaises(ValueError):
            pool(a,b,independent=True)

    @patch('pool.compatible',return_value=True)
    def test_weight_and_provenance(self,_):
        a,b = [self.pair(i,0) for i in (1,4)],[self.pair(i,1) for i in (2,3)]
        row = pool(a,b)['workloads']['cmd']
        self.assertEqual(row[ALTER]['time_delta_pct'],-50)
        self.assertEqual(row[LINUX]['time_ratio'],1)
        for left,right in [(a,b[::-1]),(a,b[:1]),(a,[b[0],b[0]]),(a,[b[0],self.pair(5,1)])]:
            with self.assertRaises(ValueError):
                pool(left,right)
        b[0]['metadata']['binaries']['other'] = 2
        with self.assertRaises(ValueError):
            pool(a,b)

    def test_arrival_jitter_keeps_all_timed_rows_and_excludes_warmup(self):
        from clock_check import compare
        before,after = self.pair(1,0),self.pair(2,1)
        boot = after['boots'][1]
        boot['samples'][0]['host_elapsed_ns'] = 100
        boot['trials'].append(dict(boot['trials'][0],warmup=True,index=1))
        result = compare((before,after),ALTER,'cmd')
        self.assertEqual(result['time_ratio'],dict(elapsed_ns=.5,monotonic_ns=.5,host_elapsed_ns=.25))
        self.assertEqual(len(result['after']['review']),1)
        self.assertEqual(result['after']['review'][0]['index'],0)
        boot['samples'][0]['monotonic_ns'] = 0
        with self.assertRaises(ValueError):
            compare((before,after),ALTER,'cmd')

    def test_order_uses_run_boundaries_and_keeps_the_candidate_in_the_numerator(self):
        from clock_check import by_order
        def times(values):
            return dict(clocks=dict(elapsed_ns=dict(per_boot=values)))
        data = {LINUX:dict(before=times([4,6,4,4]),after=times([8,12,4,4])),
                ALTER:dict(before=times([5,15,8,12]),after=times([8,12,4,6]))}
        record = dict(runs=[['a1','a2'],['b1','b2']],baseline_first=[False,True])
        ba,ab = by_order(record,data)
        self.assertEqual((ba['order'],ab['order']),('BA','AB'))
        self.assertEqual(ba['systems'][LINUX]['ratio'],2)
        self.assertEqual(ba['normalized_ratio'],.5)
        self.assertEqual(ab['systems'][ALTER]['ratio'],.5)
        self.assertEqual(ab['systems'][ALTER]['before_ns'],[8,12])
        with self.assertRaises(ValueError):
            by_order(dict(record,baseline_first=[True]),data)

    @patch('pool.compatible',return_value=True)
    def test_filesystem_donor(self,_):
        a,b = [self.pair(i,0) for i in (1,4)],[self.pair(i,1) for i in (2,3)]
        for d in a+b:
            m = d['metadata']
            m.pop('alter_build')
            m['binaries'] = {'alter-linux':0,'ext2-server':m['commit']}
            if m['commit']:
                m['ext2_build'] = dict(commit=1,sha256=1,base_sha256=0)
            else:
                m.pop('base_commit')
        self.assertEqual(pool(a,b)['workloads']['cmd'][ALTER]['time_ratio'],.5)
        b[1]['metadata']['ext2_build']['base_sha256'] = 1
        with self.assertRaises(ValueError):
            pool(a,b)

    @patch('pool.compatible',return_value=True)
    def test_pooled_plots_reconcile_every_boot_and_refuse_stale_inputs(self,_):
        import json
        from pathlib import Path
        import tempfile
        from plots import pooled_views
        from analyze import summary
        a,b = [self.pair(i,0) for i in (1,4)],[self.pair(i,1) for i in (2,3)]
        with tempfile.TemporaryDirectory() as tmp:
            for doc in a+b:
                meta = doc['metadata']
                meta['run_id'] = f"20261221T00000{meta['run_id']}Z"
                path = Path(tmp)/(meta['run_id']+'-macro-benchmark.json')
                path.write_text(json.dumps(doc))
            record = pool(a,b)
            first,last = pooled_views(record, Path(tmp))
            for doc,value in ((first,400),(last,200)):
                self.assertEqual([boot['pair'] for boot in doc['boots']], [0,0,1,1])
                row = summary(doc)['cmd']
                self.assertTrue(row['eligible'])
                self.assertEqual(row[ALTER]['elapsed_ns']['per_boot'],[value,value])
            b[-1]['boots'][-1]['samples'][0]['elapsed_ns'] += 1
            path.write_text(json.dumps(b[-1]))
            with self.assertRaises(ValueError):
                pooled_views(record, Path(tmp))

    @patch('pool.compatible',return_value=True)
    def test_alpha_pair_rejects_mixed_payloads_and_booters(self,_):
        from alpha_payload import LAUNCH_SYMBOLS
        a,b = [self.pair(i,0) for i in (1,4)],[self.pair(i,1) for i in (2,3)]
        for d in a+b:
            m = d['metadata']
            m.pop('alter_build')
            m['binaries'] = {'alter-linux':0,'alpha':m['commit']}
            m['alpha_build'] = dict(commit=m['commit'],sha256=m['commit'],base_sha256=3,
                                    full_sha256=3+m['commit'],loaded_sha256='bytes',
                                    launch_symbols=dict.fromkeys(LAUNCH_SYMBOLS,4096))
        self.assertEqual(pool(a,b)['workloads']['cmd'][ALTER]['time_ratio'],.5)
        for key in ('base_sha256','loaded_sha256','launch_symbols','sha256','commit'):
            build = b[1]['metadata']['alpha_build']
            with patch.dict(build,{key:'changed'}), self.assertRaises(ValueError):
                pool(a,b)
