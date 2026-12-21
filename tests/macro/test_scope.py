import io
import struct
import unittest

from machine import scope_packet


class Scope(unittest.TestCase):
    def packet(self, **overrides):
        header = dict(magic=0x00315043534e414e,epoch=1,mode=1,start=12,end=123,
                      valid=1,slots=513,clock=2)
        header.update(overrides)
        totals = [0]*1026
        totals[118:120] = [65,100]
        return io.BytesIO(b'SCOPE 8272\n'+struct.pack('<1034Q',*header.values(),*totals))

    def test_counter_readout(self):
        self.assertIsNone(scope_packet(io.BytesIO(b'SCOPE 0\n')))
        data = scope_packet(self.packet())
        self.assertEqual(data['syscalls'],{'59':dict(calls=65,elapsed_ns=100)})

    def test_reject_invalid_or_unverified_packet(self):
        for mutation in [dict(magic=0),dict(valid=0),dict(clock=1),dict(epoch=0),
                         dict(mode=0),dict(slots=0),dict(end=100),dict(end=0)]:
            with self.assertRaises(ValueError):
                scope_packet(self.packet(**mutation))
        with self.assertRaises(EOFError):
            scope_packet(io.BytesIO(b'SCOPE 8272\n'))
