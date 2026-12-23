"""Replace exactly one service within a fixed-size Nanami newc archive."""
from hashlib import sha256

TARGET = b'./bin/ext2-server'
TRAILER = b'TRAILER!!!'


class ArchiveFull(ValueError):
    """A valid replacement would cross the end of the boot archive."""


def align(n, size=4):
    return (n+size-1)//size*size


def members(data):
    pos = 0
    seen = set()
    while True:
        head = bytes(data[pos:pos+110])
        if len(head)!=110 or head[:6]!=b'070701' or any(c not in b'0123456789abcdefABCDEF' for c in head[6:]):
            raise ValueError('invalid newc header')
        size = int(head[54:62],16)
        count = int(head[94:102],16)
        n = pos+110
        start = align(n+count)
        stop = start+size
        path = bytes(data[n:n+count-1])
        if (count<2 or stop>len(data) or b'\0' in path or path in seen
                or any(data[n+count-1:start]) or any(data[stop:align(stop)])):
            raise ValueError('invalid or duplicate newc member')
        seen.add(path)
        yield path,pos,start,stop
        pos = align(stop)
        if path==TRAILER:
            if size:
                raise ValueError('invalid newc trailer')
            return


def replace_ext2(head,old,new):
    """Use only trailing archive padding. Preserve the partition and every other member."""
    magic = b'07070100000001'
    if head.count(magic)!=1 or not old.startswith(b'\x7fELF') or not new.startswith(b'\x7fELF'):
        raise ValueError('expected one Nanami newc archive and two ELF files')
    base = head.index(magic)
    data = memoryview(head)[base:]
    entries = list(members(data))
    end = align(entries[-1][3],512)
    if end>len(data) or any(data[entries[-1][3]:end]):
        raise ValueError('invalid archive padding')
    target = next((e for e in entries if e[0]==TARGET),None)
    if target is None:
        raise ValueError('no ext2 boot member')
    _,offset,start,stop = target
    if data[start:stop]!=old or head.count(old)!=1:
        raise ValueError('unexpected ext2 boot member')
    after = align(start+len(new))
    limit = align(entries[-1][3])
    length = after+limit-align(stop)
    if length>end or len(new)>0xffffffff:
        raise ArchiveFull('insufficient newc padding, use a full image')
    output = bytearray(end)
    output[:start] = data[:start]
    output[offset+54:offset+62] = f'{len(new):08x}'.encode()
    output[start:start+len(new)] = new
    output[after:length] = data[align(stop):limit]
    def other(archive,records):
        return [(name,sha256(archive[pos:b]).digest()) for name,pos,_,b in records if name!=TARGET]
    updated = list(members(output))
    if other(data,entries)!=other(output,updated) or output[start:start+len(new)]!=new:
        raise ValueError('unrelated boot member changed')
    return head[:base]+bytes(output)+head[base+end:]


def replace_alpha(head,old,new):
    """The Booter embeds a separate first Alpha and a copy inside newc."""
    magic = b'07070100000001'
    if (head.count(magic)!=1 or not old.startswith(b'\x7fELF') or not new.startswith(b'\x7fELF')
            or len(new)!=len(old) or head.count(old)!=2):
        raise ValueError('expected two fixed-size Alpha slots')
    start = head.index(magic)
    data = memoryview(head)[start:]
    entries = list(members(data))
    end = start+align(entries[-1][3],512)
    item = next((e for e in entries if e[0]==b'./nanami/alpha'),None)
    if (not item or data[item[2]:item[3]]!=old or end>len(head)
            or any(head[start+entries[-1][3]:end])):
        raise ValueError('unexpected archived Alpha')
    first,last = head.index(old),head.rindex(old)
    if not ((first==start+item[2] and last>=end) or
            (last==start+item[2] and first+len(old)<=start)):
        raise ValueError('ambiguous Alpha slots')
    result = head.replace(old,new,2)
    if result.count(new)!=2:
        raise ValueError('unexpected Alpha occurrence after replacement')
    return result
