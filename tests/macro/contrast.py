"""Compare isolated Alter, Alpha or ext2 builds, alternating their order across plans."""
import argparse
import json
import os
from pathlib import Path
import tempfile

from run import lock_runner, BENCH, M, build_alter, execute, read, check
from analyze import compare
import alpha_payload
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
    service = 'ext2-server' if 'ext2_build' in b['metadata'] else 'alter-linux'
    if 'alpha_build' in b['metadata']:
        service = 'alpha'
        base = a['metadata']['alpha_build']
        for doc in (a,b):
            m = doc['metadata']
            build = m['alpha_build']
            if (build['base_sha256']!=base['full_sha256'] or
                    build['commit']!=m['commit'] or build['sha256']!=m['binaries'][service]
                    or set(build['launch_symbols'])!=alpha_payload.LAUNCH_SYMBOLS):
                raise ValueError('unexpected Alpha payload')
    elif service=='alter-linux':
        if a['metadata']['alter_build']['receiver_sha256']!=b['metadata']['alter_build']['receiver_sha256']:
            raise ValueError('the embedded receiver also changed')
        if a['metadata'].get('phase')=='profile' or b['metadata'].get('phase')=='profile':
            observers = []
            for doc in (a,b):
                meta = doc['metadata']
                observer = dict(meta['profile'])
                server = observer.pop('server_sha256')
                if (server!=meta['alter_build']['sha256'] or server!=meta['binaries'][service]
                        or meta['phase']!='profile' or observer['feature']!='syscall-scope'):
                    raise ValueError('unexpected scoped server')
                observers.append(observer)
            if observers[0]!=observers[1]:
                raise ValueError('different diagnostic settings')
    else:
        if (a['metadata']['binaries'][service]!=b['metadata']['ext2_build']['base_sha256'] or
                b['metadata']['binaries'][service]!=b['metadata']['ext2_build']['sha256']):
            raise ValueError('unexpected filesystem binary')
    def rest(d):
        return {k:v for k,v in d['metadata']['binaries'].items() if k!=service}
    if rest(a)!=rest(b):
        raise ValueError('unrelated binary changed')
    return compare(b,a)


def run(args,work):
    scoped = args.scope_tsc_hz is not None
    opts = dict(base=args.base,inputs=M/'inputs',timeout=args.timeout,place=False,
                scope=scoped,scope_tsc_hz=args.scope_tsc_hz,negoto=None,blocks_only=args.blocks_only)
    manifest = json.loads((args.base/'build.json').read_bytes())
    if manifest['owner']!='nanami-debian-macro-v1' or manifest['commit']!=(args.base/'revision').read_text().strip():
        raise ValueError('not a prepared image')
    for name,digest in manifest['files'].items():
        check(args.base/name,digest)
    servers = {}
    payloads = {}
    if args.alpha:
        if manifest['commit']!=args.before:
            raise ValueError('Alpha control must match the prepared image')
        for key,revision in [('baseline',args.before),('candidate',args.after)]:
            folder = work/key
            folder.mkdir()
            payloads[key] = alpha_payload.build(args.base,revision,folder)
            servers[key] = None,None
    elif args.ext2_from:
        if manifest['commit']!=args.before or (args.ext2_from/'revision').read_text().strip()!=args.after:
            raise ValueError('ext2 image revision mismatch')
        files = read('git','diff','--name-only',args.before,args.after,'--','nanami','spencer').splitlines()
        if not files or not all(f.startswith('nanami/servers/core-services/ext2-server/') for f in files):
            raise ValueError('expected a change limited to the ext2 server')
        servers = dict(baseline=(None,None),candidate=(None,args.ext2_from))
    else:
        for key,revision in [('baseline',args.before),('candidate',args.after)]:
            folder = work/key
            folder.mkdir()
            servers[key] = build_alter(args.base,revision,folder,scoped,args.scope_tsc_hz),None
        if servers['candidate'][0][1]['receiver_sha256']!=servers['baseline'][0][1]['receiver_sha256']:
            raise ValueError('the embedded receiver also changed')
    os.sched_setaffinity(0,{0,4})
    status = 0
    for index,configuration in enumerate(args.plans):
        results = {}
        order = list(servers)
        if bool(index%2)!=args.reverse:
            order.reverse()
        for key in order:
            phase = 'profile' if args.blocks_only or scoped else key
            label = f"{args.label} ({key}, plan {index+1}, order {', '.join(order)})"
            result = execute(argparse.Namespace(**opts,**configuration,phase=phase,label=label,
                                                alter_only=servers[key][0],ext2_from=servers[key][1],
                                                alpha_only=payloads.get(key)))
            results[key] = result
            if result['status']!='completed':
                status = 2
        a,b = results['baseline'],results['candidate']
        if a['status']==b['status']=='completed' and scoped:
            # Check the unmodified services and plan, but do not publish
            # instrumented timings as a performance comparison.
            verify_pair(a,b)
        elif a['status']==b['status']=='completed' and not args.blocks_only:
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
    target = p.add_mutually_exclusive_group()
    target.add_argument('--alpha',action='store_true',help='replace just the Alpha boot member on both arms')
    target.add_argument('--ext2-from',type=Path,help='compare base with the ext2 service from this build')
    p.add_argument('--before',required=True)
    p.add_argument('--after',required=True)
    p.add_argument('--reverse',action='store_true',help='start with the candidate')
    p.add_argument('--label',required=True)
    p.add_argument('--timeout',type=int,default=110)
    profile = p.add_mutually_exclusive_group()
    profile.add_argument('--blocks-only',action='store_true')
    profile.add_argument('--scope-tsc-hz',type=int,help='use scoped Alter builds at the verified KVM TSC frequency')
    p.add_argument('--plan',dest='plans',nargs='+',action='append',required=True,
                   help='ACCEL VCPUS BOOTS ITERATIONS WARMUPS WORKLOAD ...')
    p.add_argument('--wait-lock',action='store_true',help='queue behind an active benchmark')
    args = p.parse_args()
    args.plans = [plan(raw) for raw in args.plans]
    if args.timeout<1:
        p.error('invalid timeout')
    if args.scope_tsc_hz is not None and (
            args.alpha or args.ext2_from or not 0<args.scope_tsc_hz<2**56
            or any(config['accel']!='kvm' for config in args.plans)):
        p.error('--scope-tsc-hz requires an Alter-only KVM comparison with a positive TSC frequency')
    args.before,args.after = (read('git','rev-parse','--verify',r+'^{commit}') for r in (args.before,args.after))
    with (BENCH/'.running').open('a') as lock, tempfile.TemporaryDirectory(prefix='macro-pair-') as temp:
        lock_runner(lock,args.wait_lock)
        raise SystemExit(run(args,Path(temp)))
