#!/usr/bin/env python3
"""Run paired Debian macro workloads in isolated snapshots."""
import argparse
from contextlib import nullcontext
from result_time import now, stamp, SUFFIX
import fcntl
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess as sp
import tempfile
import time
import sys
from analyze import analyze
from validation import validate
from alpha_payload import loaded_elf
import worker_pair
from cleanup import prune
from images import dataset, patch, OFFSET
import network
import utd
from paired import SYSTEMS, coverage, plan_matches
import exec_profile
from machine import boot
from prepare import boot_images, prepare, prune_builds
from reference import ROOT, HERE, sha, check
from workloads import asdict, cases, plan, ENV, Case

BENCH = ROOT/'bench'
M = ROOT/'out/macro'


def lock_runner(lock,wait):
    # Waiting, checking QEMU and starting a run must share one lock acquisition.
    # A separate 'flock ... true' releases the lock before starting the runner.
    fcntl.flock(lock,fcntl.LOCK_EX if wait else fcntl.LOCK_EX|fcntl.LOCK_NB)
    if sp.run(['pgrep','-x','qemu-system-x86'],stdout=sp.DEVNULL).returncode!=1:
        raise RuntimeError('QEMU is already in use')


def read(*args):
    return sp.check_output(args,cwd=ROOT,text=True).strip()


def save(path,doc):
    encoded = (json.dumps(doc,ensure_ascii=False,allow_nan=False,indent=1)+'\n').encode()
    staged = tempfile.NamedTemporaryFile(dir=path.parent,delete=False)
    try:
        with staged:
            staged.write(encoded)
            staged.flush()
            os.fsync(staged.fileno())
            # Verify the actual checkpoint while the previous one is still
            # available. A short write or a lossy JSON field must not replace it.
            staged.seek(0)
            saved = staged.read()
            if saved!=encoded or json.loads(saved)!=doc:
                raise ValueError('JSON failed round trip')
        os.replace(staged.name,path)
    except BaseException:
        Path(staged.name).unlink(missing_ok=True)
        raise


def git(repo):
    def output(*args):
        return read('git','-C',repo,*args)
    return dict(sha=output('rev-parse','HEAD'),branch=output('branch','--show-current'),
                status=output('status','--porcelain=v1'),diff_sha256=hashlib.sha256(
                sp.check_output(['git','-C',repo,'diff','--binary','HEAD'])).hexdigest())


def verify_ext2_source(src,base,info,ext2):
    if (src['base']!=base or src['commit']!=info['commit'] or src['sha256']!=info['sha256']
            or src['loaded_sha256']!=loaded_elf(ext2.read_bytes())):
        raise ValueError('ext2 donor does not match build record')


def build_alter(base, revision, directory, scoped=False, scope_tsc_hz=None, *, worker=False):
    """Change one server without rebuilding the disk or any boot service."""
    rev = read('git','rev-parse','--verify',revision+'^{commit}')
    before = (base/'revision').read_text().strip()
    files = read('git','diff','--name-only',before,rev,'--','nanami','spencer').splitlines()
    if worker:
        worker_pair.check_sources(files)
    elif not all(f.startswith('nanami/servers/apps/alter/') for f in files):
        raise ValueError('changes outside Alter require a full build')
    with tempfile.TemporaryDirectory(dir=M/'builds') as temp:
        stage = Path(temp)/'stage'
        sp.run([HERE/'build-alter.sh',rev,stage],cwd=ROOT,check=True,stdout=sys.stderr)
        name = 'alter-scope' if scoped else 'alter-linux'
        if scoped:
            cmd = [HERE/'scope.sh',stage]
            if scope_tsc_hz:
                cmd.append(str(scope_tsc_hz))
            sp.run(cmd,cwd=ROOT,check=True,stdout=sys.stderr)
            check(stage/'measure-scope',sha(base/'measure-scope'))
        binary = directory/name
        shutil.copy2(stage/name,binary)
        receiver = utd.embedded(binary.read_bytes(),(stage/'utd-receiver').read_bytes())
    return binary,dict(commit=rev,files=files,sha256=sha(binary),receiver_sha256=receiver['sha256'],
                       receiver=receiver,
                       loaded_sha256=loaded_elf(binary.read_bytes()))


