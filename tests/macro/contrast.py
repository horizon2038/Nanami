"""Compare isolated Alter, Alpha or ext2 builds, alternating their order across plans."""
import argparse
import json
import os
from pathlib import Path
import subprocess as sp
import tempfile

from run import lock_runner, BENCH, M, ROOT, boot_images, build_alter, execute, read, check, sha
from analyze import compare
import alpha_payload
import worker_pair
from images import OFFSET
from newc import ArchiveFull, replace_ext2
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
        if 'alter_build' in a['metadata'] or 'alter_build' in b['metadata']:
            worker_pair.check_pair(a['metadata'], b['metadata'])
            return compare(b,a)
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


def ext2_source_changes(base,revision):
    files = read('git','diff','--name-only',base,revision,'--','nanami','spencer').splitlines()
    if not files or not all(f.startswith('nanami/servers/core-services/ext2-server/') for f in files):
        raise ValueError('expected a change limited to the ext2 server')
    return files


def external_symbols(binary):
    return sorted(read('llvm-nm','--defined-only','--extern-only','--format=posix',binary).splitlines())


def fit_ext2(head,original,binary,info):
    """Use the release ELF verbatim if possible. Only drop local symbols on overflow."""
    try:
        replace_ext2(head,original,binary.read_bytes())
        return
    except ArchiveFull:
        pass
    symbols = external_symbols(binary)
    if not any(line.startswith('__ipc_buffer_start ') for line in symbols):
        raise ValueError('missing ext2 IPC buffer symbol')
    with tempfile.TemporaryDirectory(dir=binary.parent) as folder:
        packed = Path(folder)/binary.name
        sp.run(['llvm-strip','--discard-all','-o',packed,binary],check=True)
        if (external_symbols(packed)!=symbols or
                alpha_payload.loaded_elf(packed.read_bytes())!=info['loaded_sha256']):
            raise ValueError('ext2 load image or exported symbols changed while packing')
        replace_ext2(head,original,packed.read_bytes())
        info.update(packing='llvm-strip --discard-all',llvm_strip_version=read('llvm-strip','--version'),
                    global_symbols=symbols,unstripped_sha256=info['sha256'],sha256=sha(packed))
        packed.replace(binary)


def build_ext2(base,revision,folder):
    """Build a disposable filesystem service with the regular release target."""
    original = (base/'revision').read_text().strip()
    files = ext2_source_changes(original,revision)
    src = folder/'src'
    src.mkdir(parents=True)
    with sp.Popen(['git','archive',revision],cwd=ROOT,stdout=sp.PIPE) as archive:
        sp.run(['tar','-x','-C',src],stdin=archive.stdout,check=True)
        if archive.wait():
            raise ValueError('failed to export filesystem source')
    cwd = src/'nanami/servers'
    flags = ['cargo','build','--manifest-path','core-services/ext2-server/Cargo.toml','--locked',
             '--target',str(cwd/'targets/x86_64/x86_64-unknown-a9n.json'),'-Z','json-target-spec',
             '-Z','build-std=core,alloc,compiler_builtins','-Z','build-std-features=compiler-builtins-mem',
             '--release']
    config = dict(CARGO_ENCODED_RUSTFLAGS='-C\x1flink-arg=-T'+str(cwd/'targets/x86_64/linker/nanami_user.ld'),
                  SOURCE_DATE_EPOCH='1797512400',CARGO_NET_OFFLINE='true',CARGO_BUILD_JOBS='3',
                  CARGO_TARGET_DIR=str(cwd/'target'))
    # Avoid inheriting an unrelated experimental feature switch.
    env = {k:v for k,v in os.environ.items() if not k.startswith('NANAMI_') and k!='RUSTFLAGS'}
    sp.run(flags,cwd=cwd,env={**env,**config},check=True)
    (folder/'revision').write_text(revision+'\n')
    (folder/'submodules').write_bytes((base/'submodules').read_bytes())
    binary = boot_images(folder)['ext2-server']
    info = dict(base=original,commit=revision,files=files,cwd='nanami/servers',
                rustc=read('rustc','-Vv'),flags=flags,env=config,sha256=sha(binary),
                loaded_sha256=alpha_payload.loaded_elf(binary.read_bytes()))
    with (base/'disk.img').open('rb') as disk:
        fit_ext2(disk.read(OFFSET),(base/'ext2-server').read_bytes(),binary,info)
    (folder/'source.json').write_text(json.dumps(info,indent=2)+'\n')
    return folder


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
    if args.alpha or args.vm_worker:
        if manifest['commit']!=args.before:
            raise ValueError('Alpha control must match the prepared image')
        for key,revision in [('baseline',args.before),('candidate',args.after)]:
            folder = work/key
            folder.mkdir()
            payloads[key] = alpha_payload.build(args.base,revision,folder,worker=args.vm_worker)
            server = build_alter(args.base,revision,folder,worker=True) if args.vm_worker else None
            servers[key] = server,None
        if args.vm_worker:
            opts['supervisor_cpu'] = args.supervisor_cpu
    elif args.ext2_from or args.build_ext2:
        if manifest['commit']!=args.before:
            raise ValueError('expected the original filesystem service')
        donor = args.ext2_from or build_ext2(args.base,args.after,work/'ext2')
        if (donor/'revision').read_text().strip()!=args.after:
            raise ValueError('ext2 image revision mismatch')
        ext2_source_changes(args.before,args.after)
        servers = dict(baseline=(None,None),candidate=(None,donor))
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
    target.add_argument('--vm-worker', action='store_true',
                        help='compare matched Alpha and Alter supervisor endpoints')
    p.add_argument('--supervisor-cpu', type=int, choices=(0,1),
                   help='priority 21 CPU for --vm-worker, keeping @fork-local 4')
    target.add_argument('--alpha',action='store_true',help='replace just the Alpha boot member on both arms')
    target.add_argument('--ext2-from',type=Path,help='compare base with the ext2 service from this build')
    target.add_argument('--build-ext2',action='store_true',help='build and compare only the new ext2 service')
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
    if args.vm_worker != (args.supervisor_cpu is not None):
        p.error('--vm-worker and --supervisor-cpu must be specified together')
    if args.vm_worker and (args.scope_tsc_hz is not None or args.blocks_only or
                           any(args.supervisor_cpu >= c['vcpus'] for c in args.plans)):
        p.error('VM worker comparisons require uninstrumented boots and a present CPU')
    if args.timeout<1:
        p.error('invalid timeout')
    if args.scope_tsc_hz is not None and (
            args.alpha or args.ext2_from or args.build_ext2 or not 0<args.scope_tsc_hz<2**56
            or any(config['accel']!='kvm' for config in args.plans)):
        p.error('--scope-tsc-hz requires an Alter-only KVM comparison with a positive TSC frequency')
    args.before,args.after = (read('git','rev-parse','--verify',r+'^{commit}') for r in (args.before,args.after))
    with (BENCH/'.running').open('a') as lock, tempfile.TemporaryDirectory(prefix='macro-pair-') as temp:
        lock_runner(lock,args.wait_lock)
        raise SystemExit(run(args,Path(temp)))
