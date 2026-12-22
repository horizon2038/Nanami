"""Re-run the live desktop fixture with the process-exit diagnostic server."""
import argparse
import datetime as dt
import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess as sp
import sys
import tempfile

from run import BENCH, M, ROOT, HERE, lock_runner, read, sha, save
from pressure import snapshot


def verify_source(adapter, revision):
    base = adapter['rev']
    # The existing 4-vCPU donor supplies the original boot rule and every
    # other service. Only the traced Linux server may differ.
    files = read('git','diff','--name-only',base,revision,'--','nanami','spencer').splitlines()
    if not files or any(not f.startswith('nanami/servers/apps/alter/') for f in files):
        raise ValueError('expected only Alter changes')
    return files


def live(revision, boots, folder):
    source = M/'desktop-191d885/desktop.py'
    adapter = runpy.run_path(str(source))
    files = verify_source(adapter,revision)
    payload,trials = adapter['release']()
    base = source.parent
    for name in ('esp','posix_server','ext2_server','alter','negoto'):
        (folder/name).symlink_to(base/name)
    stamp = lambda:dt.datetime.now(dt.timezone.utc)
    start = stamp()
    ident = start.strftime('%Y%m%dT%H%M%SZ')
    path = BENCH/(ident+'-macro-benchmark.json')
    if path.exists():
        raise FileExistsError(path)
    desktop = adapter['desk']
    name = 'utd-exits-'+ident
    image = desktop/(name+'.img')
    if image.exists():
        raise FileExistsError(image)
    script = folder/'driver.py'
    script.write_text(adapter['driver']())
    dependency = [source,script,adapter['template'],desktop/'replace.py',HERE/'build-alter.sh',
                  Path(__file__).resolve(),ROOT/'tests/native-performance/desktop_latency.py',
                  ROOT/'out/debian-exec-kvm/run-kvm.py']
    meta = dict(run_id=ident,phase='profile',commit=revision,base=adapter['rev'],files=files,
                start=start.isoformat(),build=trials[0][1],fixture=json.loads(adapter['manifest'].read_bytes()),
                profile={'NANAMI_EXIT_TRACE':'1'},free_before=shutil.disk_usage(ROOT).free,
                sha256={str(p.relative_to(ROOT)):sha(p) for p in dependency})
    doc = dict(schema_version='desktop-exits-1',metadata=meta,status='running',boots=[],
               environment=dict(system='Alter/Linux',accel='kvm',vcpus=4,cpus=[8,10,12,14],
                                helper=2,memory_mib=4096,cache='writeback with flush',display='Xfce 1280x720'),
               workload=dict(boots=boots,timeout_s=240,start='https://www.google.com/?hl=en',
                             next='https://www.google.com/imghp?hl=en'),
               method='Fresh overlays. Trace exits, wait operations and large code mappings. '
                      'Diagnostic only. Browser errors and incomplete navigation fail the boot.')
    save(path,doc)
    print(path,flush=True)
    signature = None
    try:
        sp.run([HERE/'build-alter.sh',revision,folder],cwd=ROOT,check=True,
               env=dict(os.environ,NANAMI_EXIT_TRACE='1'))
        if b'[exit.notify]' not in (folder/'alter-linux').read_bytes():
            raise ValueError('diagnostics missing from build')
        payload['files']['alter-linux'] = sha(folder/'alter-linux')
        meta.update(payload=payload,receiver=sha(folder/'utd-receiver'))
        adapter['create'].__globals__['dst'] = folder
        signature = meta['image_sha256'] = adapter['create'](image,payload)
        save(path,doc)
        for i in range(boots):
            label = 'boot'+str(i)
            destination = desktop/(name+'-kvm-'+label)
            if destination.exists():
                raise FileExistsError(destination)
            trial = dict(start=stamp().isoformat(),status='running',artifacts={},folder=str(destination))
            doc['boots'].append(trial)
            save(path,doc)
            trial['host_pressure'] = dict(before=snapshot())
            try:
                trial['exit'] = sp.run([sys.executable,'-B',script,name,'kvm',label,'240'],cwd=desktop).returncode
                adapter['read_trial'](destination,trial,signature)
                if '[exit.notify]' not in trial['artifacts']['serial.log']['text']:
                    raise ValueError('no diagnostic trace from guest')
            except Exception as exc:
                trial.update(status='failed',error=repr(exc))
            finally:
                trial['host_pressure']['after'] = snapshot()
                trial['end'] = stamp().isoformat()
                # Keep all diagnostic rows even when the retained serial tail is short.
                log = destination/'serial.log'
                if log.is_file():
                    trial['diagnostics'] = [line for line in log.read_text(errors='replace').splitlines()
                                            if '[exit.' in line or 'fatal signal=' in line]
                save(path,doc)
            print(i,trial['status'],trial.get('elapsed_ns',trial.get('error')),flush=True)
        doc['status'] = 'completed' if all(b['status']=='completed' for b in doc['boots']) else 'partial'
    except BaseException as exc:
        doc.update(status='failed',error=repr(exc))
        raise
    finally:
        meta.update(finish=stamp().isoformat(),free_after=shutil.disk_usage(ROOT).free)
        save(path,doc)
        if (signature and json.loads(path.read_bytes())==doc and image.is_file()
                and not image.is_symlink() and image.stat().st_nlink==1 and sha(image)==signature
                and sp.run(['pgrep','-x','qemu-system-x86'],stdout=sp.DEVNULL).returncode==1):
            image.unlink()
    return doc['status']!='completed'


if __name__=='__main__':
    args = argparse.ArgumentParser(description=__doc__)
    args.add_argument('revision')
    args.add_argument('--boots',type=int,default=3)
    opts = args.parse_args()
    if opts.boots<1 or not __debug__:
        args.error('positive boot count and enabled fixture assertions required')
    with (BENCH/'.running').open('a') as lock, tempfile.TemporaryDirectory(dir=M) as tmp:
        lock_runner(lock,True)
        os.sched_setaffinity(0,{0,4})
        sys.exit(int(live(read('git','rev-parse','--verify',opts.revision+'^{commit}'),opts.boots,Path(tmp))))
