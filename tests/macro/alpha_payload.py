"""Compare two Alpha builds using the exact same Booter, archive and disk."""
from hashlib import sha256
import struct
import subprocess as sp
from reference import ROOT, HERE, sha
import worker_pair


LAUNCH_SYMBOLS = {'__alpha_environment','__alpha_environment_end',
                  '__ipc_buffer_start','__alpha_stack_end'}


def launch_symbols(path):
    """The Booter also resolves symbols outside PT_LOAD in the first Alpha."""
    names = sp.check_output(['llvm-nm','--defined-only','--format=posix',path],text=True)
    values = {}
    for line in names.splitlines():
        fields = line.split()
        if fields and fields[0] in LAUNCH_SYMBOLS:
            if fields[0] in values:
                raise ValueError('duplicate launch symbol '+fields[0])
            values[fields[0]] = int(fields[2],16)
    if values.keys()!=LAUNCH_SYMBOLS:
        raise ValueError(f'missing launch symbols {sorted(LAUNCH_SYMBOLS-values.keys())}')
    return values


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


def build(base,revision,directory,*,worker=False):
    origin = (base/'revision').read_text().strip()
    files = sp.check_output(['git','diff','--name-only',origin,revision],cwd=ROOT,text=True).splitlines()
    if worker:
        worker_pair.check_sources(files)
    elif origin!=revision and (not files or not all(f.startswith(('nanami/src/nanami_core/alpha/',
            'nanami/src/nanami_core/elf_loader/', 'tests/', 'docs/')) for f in files)):
        raise ValueError('expected only Alpha implementation, tests or documentation changes')
    service = directory/'alpha'
    if origin==revision:
        full = base/'alpha'
    else:
        sp.run([HERE/'build-alpha.sh',revision,directory],cwd=ROOT,check=True,stdout=sp.PIPE)
        full = directory/'alpha.full'
    # Keep both static include_bytes! lengths and all neighbouring offsets.
    slot = (base/'alpha').stat().st_size
    if full.stat().st_size>slot:
        raise ValueError('Alpha exceeds the original slots, use a full image')
    service.write_bytes(full.read_bytes().ljust(slot,b'\0'))
    symbols = launch_symbols(full)
    if launch_symbols(service)!=symbols:
        raise ValueError('changed Alpha launch symbols')
    signature = loaded_elf(full.read_bytes())
    if signature!=loaded_elf(service.read_bytes()) or b'[exec.profile]' in service.read_bytes():
        raise ValueError('changed runtime bytes or diagnostic Alpha')
    return service,dict(commit=revision,files=files,base_sha256=sha(base/'alpha'),
                        full_sha256=sha(full),sha256=sha(service),loaded_sha256=signature,
                        launch_symbols=symbols,padding=slot-full.stat().st_size)
