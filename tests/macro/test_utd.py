import unittest
import utd


class UnderTheDesk(unittest.TestCase):
    def test_exact_session(self):
        self.assertIn('--mode utd', utd.launch(utd.SESSION)['session'])
        for wrong in [b'', utd.SESSION * 2, utd.SESSION.replace(b'utd', b'other')]:
            with self.assertRaises(ValueError):
                utd.launch(wrong)

    def test_receiver_in_final_server(self):
        body = b'\x7fELFcode1234'
        record = utd.embedded(body, b'code')
        utd.check_embedding(body, record)
        for invalid in (body[:6], body.replace(b'code', b'CODE')):
            with self.assertRaises(ValueError):
                utd.check_embedding(invalid, record)
        for blob in [b'',b'other',b'4' * 2]:
            with self.assertRaises(ValueError):
                utd.embedded(body, blob)
        with self.assertRaises(ValueError):
            utd.embedded(body * 2, b'code')

    def test_epoch_and_mode(self):
        line = '[   alter.scope-utd] epoch=4 other=0 fast=48 saved=1 private=0 shared=0 declined=0'
        self.assertIsNone(utd.routes([], 4))
        self.assertEqual(utd.routes([line], 4, True)['private'], 0)
        self.assertEqual(utd.routes([line.replace('shared=0','shared=4')], 4, True)['shared'], 4)
        for invalid in [[], [line, line], [line + ' extra'], [line.replace('epoch=4','epoch=3')],
                        [line.replace('other=0','other=1')], [line.replace('private=0','private=49')],
                        [line.replace('48',str(1 << 64))], [line.replace('48','0').replace('saved=1','saved=0')]]:
            with self.assertRaises(ValueError):
                utd.routes(invalid, 4, True)

    def test_receiver_handback_distinguishes_zero_from_absence(self):
        line = '[   alter.scope-peer] epoch=1 eligible=8 longest=8 handbacks=1 local=4096'
        self.assertIsNone(utd.peer([], 1))
        self.assertEqual(utd.peer([line], 1)['local'], 4096)
        self.assertEqual(utd.peer([line.replace('4096','0')], 1)['local'], 0)
        for rows in [[line,line], [line.replace('longest=8','longest=9')],
                     [line.replace('handbacks=1','handbacks=0')], [line.replace('epoch=1','epoch=2')]]:
            with self.assertRaises(ValueError):
                utd.peer(rows, 1)