def json_arrays(value):
    """Convert tuples only. Leave lossy key coercions and NaN for save to reject."""
    if isinstance(value,dict):
        return {k:json_arrays(v) for k,v in value.items()}
    if isinstance(value,(list,tuple)):
        return [json_arrays(v) for v in value]
    return value


def initial_checkpoint(doc,scoped):
    # The plan already contains the scope prefix. A reader can inspect the
    # first checkpoint while the image and observer binaries are being verified.
    doc = json_arrays(doc)
    if scoped:
        doc['metadata']['profile'] = dict(feature='syscall-scope')
    if not plan_matches(doc):
        raise ValueError('guest command plan differs from saved workload definitions')
    return doc


def run_pairs(opts,doc,path,run,inputs,image,cpus,payload,alpha_exec):
    events = doc['events']
    for pair in range(opts.boots):
        order = SYSTEMS if pair%2==0 else SYSTEMS[::-1]
        for name in order:
            dest = run/f'boot-{len(doc["boots"]):02}'
            print(now().isoformat(),name,pair,flush=True)
            with (network.origin(payload) if payload is not None else nullcontext()) as origin:
                record = boot(name,inputs,image,dest,accel=opts.accel,cpus=cpus,
                              count=len(events),timeout=opts.timeout,profile=opts.phase=='profile')
            if origin:
                record['http_origin'] = origin
            record['pair'] = pair
            # Test the complete checkpoint before publishing it in memory.
            # A failed conversion must not make the final error save fail too.
            record = json_arrays(record)
            save(path,dict(doc,boots=[*doc['boots'],record]))
            doc['boots'].append(record)
            if alpha_exec and name=='Alter/Linux' and record['status']=='completed':
                for row,event in zip(record['samples'],events):
                    if event['phase']=='timed':
                        diagnostic = exec_profile.decode(row['profile'],record['tsc_hz'])
                        if not diagnostic['totals_ns'].get('exec'):
                            record.update(status='failed',error='Missing timed Alpha exec sample')
                            break
            validate(record,events,opts.scope,getattr(opts,"scope_tsc_hz",None),require_utd=opts.scope)
            save(path,doc)
            print(record['status'],record.get('error',''),[(t['workload'],
                round(t.get('elapsed_ns',0)/1e6,2) if t['valid'] else t['errors'][:2])
                for t in record['trials'] if not t['warmup']],flush=True)


def pressure_observer(meta,server):
    if b'[ext2.pressure]' not in server.read_bytes():
        return
    if meta['phase']!='profile':
        raise ValueError('ext2 pressure logging requires a diagnostic run')
    meta['profile']['ext2_pressure'] = 'Serial counts before cache pressure writeback'


