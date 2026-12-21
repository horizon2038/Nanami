"""Compare two Alpha builds using the exact same Booter, archive and disk."""
from hashlib import sha256
import struct
import subprocess as sp
from reference import ROOT, HERE, sha


def loaded_elf(data):
    """Include the entry, program table and every byte covered by PT_LOAD."""
    if data[:7] != b'\x7fELF\x02\x01\x01' or len(data)<64:
        raise ValueError('expected ELF64 little endian')
    start = struct.unpack_from('<Q',data,32)[0]
    stride,count = struct.unpack_from('<HH',data,54)
    if stride!=56 or not count or start+stride*count>len(data):
        raise ValueError('invalid program table')
    table = data[start:start+stride*count]
    sections = []
    for kind,flags,offset,va,pa,size,memory,alignment in struct.iter_unpack('<II6Q',table):
        if kind!=1:
            continue
        if size>memory or offset+size>len(data):
            raise ValueError('invalid Alpha load range')
        sections.append(sha256(data[offset:offset+size]).digest())
    if not sections:
        raise ValueError('missing Alpha load segments')
    return sha256(data[:40]+data[48:58]+table+b''.join(sections)).hexdigest()


def build(base,revision,directory):
    origin = (base/'revision').read_text().strip()
    files = sp.check_output(['git','diff','--name-only',origin,revision],cwd=ROOT,text=True).splitlines()
    if origin!=revision and (not files or not all(f.startswith(('nanami/src/nanami_core/alpha/',
            'nanami/src/nanami_core/elf_loader/', 'tests/', 'docs/')) for f in files)):
        raise ValueError('expected only Alpha implementation, tests or documentation changes')
    service = directory/'alpha'
    if origin==revision:
        full = base/'alpha'
        sp.run(['llvm-strip','--strip-all','-o',service,full],check=True)
    else:
        sp.run([HERE/'build-alpha.sh',revision,directory],cwd=ROOT,check=True,stdout=sp.PIPE)
        full = directory/'alpha.full'
    # Keep both static include_bytes! lengths and all neighbouring offsets.
    slot = (base/'alpha').stat().st_size
    if service.stat().st_size>slot:
        raise ValueError('Alpha exceeds the original slots, use a full image')
    service.write_bytes(service.read_bytes().ljust(slot,b'\0'))
    signature = loaded_elf(full.read_bytes())
    if signature!=loaded_elf(service.read_bytes()) or b'[exec.profile]' in service.read_bytes():
        raise ValueError('changed runtime bytes or diagnostic Alpha')
    return service,dict(commit=revision,files=files,base_sha256=sha(base/'alpha'),
                        full_sha256=sha(full),sha256=sha(service),loaded_sha256=signature,
                        strip=sp.check_output(['llvm-strip','--version'],text=True).strip())
