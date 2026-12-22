from datetime import datetime
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import cleanup
from analyze import analyze
from result_time import SUFFIX, history, instant, order_key, result_path, stamp, valid
from migrate_times import local_id, migrate


class RecordTime(unittest.TestCase):
    def test_syscall_style_and_order_across_midnight(self):
        a = '20261221T235959Z'
        b = '2026-12-22T09:00:00+09:00'
        self.assertEqual(stamp(datetime.fromisoformat('2026-12-22T09:00:00.222222+09:00')),b)
        self.assertEqual(order_key(b),'20261222T000000Z')
        self.assertEqual(order_key('2026-12-21T19:00:00-05:00'),order_key(b))
        self.assertLess(order_key(a),order_key(b))
        with tempfile.TemporaryDirectory() as name:
            folder = Path(name)
            for run in [a,b]:
                (folder/(run+SUFFIX)).touch()
            self.assertEqual([p.name for p in history(folder)],[b+SUFFIX,a+SUFFIX])

    def test_validation_precedes_path_lookup(self):
        for malformed in ['../out','20260230T000000Z','2026-12-22T09:00:00',
                          '2026-12-22T09:00:00+09:60','2026-12-22T00:00:00+00:00/../other']:
            self.assertFalse(valid(malformed))
            with self.assertRaises(ValueError):
                result_path(Path('.'),malformed)

    def test_comparison_skips_future_records_across_offsets(self):
        def record(ident,phase):
            return dict(metadata=dict(run_id=ident,phase=phase),schema_version=1,
                        status='completed',workloads={},boots=[])
        baseline = '20261221T235958Z'
        last = '2026-12-21T18:59:59-05:00'
        current = record('2026-12-22T09:00:00+09:00','candidate')
        with tempfile.TemporaryDirectory() as d:
            bench = Path(d)
            for ident,phase in [(baseline,'baseline'),(last,'candidate'),
                                ('2026-12-22T00:00:01+00:00','candidate')]:
                (bench/(ident+SUFFIX)).write_text(json.dumps(record(ident,phase)))
            with patch('analyze.compatible',return_value=True), patch(
                    'analyze.compare',side_effect=lambda _,prior:prior['metadata']['run_id']):
                result = analyze(current,bench)
            self.assertEqual(result['previous'],last)
            self.assertEqual(result['baseline'],baseline)

    def test_cleanup_keeps_latest_two_instants_across_formats(self):
        ids = ['20261221T235959Z','2026-12-22T09:00:00+09:00',
               '2026-12-21T19:00:01-05:00']
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            for ident in ids:
                folder = root/ident
                folder.mkdir()
                (folder/'owner').write_text('nanami-debian-macro-v1 '+ident+'\n')
            with patch('cleanup.sp.run') as probe, patch('cleanup.archived',return_value=None) as check:
                probe.return_value.returncode = 1
                self.assertEqual(cleanup.prune(root,root),[])
                check.assert_called_once_with(root/ids[0],root)

    def test_roundtrip_archive_and_legacy_lookup(self):
        ident = '20261221T235959Z'
        doc = dict(status='partial',metadata=dict(run_id=ident,start='2026-12-21T23:59:59.123456+00:00',
                   finish='2026-12-22T00:00:00.555555+00:00',duration_s=1.432099),
                   boots=[dict(samples=[dict(elapsed_ns=987654321)])],
                   analysis=dict(previous=dict(run_id='20261221T230000Z')))
        with tempfile.TemporaryDirectory() as d:
            bench = Path(d)
            src = bench/(ident+SUFFIX)
            src.write_text(json.dumps(doc))
            before = src.read_bytes()
            dest = bench/(local_id(ident)+SUFFIX)
            dest.write_text('other')
            with self.assertRaises(FileExistsError):
                migrate(bench)
            self.assertEqual(dest.read_text(),'other')
            self.assertEqual(src.read_bytes(),before)
            dest.unlink()
            self.assertEqual(migrate(bench),1)
            self.assertEqual(migrate(bench),0)
            self.assertEqual(result_path(bench,ident).read_bytes(),before)
            self.assertEqual(history(bench),[dest])
            updated = json.loads(dest.read_bytes())
            self.assertEqual(updated['metadata']['run_id'],local_id(ident))
            self.assertEqual(instant(updated['metadata']['start']),instant(ident))
            self.assertEqual(updated['metadata']['duration_s'],doc['metadata']['duration_s'])
            self.assertEqual(updated['boots'],doc['boots'])
            self.assertEqual(updated['analysis']['previous']['run_id'],local_id('20261221T230000Z'))
