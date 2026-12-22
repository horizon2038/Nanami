import fcntl
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
from run import lock_runner, verify_ext2_source
from contrast import ext2_source_changes, verify_pair


class StoragePair(unittest.TestCase):
    def test_pressure_logging_is_never_eligible_for_timings(self):
        from run import pressure_observer
        with tempfile.TemporaryDirectory() as folder:
            server = Path(folder)/'ext2'
            server.write_bytes(b'server')
            normal = dict(phase='candidate')
            pressure_observer(normal,server)
            self.assertNotIn('profile',normal)
            server.write_bytes(b'[ext2.pressure] bytes=')
            with self.assertRaisesRegex(ValueError,'diagnostic'):
                pressure_observer(normal,server)
            meta = dict(phase='profile',profile={})
            pressure_observer(meta,server)
            self.assertIn('ext2_pressure',meta['profile'])

    def test_ext2_source_records_match_the_donor_elf(self):
        from unittest.mock import Mock
        donor = Mock()
        donor.read_bytes.return_value = b'elf'
        info = dict(commit='new',sha256='file')
        source = dict(info,base='old',loaded_sha256='loaded')
        with patch('run.loaded_elf',return_value='loaded') as load:
            verify_ext2_source(source,'old',info,donor)
            load.assert_called_once_with(b'elf')
            for field in source:
                with self.assertRaises(ValueError):
                    verify_ext2_source({**source,field:'wrong'},'old',info,donor)

    @patch('contrast.read')
    def test_ext2_build_requires_an_isolated_change(self,read):
        source = 'nanami/servers/core-services/ext2-server/src/block_cache.rs'
        read.return_value = source
        self.assertEqual(ext2_source_changes('before','after'),[source])
        read.assert_called_once_with('git','diff','--name-only','before','after','--','nanami','spencer')
        for other in ('',source+'\nspencer',source+'\nnanami/servers/apps/alter/Cargo.toml'):
            read.return_value = other
            with self.assertRaisesRegex(ValueError,'limited to the ext2 server'):
                ext2_source_changes('before','after')


class ScopedPair(unittest.TestCase):
    @staticmethod
    def doc(digest):
        return dict(metadata=dict(phase='profile',alter_build=dict(sha256=digest,receiver_sha256='same'),
            binaries={'alter-linux':digest,'alpha':'same'},
            profile=dict(feature='syscall-scope',server_sha256=digest,scope_tsc_hz=123)))

    @patch('contrast.compare')
    def test_scoped_comparisons_require_matching_observers(self,compare):
        a,b = self.doc('one'),self.doc('two')
        verify_pair(a,b)
        compare.assert_called_once_with(b,a)
        for field,value in [('feature','off'),('server_sha256','bad'),('scope_tsc_hz',234)]:
            b = self.doc('two')
            b['metadata']['profile'][field] = value
            with self.assertRaises(ValueError):
                verify_pair(a,b)


class Exclusive(unittest.TestCase):
    @patch('run.sp.run')
    def test_lock_is_held_until_the_caller_closes_the_file(self,probe):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp)/'lock'
            with path.open('a') as waiter:
                with path.open('a') as active:
                    probe.return_value.returncode = 1
                    lock_runner(active,True)
                    with self.assertRaises(BlockingIOError):
                        lock_runner(waiter,False)
                    probe.assert_called_once()
                lock_runner(waiter,False)
                with path.open('a') as other:
                    with self.assertRaises(BlockingIOError):
                        fcntl.flock(other,fcntl.LOCK_EX|fcntl.LOCK_NB)

    @patch('run.sp.run')
    def test_foreign_vm_is_rejected(self,probe):
        with tempfile.TemporaryFile() as lock:
            probe.return_value.returncode = 0
            with self.assertRaises(RuntimeError):
                lock_runner(lock,True)


class Checkpoints(unittest.TestCase):
    def setUp(self):
        from types import SimpleNamespace
        self.opts = SimpleNamespace(boots=2,accel='kvm',timeout=42,phase='profile',scope=False)
        self.doc = dict(boots=[],events=[dict(workload='cmd',phase='timed',iteration=0,
                                              expected_stdout='')])
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.path = Path(temp.name)/'checkpoint.json'

    @patch('builtins.print')
    def paired(self,guest,_):
        from run import run_pairs
        with patch('run.boot',side_effect=guest):
            run_pairs(self.opts,self.doc,self.path,self.path.parent,None,None,[8],None,False)

    def test_first_linux_record_and_every_guest_are_saved_before_next_launch(self):
        import json
        def guest(name,*args,**kwargs):
            if self.doc['boots']:
                self.assertEqual(json.loads(self.path.read_bytes()),self.doc)
                self.assertTrue(self.doc['boots'][-1]['trials'][0]['valid'])
            stream = dict(truncated=False,base64='')
            row = dict(exit_code=0,elapsed_ns=1,monotonic_ns=1,stdout=stream,stderr=stream,
                       host_threads=dict(first_read_ns=(11,12),last_read_ns=(23,24)))
            return dict(system=name,samples=[row],status='completed')
        self.paired(guest)
        saved = json.loads(self.path.read_bytes())
        self.assertEqual(saved,self.doc)
        self.assertEqual([(b['system'],b['pair']) for b in saved['boots']],
                         [('Linux',0),('Alter/Linux',0),('Alter/Linux',1),('Linux',1)])
        self.assertEqual(saved['boots'][0]['samples'][0]['host_threads']['first_read_ns'],[11,12])

    def test_lossy_fields_do_not_poison_the_last_checkpoint(self):
        import json
        from run import save
        save(self.path,self.doc)
        for bad in ({1:'number','1':'text'},float('nan')):
            with self.assertRaises(ValueError):
                self.paired(lambda *a,**kw: dict(diagnostic=bad))
            self.assertEqual(self.doc['boots'],[])
            self.assertEqual(json.loads(self.path.read_bytes()),self.doc)
            self.assertEqual(list(self.path.parent.iterdir()),[self.path])

    def test_short_write_or_failed_publish_retains_previous_checkpoint(self):
        import os
        from run import save
        save(self.path,self.doc)
        previous = self.path.read_bytes()
        for failure,exc in [(patch('run.os.fsync',side_effect=lambda fd:os.ftruncate(fd,1)),ValueError),
                            (patch('run.os.replace',side_effect=OSError('publish failed')),OSError)]:
            with failure,self.assertRaises(exc):
                self.paired(lambda *a,**kw: dict(system='Linux',samples=[]))
            self.assertEqual(self.doc['boots'],[])
            self.assertEqual(self.path.read_bytes(),previous)
            self.assertEqual(list(self.path.parent.iterdir()),[self.path])
