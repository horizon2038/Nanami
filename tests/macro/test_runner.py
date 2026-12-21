import fcntl
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
from run import lock_runner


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
