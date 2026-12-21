"""Compare two isolated Alter builds, alternating their order across plans."""
import argparse
import fcntl
import json
import os
from pathlib import Path
import subprocess as sp
import tempfile

from run import BENCH, M, build_alter, execute, read, check
from analyze import compare
from workloads import cases


def plan(words):
    accelerator,cpus,boots,iterations,warmups,*workloads = words
    cpus,boots,iterations,warmups = map(int,(cpus,boots,iterations,warmups))
    if accelerator not in ('kvm','tcg') or cpus not in (1,4):
        raise ValueError('expected kvm or tcg and 1 or 4 vCPUs')
    if min(boots,iterations)<1 or warmups<0 or not workloads or len(workloads)!=len(set(workloads)):
        raise ValueError('invalid counts or empty or duplicate workload')
    missing = set(workloads)-cases().keys()
    if missing:
        raise ValueError(f'unknown workloads {missing}')
    return dict(accel=accelerator,vcpus=cpus,boots=boots,iterations=iterations,
                warmup=warmups,workloads=workloads)


def verify_pair(a,b):
    if a['metadata']['alter_build']['receiver_sha256']!=b['metadata']['alter_build']['receiver_sha256']:
        raise ValueError('the embedded receiver also changed')
    def rest(d):
        return {k:v for k,v in d['metadata']['binaries'].items() if k!='alter-linux'}
    if rest(a)!=rest(b):
        raise ValueError('unrelated binary changed')
    return compare(b,a)


def run(args,work):
    opts = dict(base=args.base,inputs=M/'inputs',timeout=args.timeout,place=False,
                scope=False,negoto=None,ext2_from=None,blocks_only=args.blocks_only)
    manifest = json.loads((args.base/'build.json').read_bytes())
    if manifest['owner']!='nanami-debian-macro-v1' or manifest['commit']!=(args.base/'revision').read_text().strip():
        raise ValueError('not a prepared image')
    for name,digest in manifest['files'].items():
        check(args.base/name,digest)
    servers = {}
    for key,revision in [('baseline',args.before),('candidate',args.after)]:
        folder = work/key
        folder.mkdir()
        servers[key] = build_alter(args.base,revision,folder)
    if servers['candidate'][1]['receiver_sha256']!=servers['baseline'][1]['receiver_sha256']:
        raise ValueError('the embedded receiver also changed')
    os.sched_setaffinity(0,{0,4})
    status = 0
    for index,configuration in enumerate(args.plans):
        results = {}
        order = list(servers)
        if bool(index%2)!=args.reverse:
            order.reverse()
        for key in order:
            phase = 'profile' if args.blocks_only else key
            label = f"{args.label} ({key}, plan {index+1}, order {', '.join(order)})"
            result = execute(argparse.Namespace(**opts,**configuration,phase=phase,label=label,
                                                alter_only=servers[key]))
            results[key] = result
            if result['status']!='completed':
                status = 2
        a,b = results['baseline'],results['candidate']
        if a['status']==b['status']=='completed' and not args.blocks_only:
            delta = verify_pair(a,b)
            delta['candidate'] = b['metadata']['run_id']
            delta['order'] = order
            path = BENCH/'figures'/(delta['candidate']+'-contrast.json')
            path.parent.mkdir(exist_ok=True)
            with path.open('x') as out:
                json.dump(delta,out,indent=2,allow_nan=False)
            print(path,flush=True)
    return status


if __name__=='__main__':
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--base',type=Path,required=True)
    p.add_argument('--before',required=True)
    p.add_argument('--after',required=True)
    p.add_argument('--reverse',action='store_true',help='start with the candidate')
    p.add_argument('--label',required=True)
    p.add_argument('--timeout',type=int,default=110)
    p.add_argument('--blocks-only',action='store_true')
    p.add_argument('--plan',dest='plans',nargs='+',action='append',required=True,
                   help='ACCEL VCPUS BOOTS ITERATIONS WARMUPS WORKLOAD ...')
    args = p.parse_args()
    args.plans = [plan(raw) for raw in args.plans]
    if args.timeout<1:
        p.error('invalid timeout')
    args.before,args.after = (read('git','rev-parse','--verify',r+'^{commit}') for r in (args.before,args.after))
    with (BENCH/'.running').open('a') as lock, tempfile.TemporaryDirectory(prefix='macro-pair-') as temp:
        fcntl.flock(lock,fcntl.LOCK_EX|fcntl.LOCK_NB)
        if sp.run(['pgrep','-x','qemu-system-x86'],stdout=sp.DEVNULL).returncode!=1:
            raise RuntimeError('QEMU is already in use')
        raise SystemExit(run(args,Path(temp)))
