import fcntl
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
from run import lock_runner
from contrast import verify_pair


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
