"""Prune only verified macro-run scratch files, under the benchmark lock."""
import json
import os
from pathlib import Path
import re
import subprocess as sp
import sys
from reference import sha


def owned(path):
    return not path.is_symlink() and path.stat().st_uid == os.getuid()


def archived(run, bench):
    """Return an exact removal manifest. Leave any unrecognized layout intact."""
    owner, plan = run/'owner', run/'plan'
    result = bench/(run.name+'-macro-benchmark.json')
    if not all(owned(p) and p.is_file() for p in [owner, plan, result]):
        return
    if owner.read_text() != 'nanami-debian-macro-v1 '+run.name+'\n':
        return
    doc = json.loads(result.read_bytes())
    meta = doc['metadata']
    if (doc['status'] not in ('completed', 'partial') or not meta['finish'] or
            meta['run_id'] != run.name or sha(plan) != meta['plan_sha256']):
        return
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
        reduced = {k:v for k,v in boot.items() if k not in ('pair','trials')}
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
    runs = sorted(p for p in root.iterdir() if re.fullmatch(r'\d{8}T\d{6}Z',p.name)
                  and owned(p) and p.is_dir() and (p/'owner').is_file()
                  and owned(p/'owner') and (p/'owner').read_text()=='nanami-debian-macro-v1 '+p.name+'\n')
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
