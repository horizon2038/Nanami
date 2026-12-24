from copy import deepcopy
import unittest

import worker_pair


class WorkerPair(unittest.TestCase):
    def test_only_service_class_changes(self):
        original = b'@fork-local 4\n@placement 21 0\n@placement 22 0\n'
        self.assertEqual(worker_pair.placement(original, 0), original)
        self.assertEqual(worker_pair.placement(original, 1),
                         b'@fork-local 4\n@placement 21 1\n@placement 22 0\n')
        for bad in (original * 2, original[14:], original + b'@placement 21 1\n',
                    original.replace(b'21 0', b'21 1')):
            with self.assertRaises(ValueError):
                worker_pair.placement(bad, 1)

    def test_restrict_sources(self):
        worker_pair.check_sources(['tests/test.py', 'nanami/servers/uapi/src/os.rs',
                                   'nanami/servers/libs/nanami-runtime/src/vm_worker.rs'])
        for path in ('spencer', 'nanami/servers/boot-list', 'nanami/servers/uapi/src/lib.rs',
                     'nanami/servers/apps/alter/linux/src/receiver.rs', 'Cargo.lock'):
            with self.assertRaises(ValueError):
                worker_pair.check_sources([path])

    def test_different_offsets_same_receiver(self):
        def meta(commit, offset):
            r = dict(offset=offset, sha256='same', size=3112)
            return dict(commit=commit, binaries={'alpha': 'a'+commit, 'alter-linux': 'u'+commit,
                                                 'kernel': 'fixed'},
                        placement_boot_list='same', firmware='fixed', build_bundle='fixed',
                        alpha_build=dict(files=[]),
                        alter_build=dict(commit=commit, sha256='u'+commit, files=[],
                                         receiver=r, receiver_sha256='same'),
                        utd=dict(receiver=dict(r), session_sha256='same'))
        a, b = meta('before', 1100), meta('after', 1192)
        worker_pair.check_pair(a, b)
        for section, field in [(None, 'placement_boot_list'), (None, 'firmware'), (None, 'build_bundle'),
                               ('binaries', 'kernel'), ('alter_build', 'receiver_sha256'),
                               ('alter_build', 'commit'), ('utd', 'session_sha256')]:
            other = deepcopy(b)
            (other if not section else other[section])[field] = 'unexpected'
            with self.assertRaises(ValueError):
                worker_pair.check_pair(a, other)
