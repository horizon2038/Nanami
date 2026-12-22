"""Publish local ISO names while keeping the original UTC records byte-for-byte."""
import argparse
from datetime import datetime
import fcntl
import json
import os
from pathlib import Path
import tempfile

from result_time import BASIC, SUFFIX, instant, stamp


def local_id(ident):
    return stamp(instant(ident).astimezone())


def convert(record,ident):
    meta = record['metadata']
    if (meta['run_id']!=ident or record['status'] not in ('completed','partial','failed')
            or not meta.get('finish')):
        raise ValueError(f'not a finished run: {ident}')
    for key in ('start','finish'):
        when = datetime.fromisoformat(meta[key])
        if when.utcoffset() is None or (key=='start' and when.replace(microsecond=0)!=instant(ident)):
            raise ValueError(f'inconsistent timestamp: {ident}')
        meta[key] = stamp(when.astimezone())
    meta['run_id'] = meta['start']
    for key in ('previous','baseline'):
        link = record.get('analysis',{}).get(key)
        if link and BASIC.fullmatch(link.get('run_id','')):
            link['run_id'] = local_id(link['run_id'])
    # Live desktop records include per-session timestamps with fractional seconds.
    for boot in record.get('boots',[]):
        for key in ('start','end'):
            if isinstance(boot.get(key),str):
                when = datetime.fromisoformat(boot[key])
                if when.utcoffset() is None:
                    raise ValueError('missing boot timezone')
                boot[key] = when.astimezone().isoformat()
    return record


def migrate(bench):
    archive = bench/'legacy-utc'
    if archive.is_symlink():
        raise ValueError('unexpected archive link')
    archive.mkdir(exist_ok=True)
    count = 0
    for source in sorted(bench.glob('*'+SUFFIX)):
        ident = source.name.removesuffix(SUFFIX)
        if not BASIC.fullmatch(ident):
            continue
        if source.is_symlink() or not source.is_file():
            raise ValueError(f'unexpected input {source}')
        original = source.read_bytes()
        doc = convert(json.loads(original),ident)
        output = bench/(doc['metadata']['run_id']+SUFFIX)
        backup = archive/source.name
        payload = (json.dumps(doc,ensure_ascii=False,allow_nan=False,indent=1)+'\n').encode()
        if json.loads(payload)!=doc:
            raise ValueError(f'invalid conversion of {source}')
        if backup.is_symlink() or (backup.exists() and not backup.samefile(source)):
            raise FileExistsError(backup)
        if output.is_symlink() or (output.exists() and not (backup.exists() and output.read_bytes()==payload)):
            raise FileExistsError(output)
        # Link before unlink, never replace an existing measurement. An
        # interrupted migration can resume after either link was published.
        if not backup.exists():
            os.link(source,backup)
        if not output.exists():
            with tempfile.NamedTemporaryFile(dir=bench) as temp:
                temp.write(payload)
                temp.flush()
                os.fsync(temp.fileno())
                os.link(temp.name,output)
        if backup.read_bytes()!=original or not backup.samefile(source) or output.read_bytes()!=payload:
            raise ValueError('failed to verify archived record')
        source.unlink()
        count += 1
    return count


if __name__=='__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('bench',type=Path)
    args = parser.parse_args()
    with (args.bench/'.running').open('a') as lock:
        fcntl.flock(lock,fcntl.LOCK_EX)
        print('Migrated',migrate(args.bench),'runs')
