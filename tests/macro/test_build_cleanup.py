import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from prepare import ARTIFACTS,prune_builds,recorded_build
from reference import sha


def record(bundle):
    boots = [dict(system=name,pair=0,status='completed',samples=[{}],trials=[dict(valid=ok)])
             for name,ok in [('Linux',True),('Alter/Linux',False)]]
    return dict(metadata=dict(finish='done',build_bundle=bundle),status='partial',
                events=[{}],workloads={'probe':{'boots':1}},boots=boots)


class FinishedImages(unittest.TestCase):
    def test_keep_incomplete_boot_pairs(self):
        for key,value in [('status','running'),('status','failed'),('boots',[]),('events',[])]:
            data = record('build')
            data[key] = value
            self.assertIsNone(recorded_build(data))
        for key,value in [('status','failed'),('samples',[]),('trials',[]),('system','Linux')]:
            data = record('build')
            data['boots'][1][key] = value
            self.assertIsNone(recorded_build(data))

    @patch('prepare.sp.run')
    def test_finished_error_only_releases_verified_old_scratch(self,probe):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            images = root/'builds'
            images.mkdir()
            dirs = []
            for index in range(4):
                path = images/(str(index)*40)
                path.mkdir()
                dirs.append(path)
                for name in ARTIFACTS:
                    (path/name).write_text(name)
                bundle = dict(owner='nanami-debian-macro-v1',commit=path.name,
                              files={k:sha(path/k) for k in ARTIFACTS})
                (path/'build.json').write_text(json.dumps(bundle))
                (root/f'{index}-macro-benchmark.json').write_text(json.dumps(record(bundle)))
            (dirs[0]/'disk.img').write_text('changed')
            probe.return_value.returncode = 0
            self.assertEqual(prune_builds(images,root,[dirs[-1]]),[])
            probe.return_value.returncode = 1
            self.assertEqual(prune_builds(images,root,[dirs[-1]]),[dirs[1].name])
            self.assertEqual(set(images.iterdir()),{dirs[0],dirs[2],dirs[3]})
            self.assertEqual(len(list(root.glob('*.json'))),4)
