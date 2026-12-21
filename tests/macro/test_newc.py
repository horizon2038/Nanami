import unittest
from newc import align, members, replace_ext2, TARGET, TRAILER


def archive(items):
    out = bytearray()
    for i,(name,data) in enumerate(items):
        out += b'070701'
        for field in (i+1,0,0,0,1,0,len(data),0,0,0,0,len(name)+1,0):
            out += f'{field:08x}'.encode()
        for field in (name+b'\0',data):
            out += field
            out += bytes(align(len(out))-len(out))
    return bytes(out)+bytes(align(len(out),512)-len(out))


class BootImage(unittest.TestCase):
    def test_replacement(self):
        old = b'\x7fELFold'
        items = [(b'.',b''),(TARGET,old),(b'other',b'keep'),(TRAILER,b'')]
        original = archive(items)
        for body in (b'\x7fELF',b'\x7fELFnew',b'\x7fELFabcdE'):
            updated = replace_ext2(b'prefix'+original+b'end',old,body)
            self.assertEqual(len(updated),len(original)+9)
            self.assertEqual(updated[:6]+updated[-3:],b'prefixend')
            data = updated[6:-3]
            self.assertEqual([(k,data[a:b]) for k,_,a,b in members(data)],
                             [items[0],(TARGET,body),*items[2:]])
        for head,before,after in [(original,old,old*256),(original,old+b'x',old),
                                  (original[:230],old,old),(original[:-1]+b'x',old,old),
                                  (archive(items[:-1]+items[1:]),old,old),(original,old,b'')]:
            with self.assertRaises(ValueError):
                replace_ext2(head,before,after)
