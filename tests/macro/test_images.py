import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import images
import utd


@unittest.skipUnless(hasattr(os, 'memfd_create') and
                     all(shutil.which(c) for c in ('mke2fs','debugfs','e2fsck')),
                     'Linux memfd and ext2 tools required')
class ImageModes(unittest.TestCase):
    def test_nonexecutable_staging_preserves_guest_entry_points_and_data(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src, dst = root/'base', root/'guest'
            subprocess.run(['mke2fs','-q','-F','-t','ext2',src,'8M'],check=True,
                           stdout=subprocess.DEVNULL)
            def debug(command, target=src):
                return subprocess.check_output(['debugfs','-w','-R',command,target],
                                               stderr=subprocess.DEVNULL,
                                               env={**os.environ,'LC_ALL':'C'})
            program, plan = root/'program', root/'plan'
            program.write_bytes(b'\x7fELFguest')
            plan.write_bytes(b'command')
            for path in (program, plan):
                path.chmod(0o644)
            for parent in reversed(Path(images.AGENT).parents):
                if parent != Path('/'):
                    debug(f'mkdir {parent}')
            debug('mkdir /bin')
            debug('mkdir /nanami')
            session = root/'session'
            session.write_bytes(utd.SESSION)
            debug(f'write {session} /nanami/session-list')
            for name in ('posix-server','alter'):
                debug(f'write {program} /bin/{name}')
            files = {g:program for g in (images.AGENT,'/bin/alter-linux','/bin/negoto')}
            with patch.multiple(images,OFFSET=0,SIZE=src.stat().st_size):
                launch = dict(receiver=utd.embedded(program.read_bytes(),b'guest'))
                images.patch(src,dst,{**files,'/plan':plan},launch=launch)
                self.assertEqual(launch['session'],utd.SESSION.decode().strip())
                with self.assertRaisesRegex(ValueError,'receiver mismatch'):
                    bad = dict(receiver=utd.embedded(b'\x7fELFother',b'other'))
                    images.patch(src,root/'bad',files,launch=bad)
                with self.assertRaisesRegex(ValueError,'must launch'):
                    images.patch(src,root/'wrong',{**files,'/nanami/session-list':plan},launch={})
            for path in files:
                self.assertRegex(debug('stat '+path,dst),rb'Mode:\s+0755')
            self.assertRegex(debug('stat /plan',dst),rb'Mode:\s+0644')
            self.assertEqual(program.stat().st_mode & 0o777,0o644)