def execute(opts):
    BENCH.mkdir(exist_ok=True)
    work = opts.base.resolve()
    alpha_exec = getattr(opts,'alpha_exec_profile',False)
    if (b'[exec.profile]' in boot_images(work)['alpha'].read_bytes()) != alpha_exec:
        raise ValueError('Alpha observer mismatch')
    inputs = opts.inputs.resolve()
    start = now()
    run_id = stamp(start)
    path = BENCH/(run_id+SUFFIX)
    trial_root = M/'runs'
    trial_root.mkdir(exist_ok=True)
    run = trial_root/run_id
    run.mkdir()
    data = json.loads((work/'inventory.json').read_text())
    cpus = [8,10,12,14][:opts.vcpus]
    menu = cases()
    if opts.workloads and 'utd-probe' in opts.workloads:
        if not opts.scope or opts.phase != 'profile':
            raise ValueError('utd-probe requires --phase profile --scope')
        # Positive control, never part of the default application suite.
        command = r'my $nr=39; my $pid=$$; for (1..4096) { die unless syscall($nr)==$pid } print "4096\n"'
        menu['utd-probe'] = Case('diagnostic', 'perl', ['/usr/bin/perl','-e',command],
                                 4096, 'getpid calls', '4096\n')
    selected = {k:menu[k] for k in opts.workloads} if opts.workloads else menu
    body, events = plan(selected,opts.warmup,opts.iterations)
    if opts.scope:
        body = b''.join((b'@' if event['phase']=='timed' else b'')+line
                        for event,line in zip(events,body.splitlines(keepends=True),strict=True))
    (run/'plan').write_bytes(body)
    if path.exists():
        raise FileExistsError(path)
    rev = (work/'revision').read_text().strip()
    meta = dict(run_id=run_id,start=run_id,phase=opts.phase,commit=rev,
        git={p:git(ROOT/p) for p in ('.','spencer','spencer/A9N','spencer/Nun','spencer/a9nloader-rs')},
        submodules=dict(s.split() for s in (work/'submodules').read_text().splitlines()),
        scripts={p.name:sha(p) for p in sorted(HERE.iterdir()) if p.suffix in ['.sh','.py','.c']},
        plan_sha256=sha(run/'plan'),free_space_before=shutil.disk_usage(run).free,
        rustc=read('rustc','-Vv'),clang=read('clang','--version'),gcc=read('gcc','--version'),
        build='SMP release profile, --skip-cpp --no-linux-bins --no-freebsd-bins --rootfs-block-size 4096 --size-mib 1536',
        debian=data,linux=json.loads((inputs/'linux.json').read_text()),label=opts.label)
    if (work/"build.json").is_file():
        meta["build_bundle"] = json.loads((work/"build.json").read_bytes())
    env = dict(os=platform.platform(),kernel=platform.release(),cpu=read('lscpu','-J'),
        physical_memory_bytes=os.sysconf('SC_PHYS_PAGES')*os.sysconf('SC_PAGE_SIZE'),
        qemu=read('qemu-system-x86_64','--version').splitlines()[0],accel=opts.accel,
        vcpus=opts.vcpus,cpus=cpus,helper=2,ram_mib=4096,
        disk='same ext2 filesystem on ich9-ahci with a fresh qcow2 overlay per boot, cache=writeback, flush enabled',
        differences='Linux mounts ext2 through its ext4 driver with noatime and uses chroot. Alter/Linux uses the user-space ext2 server and a Negoto bundle. Guest caches and writeback policies differ. Host page cache is retained.',
        network='QEMU user network, legacy virtio-net, output sent to loopback:18092 outside the measured interval',
        mode='headless Negoto --mode utd',env=ENV,cwd='/tmp')
    payload = dataset() if 'http-download' in selected else None
    if payload is not None:
        env['http_origin'] = dict(url=network.URL,cpu=6,endpoint=list(network.ENDPOINT),
            input_sha256=hashlib.sha256(payload).hexdigest(),body_bytes=len(payload),
            method='guest curl via QEMU user network to a dedicated, memory-backed host responder')
        if env['http_origin']['input_sha256']!=data['input_sha256']:
            raise ValueError('download input differs from the pinned records')
    doc = dict(schema_version=1,metadata=meta,environment=env,events=events,
        workloads={name:dict(**asdict(case), version=data['packages'][case.package],
                             iterations=opts.iterations,warmups=opts.warmup,boots=opts.boots,
                             timeout_s=opts.timeout,cache='within-boot reuse, no eviction')
                   for name,case in selected.items()},boots=[],status='running',
        method='fork through wait4 including exec and child exit. TSC with QMP frequency on KVM, guest monotonic on TCG. Unadjusted host receipt interval for diagnostics. Warmups and verification are excluded. No subtraction.',
        optimization={'label':opts.label})
    doc = initial_checkpoint(doc,opts.scope)
    (run/'owner').write_text('nanami-debian-macro-v1 '+run_id+'\n')
    doc["metadata"]["pruned_runs"] = prune(trial_root,BENCH)
    save(path,doc)
    print(path,flush=True)
    image = run/'common.img'
    try:
        check(work/'disk.img',(work/'hashes').read_text().split()[0])
        check(inputs/'vmlinuz',meta['linux']['kernel'])
        check(inputs/'initrd',meta['linux']['initrd'])
        changes = {'/alter/linux/debian/rootfs/etc/macro-plan':run/'plan'}
        if opts.alter_only:
            server,info = opts.alter_only
            check(server,info['sha256'])
            changes['/bin/alter-linux'] = server
            doc['metadata'].update(base_commit=rev,commit=info['commit'],alter_build=info,
                                   controlled_replacement='root filesystem alter-linux only')
            doc['optimization'].update(target='alter-linux',files=info['files'])
        if opts.negoto:
            changes['/bin/negoto'] = opts.negoto.resolve()
            doc['metadata']['launcher'] = dict(commit=read('git','rev-parse',opts.negoto_rev+'^{commit}'),
                                                sha256=sha(opts.negoto))
        if opts.scope:
            changes['/bin/alter-linux'] = opts.alter_only[0] if opts.alter_only else work/'alter-scope'
            changes['/alter/linux/debian/rootfs/usr/local/bin/measure'] = work/'measure-scope'
            doc['metadata']['profile'].update(observer='owner-checked syscall-scope and QMP blockstats',
                server_sha256=sha(changes['/bin/alter-linux']),agent_sha256=sha(work/'measure-scope'),
                env={'NANAMI_LINUX_UNSUPPORTED_TRACE':'1','NANAMI_SCOPE_UTD':'1'},
                scope_tsc_hz=opts.scope_tsc_hz,
                includes='supervisor observations with local UtD enabled, excluding local completions, through wait4, including one duplicate PR_SET_NAME and supervisor clock calls')
        elif opts.phase=='profile' and not opts.blocks_only:
            changes['/bin/alter-linux'] = work/'alter-profile'
            doc['metadata']['profile'] = dict(env={'NANAMI_ALTER_PROFILE':'1'},
                server_sha256=sha(work/'alter-profile'),observer='QMP counters at host receipt of each BEGIN/END')
            trace = work/'profile-env.json'
            if trace.exists():
                doc['metadata']['profile']['env'] = json.loads(trace.read_bytes())
        if opts.phase=='profile' and opts.blocks_only:
            doc['metadata']['profile'] = dict(observer='QMP counters at host receipt of each BEGIN/END')
        if alpha_exec:
            profile = doc['metadata']['profile']
            profile.setdefault('env',{})['NANAMI_EXEC_PROFILE'] = '1'
            profile['observer'] += '. Alpha exec/reap counter deltas with serial output during execution.'
        meta = doc['metadata']
        ext2 = None
        if opts.ext2_from:
            other = opts.ext2_from.resolve()
            if (work/'submodules').read_bytes()!=(other/'submodules').read_bytes():
                raise ValueError('ext2 donor uses a different platform')
            target = (other/'revision').read_text().strip()
            ext2 = boot_images(other)['ext2-server']
            meta.update(base_commit=rev,commit=target,controlled_replacement='boot archive ext2-server only')
            info = dict(commit=target,sha256=sha(ext2),bytes=ext2.stat().st_size,
                        base_sha256=sha(boot_images(work)['ext2-server']))
            if (other/'source.json').exists():
                src = json.loads((other/'source.json').read_bytes())
                verify_ext2_source(src,rev,info,ext2)
                info['source'] = src
            meta['ext2_build'] = info
            doc['optimization'].update(target='ext2-server',
                files=read('git','diff','--name-only',rev,target,'--','nanami/servers/core-services/ext2-server').splitlines(),
                purpose=read('git','show','-s','--format=%s',target),hypothesis=opts.label)
        alpha = None
        if getattr(opts,'alpha_only',None):
            alpha,info = opts.alpha_only
            check(alpha,info['sha256'])
            check(boot_images(work)['alpha'],info['base_sha256'])
            meta.update(base_commit=rev,commit=info['commit'],alpha_build=info,
                        controlled_replacement='both Alpha copies only, fixed slots and verified PT_LOAD')
            doc['optimization'].update(target='alpha',files=info['files'],hypothesis=opts.label,
                purpose=read('git','show','-s','--format=%s',info['commit']))
        boot_list = None
        cpu = getattr(opts, 'supervisor_cpu', None)
        if cpu is not None:
            if (not alpha or not opts.alter_only or opts.scope or opts.place or opts.phase == 'profile'
                    or cpu >= opts.vcpus or meta['alter_build']['commit'] != info['commit']):
                raise ValueError('expected matching VM worker builds and a present CPU')
            original = sp.check_output(['git', 'show', rev + ':nanami/servers/boot-list'], cwd=ROOT)
            pinned = worker_pair.placement(original, cpu)
            boot_list = original, pinned
            meta.update(placement_boot_list=pinned.decode(),
                        controlled_replacement='both Alpha slots and Alter/Linux, matched VM worker protocol')
            doc['environment']['placement'] = f'priority 21 on CPU {cpu}, @fork-local 4'
            doc['optimization']['target'] = 'Alpha and Alter/Linux'
        if opts.place:
            meta['profile']['placement'] = '@placement 4 0 replacing @fork-local 4'
            doc['environment']['placement'] = 'force priority 4 to guest CPU 0, diagnostic only'
        if not plan_matches(doc):
            raise ValueError('guest command plan differs from saved workload definitions')
        pressure_observer(meta,ext2 or boot_images(work)['ext2-server'])
        if opts.alter_only:
            receiver = meta['alter_build'].get('receiver')
        else:
            key = 'alter-scope' if opts.scope else (
                'alter-profile' if '/bin/alter-linux' in changes else 'release')
            receiver = meta.get('build_bundle',{}).get('utd',{}).get(key)
        if '/bin/alter-linux' in changes and not receiver:
            raise ValueError('rebuild the replacement with UtD receiver evidence')
        # Legacy release bundles have no reference receiver. Preserve that distinction.
        launch = meta['utd'] = dict(receiver=receiver)
        meta['binaries'] = patch(work/'disk.img',image,changes,boot_images(work),ext2,opts.place,
                                 alpha=alpha,launch=launch,boot_list=boot_list)
        check(run/'plan',meta['plan_sha256'])
        meta['firmware'] = {n:sha(ROOT/'spencer/a9nloader-rs/tools'/n)
                            for n in ('OVMF_CODE.fd','OVMF_VARS.fd')}
        meta['runner_dependencies'] = {'syscall_latency.py':sha(HERE.parent/'native-performance/syscall_latency.py'),
                                       'debian/build.py':sha(ROOT/'thirdparty/debian/build.py')}
        meta['image_sha256'] = sha(image)
        if opts.phase=='profile':
            if opts.scope:
                meta['runner_dependencies']['scope_events.py'] = sha(HERE.parent/'native-performance/scope_events.py')
            # The ext2 plan inode gets fresh timestamps on each run.
            # Compare the exact boot archive independently of those writes.
            with image.open('rb') as disk:
                head = disk.read(OFFSET)
            if len(head)!=OFFSET:
                raise ValueError('incomplete boot region')
            meta['boot_region_sha256'] = hashlib.sha256(head).hexdigest()
            del head
        save(path,doc)
        run_pairs(opts,doc,path,run,inputs,image,cpus,payload,alpha_exec)
        check(image,meta['image_sha256'])
        doc['status'] = 'completed' if coverage(doc,require_done=True)['valid'] else 'partial'
        doc['analysis'] = analyze(doc,BENCH)
    except BaseException as e:
        doc.update(status='failed',error=repr(e))
        raise
    finally:
        stop = now()
        doc['metadata'].update(finish=stamp(stop),duration_s=(stop-start).total_seconds())
        save(path,doc)
        if json.loads(path.read_text())==doc:
            image.unlink(missing_ok=True)
        doc["metadata"]["pruned_runs"] += prune(trial_root,BENCH)
        doc["metadata"]["pruned_builds"] = [] if alpha_exec else prune_builds(M/"builds",BENCH,[work,opts.ext2_from])
        doc['metadata']['free_space_after'] = shutil.disk_usage(run).free
        save(path,doc)
    return doc


