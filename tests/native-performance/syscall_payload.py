"""Record the entry point and every PT_LOAD of a scheduled x86-64 build."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import struct


def payload(data):
    if (len(data) < 64 or data[:7] != b'\x7fELF\x02\x01\x01' or
            struct.unpack_from('<H', data, 18)[0] != 62):
        raise ValueError('expected little-endian ELF64 for x86-64')
    entry, offset = struct.unpack_from('<QQ', data, 24)
    stride, count = struct.unpack_from('<HH', data, 54)
    if stride != 56 or offset < 64 or offset + count * stride > len(data):
        raise ValueError('invalid program headers')
    loads = []
    for i in range(count):
        kind, flags, start, va, pa, size, memory, align = struct.unpack_from(
            '<II6Q', data, offset + i * stride)
        if kind == 1:
            if size > memory or start + size > len(data):
                raise ValueError('invalid load range')
            loads.append(dict(flags=flags, va=va, pa=pa, offset=start, filesz=size,
                              memsz=memory, alignment=align,
                              sha256=sha256(data[start:start + size]).hexdigest()))
    if not loads:
        raise ValueError('no loadable segments')
    return dict(sha256=sha256(data).hexdigest(), entry=entry, loads=loads)


def audit(source, paths):
    raw = source.read_bytes() if source else None
    prior = json.loads(raw) if raw is not None else None
    result = {}
    for path in paths:
        name = path.name
        if name in result:
            raise ValueError('duplicate artifact')
        current = payload(path.read_bytes())
        if prior is None:
            result[name] = dict(trial=current)
            continue
        previous = prior['artifacts'][name]['trial']
        control = {key: previous[key] for key in ('sha256', 'entry', 'loads')}
        result[name] = dict(control=control, trial=current,
                            entry_and_load_ranges_match=all(control[k] == current[k]
                                                            for k in ('entry', 'loads')))
    if source is None:
        return dict(artifacts=result)
    return dict(source=source.name, source_sha256=sha256(raw).hexdigest(), artifacts=result)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--previous', type=Path)
    parser.add_argument('files', nargs='+', type=Path)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    data = audit(args.previous, args.files)
    with args.output.open('x') as out:
        json.dump(data, out, indent=2, allow_nan=False)
        out.write('\n')
    if args.previous:
        for name, item in data['artifacts'].items():
            print(name, 'entry and load ranges match', item['entry_and_load_ranges_match'])
