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

    def test_first_and_archived_alpha_are_replaced_together(self):
        from newc import replace_alpha
        old,new = b'\x7fELFalpha',b'\x7fELFother'
        def make(body):
            return archive([(b'.',b''),(TARGET,b'keep'),(b'./nanami/alpha',body),(TRAILER,b'')])
        for layout in (lambda a,b:a+b'gap'+b,lambda a,b:b+b'gap'+a):
            self.assertEqual(replace_alpha(layout(old,make(old)),old,new),layout(new,make(new)))
        for data,body in [(make(old),new),(make(new)+old+old,new),(make(old)+old+old,new),
                          (make(old)+old,new+b'x'),(make(old)+old,b'x'*len(old))]:
            with self.assertRaises(ValueError):
                replace_alpha(data,old,body)

    def test_launch_symbols_are_required_even_outside_load_segments(self):
        from alpha_payload import launch_symbols
        from unittest.mock import patch
        names = ['__ipc_buffer_start','__alpha_environment','__alpha_environment_end','__alpha_stack_end']
        rows = [f'{name} B {i:x} 0\n' for i,name in enumerate(names,16)]
        with patch('alpha_payload.sp.check_output') as nm:
            nm.return_value = ''.join(rows)
            self.assertEqual(launch_symbols('alpha'),dict(zip(names,range(16,20))))
            for bad in [[],rows+rows]+[rows[:i]+rows[i+1:] for i in range(len(rows))]:
                nm.return_value = ''.join(bad)
                with self.assertRaises(ValueError):
                    launch_symbols('alpha')

    def test_runtime_bytes_and_entry_must_match(self):
        from alpha_payload import loaded_elf
        import struct
        elf = bytearray(160)
        elf[:7] = b'\x7fELF\x02\x01\x01'
        struct.pack_into('<QQ',elf,24,4096,64)
        struct.pack_into('<HH',elf,54,56,1)
        struct.pack_into('<II6Q',elf,64,1,5,128,4096,4096,16,20,4096)
        expected = loaded_elf(elf)
        for i in (24,68,128,143,144):
            changed = elf.copy()
            changed[i] ^= 1
            self.assertEqual(expected==loaded_elf(changed),i==144)
        for data in (b'',elf[:119],elf[:143]):
            with self.assertRaises(ValueError):
                loaded_elf(data)

class Ext2Packing(unittest.TestCase):
    def test_repack_only_on_overflow_and_preserve_load_image(self):
        from pathlib import Path
        import tempfile
        from unittest.mock import patch
        from contrast import fit_ext2, sha
        from newc import ArchiveFull
        old = b'\x7fELFold'
        small = b'\x7fELFsmall'
        large = small+bytes(1024)
        head = archive([(b'.',b''),(TARGET,old),(TRAILER,b'')])
        symbols = ['__ipc_buffer_start B 1234 1000']
        def compact(args,check):
            self.assertTrue(check)
            self.assertEqual(args[:3],['llvm-strip','--discard-all','-o'])
            args[3].write_bytes(small)
        with tempfile.TemporaryDirectory() as folder:
            binary = Path(folder)/'ext2'
            binary.write_bytes(small)
            with patch('contrast.external_symbols') as probe:
                fit_ext2(head,old,binary,{})
                with self.assertRaisesRegex(ValueError,'unexpected ext2 boot member'):
                    fit_ext2(head,small,binary,{})
                probe.assert_not_called()
            binary.write_bytes(large)
            with self.assertRaises(ArchiveFull):
                replace_ext2(head,old,large)
            original = sha(binary)
            for change in ('symbol','code','none'):
                info = dict(sha256=original,loaded_sha256='code')
                with (patch('contrast.external_symbols',side_effect=[symbols,[] if change=='symbol' else symbols]),
                      patch('contrast.sp.run',side_effect=compact),
                      patch('contrast.read',return_value='llvm-strip'),
                      patch('contrast.alpha_payload.loaded_elf',return_value='bad' if change=='code' else 'code')):
                    if change!='none':
                        with self.assertRaisesRegex(ValueError,'load image'):
                            fit_ext2(head,old,binary,info)
                        self.assertEqual(binary.read_bytes(),large)
                    else:
                        fit_ext2(head,old,binary,info)
                        self.assertEqual(binary.read_bytes(),small)
                        self.assertEqual(info['sha256'],sha(binary))
                        self.assertEqual(info['unstripped_sha256'],original)