if __name__=='__main__':
    p = argparse.ArgumentParser(description=__doc__)
    source = p.add_mutually_exclusive_group()
    source.add_argument('--base',type=Path)
    source.add_argument('--prepare',metavar='REV',help='provision missing inputs and build a committed revision (default HEAD)')
    p.add_argument('--independent',action='store_true',help='use fresh boots per workload and continue on guest timeouts')
    p.add_argument('--negoto',type=Path,help='use the same replacement launcher in both arms')
    p.add_argument('--negoto-rev',default='HEAD')
    p.add_argument('--ext2-from',type=Path,help='replace only the boot archive ext2 server from another build')
    p.add_argument('--alter-only',metavar='REV',help='build and substitute only Alter/Linux at this revision')
    p.add_argument('--inputs',type=Path,default=M/'inputs')
    p.add_argument('--vcpus',type=int,choices=(1,4),default=1)
    p.add_argument('--accel',choices=('kvm','tcg'),default='kvm')
    p.add_argument('--phase',choices=('pilot','baseline','profile','candidate','post-merge'),default='pilot')
    p.add_argument('--workloads',choices=[*cases(),'utd-probe'],nargs='+')
    p.add_argument('--boots',type=int,default=2)
    p.add_argument('--warmup',type=int,default=1)
    p.add_argument('--iterations',type=int,default=2)
    p.add_argument('--timeout',type=int,default=120)
    p.add_argument('--label',default='')
    p.add_argument('--blocks-only',action='store_true',help='only use QMP counters in a profile run')
    p.add_argument('--scope',action='store_true',help='collect the per-command Alter syscall ledger after wait4')
    p.add_argument('--scope-tsc-hz',type=int,help='diagnostic KVM TSC frequency, verified against QMP on every vCPU')
    p.add_argument('--alpha-exec-profile',action='store_true',
                   help='build a disposable KVM Alpha exec and reap diagnostic image')
    p.add_argument('--place',action='store_true',help='diagnostic priority-4 placement on guest CPU 0')
    p.add_argument('--wait-lock',action='store_true',help='queue behind an active benchmark')
    opts = p.parse_args()
    if opts.alpha_exec_profile:
        if (opts.phase!='profile' or opts.accel!='kvm' or opts.base or opts.alter_only or
                opts.ext2_from or opts.blocks_only or opts.negoto or opts.place):
            p.error('--alpha-exec-profile requires --phase profile, a fresh KVM build and no external replacements')
        opts.blocks_only = not opts.scope
    if opts.alter_only and (opts.ext2_from or opts.negoto or (opts.phase=='profile' and not (opts.blocks_only or opts.scope))):
        p.error('--alter-only supports a normal or --scope server on an unchanged base')
    if opts.scope_tsc_hz is not None and not (opts.scope and (opts.alter_only or opts.alpha_exec_profile) and opts.accel=='kvm'
                                               and 0<opts.scope_tsc_hz<2**56):
        p.error('--scope-tsc-hz requires a positive KVM frequency with --scope and --alter-only or --alpha-exec-profile')
    if opts.place and (opts.phase!='profile' or opts.vcpus!=4):
        p.error('--place is only available for a four-vCPU profile')
    if opts.scope and (opts.phase!='profile' or opts.blocks_only):
        p.error('--scope requires --phase profile without --blocks-only')
    if min(opts.boots,opts.iterations,opts.timeout)<1 or opts.warmup<0:
        p.error('invalid counts')
    BENCH.mkdir(exist_ok=True)
    with (BENCH/'.running').open('a') as lock, tempfile.TemporaryDirectory(prefix='macro-server-') as tmp:
        lock_runner(lock,opts.wait_lock)
        if opts.base is None:
            # Keep a diagnostic Alpha outside the normal image cache.
            builds = Path(tmp)/'builds' if opts.alpha_exec_profile else M/'builds'
            opts.base = prepare(opts.inputs.resolve(),opts.prepare or 'HEAD',builds,
                                alpha_exec=opts.alpha_exec_profile,
                                alpha_scope_hz=opts.scope_tsc_hz if opts.alpha_exec_profile else None)
        if opts.alter_only:
            (M/'builds').mkdir(parents=True,exist_ok=True)
            opts.alter_only = build_alter(opts.base,opts.alter_only,Path(tmp),opts.scope,opts.scope_tsc_hz)
        os.sched_setaffinity(0,{0,4})
        groups = [[k] for k in (opts.workloads or cases())] if opts.independent else [opts.workloads]
        status = 0
        for opts.workloads in groups:
            if execute(opts)['status']!='completed':
                status = 2
        sys.exit(status)
