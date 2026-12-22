import unittest
from unittest.mock import patch
from exit_trace import events,inspect,OLD_REJECTION


class ExitTrace(unittest.TestCase):
    def test_parse_padded_tags_and_preserve_order(self):
        lines = '\n'.join(['[       exit.map] group=3 begin=0x30000 len=0x7000 offset=0x2000',
                           '[exit.wait4] group=3 tid=3 target=-1 child=5 status=0x0',
                           '[        exit.pidfd] group=3 tid=3 fd=9 child=5 reaped=true options=0x5',
                           '[        alter/linux] fatal signal=11 pid=3 reason=1'])
        records = list(events(lines))
        self.assertEqual([x['kind'] for x in records],['map','wait4','pidfd','fatal'])
        self.assertEqual(records[0]['fields']['begin'],0x30000)
        self.assertEqual(records[1]['fields']['target'],-1)
        self.assertEqual(records[2]['fields']['reaped'],'true')
        self.assertEqual(records[-1]['line'],4)

    @patch('exit_trace.verify_trial')
    def test_recheck_only_the_old_rejection_with_real_trace_and_successful_guest(self,check):
        trial = dict(status='failed',exit=0,error=OLD_REJECTION,
                     artifacts={'serial.log':dict(text='[      exit.notify] parent=3 child=5 code=1 status=0')})
        doc = dict(schema_version='desktop-exits-1',status='partial',workload={'boots':1},
                   metadata=dict(commit='a',image_sha256='b',run_id='c'),boots=[trial])
        self.assertTrue(inspect(doc)['boots'][0]['padded_tag_rechecked'])
        check.assert_called_once()
        self.assertEqual(trial['status'],'failed')
        for change in [dict(exit=1),dict(error='other'),dict(artifacts={})]:
            self.assertFalse(inspect(dict(doc,boots=[dict(trial,**change)]))['boots'][0]['guest_checks_passed'])
        self.assertEqual(check.call_count,1)
        check.side_effect = ValueError('bad image')
        with self.assertRaisesRegex(ValueError,'bad image'):
            inspect(doc)
