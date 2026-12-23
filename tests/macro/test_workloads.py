import unittest
from workloads import cases,plan


class Workloads(unittest.TestCase):
    def test_changed_sync_replaces_every_block_and_checks_both_generations(self):
        from images import dataset
        from pathlib import Path
        import subprocess
        import tempfile
        data = dataset()
        case = cases()['write-sync-changed']
        self.assertEqual(case.amount, len(data))
        self.assertEqual(len(data) % 65536, 0)
        self.assertTrue(all(any(data[i:i+4096]) for i in range(0, len(data), 4096)))
        _, events = plan({'write-sync-changed': case}, 1, 1)
        self.assertEqual([e['phase'] for e in events], ['setup', 'setup', 'timed', 'verify'] * 2)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root/'records').write_bytes(data)
            for e in events:
                argv = [s.replace('/opt/records', 'records').replace('/tmp/changed', 'changed')
                        for s in e['argv']]
                if argv[0] == '/usr/bin/dd':
                    self.assertIn('conv=fdatasync', argv)
                self.assertEqual(subprocess.check_output(argv, cwd=root),
                                 e['expected_stdout'].replace('/tmp/changed', 'changed').encode())
                expected = bytes(len(data)) if e['phase'] == 'setup' else data
                self.assertEqual((root/'changed').read_bytes(), expected)

    def test_tar_shards_checks_types_names_and_payloads(self):
        from pathlib import Path
        import os
        import subprocess
        import tempfile
        case = cases()['tar-shards']
        instructions, events = plan({'tar-shards': case}, 0, 1)
        self.assertLess(max(map(len, instructions.splitlines())), 8190)
        self.assertLess(max(len(arg.encode()) for e in events for arg in e['argv']), 4096)
        self.assertEqual([e['argv'] for e in events if e['phase']=='timed'], [case.command])
        self.assertEqual(case.amount, 2048)
        with tempfile.TemporaryDirectory() as tmp:
            def run(argv):
                return subprocess.check_output(argv, cwd=tmp, env=dict(os.environ, LC_ALL='C'))
            for argv, expected in case.series():
                self.assertEqual(run(argv), expected.encode())
            (listing, names), (content, hashes) = case.verify
            target = Path(tmp)/'shards'/'31'/'63'/'data'
            target.write_bytes(b'0'*64)
            self.assertEqual(run(listing), names.encode())
            self.assertNotEqual(run(content), hashes.encode())
            (target.parent/'unexpected').mkdir()
            self.assertNotEqual(run(listing), names.encode())

    def test_first_git_operation_has_no_repository_setup(self):
        from images import dataset
        from pathlib import Path
        import subprocess
        import tempfile
        case = cases()['git-hash-object']
        _, events = plan({'git-hash-object': case}, 1, 2)
        self.assertEqual([(e['phase'], e['warmup']) for e in events],
                         [('timed', True), ('timed', False), ('timed', False)])
        self.assertEqual(case.amount, len(dataset()))
        if not Path(case.command[0]).is_file():
            self.skipTest('requires Git')
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'records'
            path.write_bytes(dataset())
            result = subprocess.check_output([*case.command[:-1], str(path)], cwd=directory)
            self.assertEqual(result, case.stdout.encode())
            self.assertEqual(list(Path(directory).iterdir()), [path])


    def test_perl_scan_checks_every_record_and_order(self):
        from images import dataset
        from pathlib import Path
        import subprocess
        import tempfile
        case = cases()['perl-scan']
        _, events = plan({'perl-scan': case}, 1, 2)
        self.assertEqual([e['phase'] for e in events], ['timed'] * 3)
        if not Path(case.command[0]).is_file():
            self.skipTest('requires Perl')
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'records'
            def scan(data):
                path.write_bytes(data)
                return subprocess.check_output([*case.command[:-1], str(path)], text=True)
            data = dataset()
            self.assertEqual(scan(data), case.stdout)
            self.assertNotEqual(scan(data[:-64]), case.stdout)
            self.assertNotEqual(scan(data[64:128] + data[:64] + data[128:]), case.stdout)

    def test_shell_substitution_checks_process_identity_and_parent_state(self):
        import subprocess
        import shutil
        if not shutil.which('/usr/bin/bash'):
            self.skipTest('requires /usr/bin/bash')
        case = cases()['shell-substitution']
        def run(cmd):
            return subprocess.run(cmd, capture_output=True, text=True)
        result = run(case.command)
        self.assertEqual((result.returncode,result.stdout,result.stderr),(0,'8256\n',''))
        self.assertEqual(case.stdout,result.stdout)
        for wrong in (case.command[-1].replace('!=','=='),
                      case.command[-1].replace('path=${path##*/}', 'path=bad.csv'),
                      case.command[-1].replace('[[ $key', 'path=changed; [[ $key')):
            self.assertNotEqual(run([*case.command[:-1],wrong]).returncode,0)

    def test_bulk_outputs_cannot_survive_from_a_previous_trial(self):
        commands = cases()
        for name,paths in [('ffmpeg-encode',['frames.mkv','frames.raw']),
                           ('tar-create',['tree.tar']),('tar-extract',['tree.tar']),
                           ('openssl-encrypt',['cipher','clear']),('openssl-decrypt',['cipher','clear']),
                           ('zstd-compress',['/tmp/records.zst','/tmp/restored']),
                           ('zstd-decompress',['/tmp/records.zst','/tmp/restored'])]:
            with self.subTest(name=name):
                _,events = plan({name:commands[name]},1,2)
                for i in (-1,0,1):
                    group = [e for e in events if e['iteration']==i]
                    self.assertEqual(group[0]['phase'],'setup')
                    self.assertEqual(group[0]['argv'],['/usr/bin/rm','-f',*paths])
                    self.assertEqual([e['argv'] for e in group if e['phase']=='timed'],
                                     [commands[name].command])
                    self.assertEqual(group[-1]['phase'],'verify')
                    self.assertEqual(group[-1]['expected_stdout'].split()[0],
                                     commands['read-hash'].stdout.split()[0])

    def test_archive_boundaries_and_names_are_checked_separately_from_the_payload(self):
        from images import dataset
        from pathlib import Path
        import subprocess
        import tempfile
        from workloads import ENV

        commands = cases()
        create,extract = commands['tar-create'],commands['tar-extract']
        self.assertEqual(create.verify,extract.prepare[-3:-1])
        with tempfile.TemporaryDirectory() as tmp:
            def output(argv):
                return subprocess.check_output(argv,cwd=tmp,env=ENV,text=True)
            def verify(case,match):
                (listing,expected),(payload,checksum) = case.verify
                self.assertEqual(output(listing)==expected,match)
                self.assertEqual(output(payload),checksum)

            root = Path(tmp)
            (root/'input').write_bytes(dataset())
            for argv,expected in create.prepare:
                self.assertEqual(output([a.replace('/opt/records','input') for a in argv]),expected)
            output(create.command)
            verify(create,True)
            output(extract.prepare[-1][0])
            output(extract.command)
            verify(extract,True)

            # Preserve the concatenated bytes, order and file count.
            left,right = (root/'tree'/name for name in ('f000','f001'))
            a,b = left.read_bytes(),right.read_bytes()
            left.write_bytes(a[:-1])
            right.write_bytes(a[-1:]+b)
            output(create.command)
            verify(create,False)
            verify(extract,False)
            left.write_bytes(a)
            right.write_bytes(b)
            left.rename(left.with_name('f000a'))
            output(create.command)
            verify(create,False)
            verify(extract,False)

    def test_ciphertext_matches_the_pinned_data_and_public_test_vector(self):
        import hashlib
        import subprocess
        from images import dataset
        commands = cases()
        encrypt = commands['openssl-encrypt']
        decrypt = commands['openssl-decrypt']
        cipher_check = encrypt.verify[0]
        self.assertEqual(cipher_check,decrypt.prepare[-1])
        self.assertEqual(cipher_check[0],['/usr/bin/sha256sum','cipher'])
        source = dataset()
        data = subprocess.check_output(encrypt.command[:-4],input=source)
        self.assertEqual(len(source),len(data))
        self.assertNotEqual(source,data)
        self.assertEqual(hashlib.sha256(data).hexdigest()+'  cipher\n',cipher_check[1])

    def test_request_size_sweep_keeps_identical_input_and_checks_every_output(self):
        commands = cases()
        for kib in (4, 8, 16, 32, 64, 128):
            name = f'copy-{kib}k'
            case = commands[name]
            self.assertEqual(case.amount,commands['read-hash'].amount)
            self.assertEqual(case.command,['/usr/bin/dd','if=/opt/records','of=/tmp/records.dd',
                                           f'bs={kib}K','iflag=fullblock','status=none'])
            _, events = plan({name:case},1,3)
            self.assertEqual(len(events),12)
            for i in range(0,12,3):
                setup, copy, verify = events[i:i+3]
                self.assertEqual(setup['argv'],['/usr/bin/rm','-f','/tmp/records.dd'])
                self.assertEqual(copy['phase'],'timed')
                self.assertEqual(verify['argv'],['/usr/bin/sha256sum','/tmp/records.dd'])
                self.assertEqual(verify['expected_stdout'],
                                 commands['read-hash'].stdout.replace('/opt/records','/tmp/records.dd'))

    def test_repeated_file_read_has_one_process_and_sixteen_checked_results(self):
        commands = cases()
        one, repeated = [commands[k] for k in ('read-hash','read-hash-16')]
        self.assertEqual(repeated.command,[one.command[0]] + one.command[1:]*16)
        self.assertEqual(repeated.amount,16*one.amount)
        self.assertEqual(repeated.stdout,16*one.stdout)
        self.assertLessEqual(len(repeated.stdout.encode()),4096)
        _,events = plan({'read-hash-16':repeated},1,3)
        self.assertEqual([e['iteration'] for e in events],[-1,0,1,2])
        self.assertTrue(all(e['phase']=='timed' and e['expected_stdout']==repeated.stdout
                            for e in events))

    def test_package_and_clean_build_have_the_same_checked_sources(self):
        import gzip
        import io
        from pathlib import Path
        import subprocess
        import tarfile
        import tempfile
        from analyze import unverified_jobserver
        from dataclasses import asdict

        commands = cases()
        install = commands['dpkg-install']
        build = commands['unpack-build-j1']
        parallel = commands['unpack-build-j4-pipe']
        self.assertEqual(build.prepare,parallel.prepare)
        self.assertFalse(unverified_jobserver(asdict(parallel)))
        self.assertIn('--root=/tmp/macro-dpkg',install.command)
        self.assertIn('--admindir=/tmp/macro-dpkg/var/lib/dpkg',install.verify[0][0])
        self.assertEqual(install.verify[0][1],'install ok installed macro-source 1.0 all\n')
        for case in (install,build,parallel):
            _,events = plan({'case':case},1,1)
            self.assertEqual([e['phase'] for e in events],['setup']*3+['timed']+['verify']*2
                             +['setup']*3+['timed']+['verify']*2)
            self.assertIn('rm -rf',case.prepare[0][0][-1])
        with tempfile.TemporaryDirectory() as tmp:
            def capture(argv):
                return subprocess.check_output(argv,cwd=tmp)
            # Test fixture creation and extraction only. dpkg installation
            # and the absolute paths in the plans run in disposable VMs.
            for case in (install,build):
                for argv,expected in case.prepare[1:]:
                    self.assertEqual(capture(argv),expected.encode())
            deb = install.command[-1]
            self.assertEqual(capture(['dpkg-deb','--field',deb,'Package']),b'macro-source\n')
            raw = capture(['dpkg-deb','--fsys-tarfile',deb])
            self.assertEqual(raw,gzip.decompress((Path(tmp)/'macro-source.tar.gz').read_bytes()))
            with tarfile.open(fileobj=io.BytesIO(raw)) as tar:
                members = [f for f in tar if f.isfile()]
                self.assertEqual(len(members),10)
                self.assertTrue(all(f.name.startswith('./usr/src/macro-source/') for f in members))
            self.assertEqual(capture(['dpkg-deb','--extract',deb,'dest']),b'')
            for case,root in [(install,'/tmp/macro-dpkg'),(build,'/tmp/macro-build')]:
                argv,expected = next(item for item in case.verify if item[0][0]=='/usr/bin/sha256sum')
                actual = capture([a.replace(root,'dest') for a in argv])
                self.assertEqual(actual,expected.replace(root,'dest').encode())
