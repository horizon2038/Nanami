"""Prune only verified macro-run scratch files, under the benchmark lock."""
import base64
import json
import os
from pathlib import Path
import re
import subprocess as sp
import sys
import zlib
from reference import sha
from result_time import order_key, result_path, valid


def owned(path):
    return not path.is_symlink() and path.stat().st_uid == os.getuid()


def failed_logs(run, result, doc):
    """Preserve complete interruption evidence even before a boot reached the runner."""
    dirs = sorted(p for p in run.iterdir() if re.fullmatch('boot-[0-9]+',p.name))
    files = [run/'owner',run/'plan']
    if not dirs or len(dirs)<len(doc['boots']) or set(run.iterdir())!=set(dirs+files):
        return
    records = {}
    for i,folder in enumerate(dirs):
        if not owned(folder) or not folder.is_dir() or folder.name!=f'boot-{i:02}':
            return
        parts = [folder/name for name in ('boot.json','serial.log','qemu.log')]
        if set(folder.iterdir())!=set(parts) or not all(owned(p) and p.is_file() for p in parts):
            return
        record = json.loads(parts[0].read_bytes())
        if record.get('serial_sha256')!=sha(parts[1]):
            return
        if i<len(doc['boots']) and record['serial_sha256']!=doc['boots'][i]['serial_sha256']:
            return
        for part in parts:
            records[str(part.relative_to(run))] = base64.b64encode(zlib.compress(part.read_bytes())).decode()
        files.extend(parts)
    destination = run.parent.parent/(run.name+'-failure.json')
    backup = dict(result=result.name,encoding='base64(zlib)',records=records)
    if not destination.exists():
        with destination.open('x') as f:
            json.dump(backup,f,indent=1)
            f.flush()
            os.fsync(f.fileno())
    if owned(destination) and json.loads(destination.read_bytes())==backup:
        return files,[*dirs,run]


def archived(run, bench):
    """Return an exact removal manifest. Leave any unrecognized layout intact."""
    owner, plan = run/'owner', run/'plan'
    result = result_path(bench,run.name)
    if not all(owned(p) and p.is_file() for p in [owner, plan, result]):
        return
    if owner.read_text() != 'nanami-debian-macro-v1 '+run.name+'\n':
        return
    doc = json.loads(result.read_bytes())
    meta = doc['metadata']
    if (doc['status'] not in ('completed', 'partial', 'failed') or not meta['finish'] or
            meta['run_id'] != run.name or sha(plan) != meta['plan_sha256']):
        return
    if doc['status']=='failed' or any(b['status']!='completed' for b in doc['boots']):
        return failed_logs(run,result,doc)
    dirs = [run/f'boot-{i:02}' for i in range(len(doc['boots']))]
    files = [owner, plan]
    if not dirs or set(run.iterdir()) != set(files + dirs):
        return
    for folder, boot in zip(dirs, doc['boots']):
        if not owned(folder) or not folder.is_dir():
            return
        record, serial, log = [folder/name for name in ('boot.json','serial.log','qemu.log')]
        parts = [record, serial, log]
        if set(folder.iterdir()) != set(parts) or not all(owned(p) and p.is_file() for p in parts):
            return
        if boot['status'] != 'completed' or sha(serial) != boot['serial_sha256']:
            return
        stored = json.loads(record.read_bytes())
        reduced = {k:v for k,v in boot.items() if k not in ('pair','trials','http_origin')}
        reduced['samples'] = [{k:v for k,v in s.items() if k != 'errors'} for s in boot['samples']]
        if stored != reduced:
            return
        if 'server_sha256' in meta.get('profile',{}) and boot['system']=='Alter/Linux':
            if not any(row.get('profile') for row in stored['samples']):
                # Early diagnostics were recovered from serial offsets separately.
                recovery = run.parent.parent/(run.name+'-profile.json')
                if not owned(recovery):
                    return
                recovered = json.loads(recovery.read_bytes())
                recovered_boot = recovered['boots'][dirs.index(folder)]
                if (recovered['metadata'] != meta or recovered_boot['serial_sha256'] != sha(serial)
                        or not any(s['profile'] for s in recovered_boot['samples'])):
                    return
        files.extend(parts)
    return files, [*dirs,run]


def prune(root, bench):
    if not owned(root) or sp.run(['pgrep','-x','qemu-system-x86'],stdout=sp.DEVNULL).returncode != 1:
        return []
    runs = sorted((p for p in root.iterdir() if valid(p.name)
                  and owned(p) and p.is_dir() and (p/'owner').is_file()
                  and owned(p/'owner') and (p/'owner').read_text()=='nanami-debian-macro-v1 '+p.name+'\n'),
                  key=lambda p:order_key(p.name))
    removed = []
    for run in runs[:-2]:
        try:
            manifest = archived(run,bench)
            if manifest:
                files, dirs = manifest
                for path in files:
                    path.unlink()
                for path in dirs:
                    path.rmdir()
                removed.append(run.name)
        except (OSError, KeyError, ValueError, TypeError, IndexError) as exc:
            print(f'Cleanup skipped {run.name} ({exc})',file=sys.stderr)
    return removed
