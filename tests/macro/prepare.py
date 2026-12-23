"""Assemble a reusable pair of test images from a pinned revision."""
import json
import utd
from pathlib import Path
import shutil
import subprocess as sp
import sys
import tempfile
from reference import HERE, ROOT, check, sha
from images import overlay
from result_time import history as result_history

ARTIFACTS = ('disk.img','inventory.json','hashes','revision','submodules','alter-profile',
             'kernel','alpha','ext2-server','profile-env.json','alter-scope','measure-scope')


def boot_images(work):
    if (work/'build.json').is_file():
        return {name:work/name for name in ('kernel','alpha','ext2-server')}
    src = work/'src'
    return {'kernel':src/'spencer/out/x86_64-pc99-release/a9n/kernel.elf',
            'alpha':src/'out/alpha-target/alpha-x86_64-unknown-a9n/release/alpha',
            'ext2-server':src/'nanami/servers/target/x86_64-unknown-a9n/release/ext2_server'}


def prepare(inputs,revision,builds,*,alpha_exec=False,alpha_scope_hz=None):
    if alpha_scope_hz and not alpha_exec:
        raise ValueError('paired diagnostics need a disposable Alpha build')
    inputs.mkdir(parents=True,exist_ok=True)
    builds.mkdir(parents=True,exist_ok=True)
    rev = sp.check_output(['git','rev-parse','--verify',revision+'^{commit}'],cwd=ROOT,text=True).strip()
    out = builds/rev
    archive = inputs/'debian.tar'
    if not archive.exists():
        sp.run([HERE/'bootstrap.sh',inputs],check=True)
    check(archive,(inputs/'debian.tar.sha256').read_text().split()[0])
    if not (inputs/'linux.json').exists():
        sp.run([sys.executable,'-B',HERE/'reference.py',inputs],check=True)
    if not out.exists():
        with tempfile.TemporaryDirectory(dir=builds) as temp:
            stage = Path(temp)/'stage'
            overlay(archive,stage)
            command = [HERE/'build.sh',stage,rev]
            if alpha_exec:
                command.append('alpha-exec')
            sp.run(command,check=True)
            for name,path in boot_images(stage).items():
                shutil.copyfile(path,stage/name)
            target = stage/'src/nanami/servers/target'
            receiver = (target/'x86_64-unknown-none/release/utd-receiver').read_bytes()
            release = (target/'x86_64-unknown-a9n/release/alter-linux').read_bytes()
            embedded = {'release':utd.embedded(release,receiver)}
            sp.run([HERE/'profile.sh',stage],check=True)
            sp.run([HERE/'scope.sh',stage]+([str(alpha_scope_hz)] if alpha_scope_hz else []),check=True)
            for key in ('alter-profile','alter-scope'):
                # Older revisions can still be used for release comparisons.
                # A diagnostic without a receiver will be rejected at launch.
                server = (stage/key).read_bytes()
                if receiver in server:
                    embedded[key] = utd.embedded(server,receiver)
            bundle = Path(temp)/'bundle'
            bundle.mkdir()
            for name in ARTIFACTS:
                (stage/name).rename(bundle/name)
            manifest = dict(owner='nanami-debian-macro-v1',commit=rev,utd=embedded,
                            files={name:sha(bundle/name) for name in ARTIFACTS})
            (bundle/'build.json').write_text(json.dumps(manifest,indent=2)+'\n')
            bundle.rename(out)
    manifest = json.loads((out/'build.json').read_text())
    if manifest['commit']!=rev:
        raise ValueError('build revision mismatch')
    for name in ARTIFACTS:
        check(out/name,manifest['files'][name])
    if (b'[exec.profile]' in (out/'alpha').read_bytes()) != alpha_exec:
        raise ValueError('unexpected Alpha instrumentation')
    inventory = json.loads((out/'inventory.json').read_text())
    check(archive,inventory['archive_sha256'])
    check(HERE/'measure.c',inventory['agent_source'])
    return out


def recorded_build(doc):
    """A failed assertion can still have a complete pair of recorded boots."""
    meta = doc['metadata']
    if not meta.get('finish') or 'build_bundle' not in meta:
        return None
    if doc['status']=='partial':
        # Keep interrupted and unvalidated images. A fully captured error
        # remains a failed trial in the original, immutable JSON.
        if not doc['events'] or not doc['workloads']:
            return None
        count = next(iter(doc['workloads'].values()))['boots']
        if type(count) is not int or count<1 or len(doc['boots'])!=2*count:
            return None
        expected = {(system,n) for n in range(count) for system in ('Linux','Alter/Linux')}
        if {(b['system'],b['pair']) for b in doc['boots']}!=expected:
            return None
        for b in doc['boots']:
            if (b['status']!='completed' or len(b['samples'])!=len(doc['events'])
                    or not b['trials'] or not all(isinstance(t['valid'],bool) for t in b['trials'])):
                return None
    elif doc['status']!='completed':
        return None
    return meta['build_bundle']


def prune_builds(builds,bench,active):
    """Keep the current and previous managed image. Skip modified or unmeasured bundles."""
    import re
    from cleanup import owned
    if not builds.is_dir() or not owned(builds):
        return []
    history = {}
    for path in result_history(bench):
        try:
            doc = json.loads(path.read_bytes())
            bundle = recorded_build(doc)
            if bundle:
                history.setdefault(bundle['commit'],bundle)
        except (ValueError,KeyError,TypeError,AttributeError):
            continue
    keep = {p.resolve() for p in active if p is not None}
    for commit in history:
        directory = builds/commit
        if directory.is_dir() and directory.resolve() not in keep:
            keep.add(directory.resolve())
            break
    pruned = []
    for directory in builds.iterdir():
        if (not re.fullmatch('[0-9a-f]{40}',directory.name) or directory.name not in history
                or not owned(directory) or not directory.is_dir() or directory.resolve() in keep):
            continue
        paths = [directory/name for name in (*ARTIFACTS,'build.json')]
        if (set(directory.iterdir())!=set(paths) or
                not all(p.is_file() and owned(p) and p.stat().st_nlink==1 for p in paths)):
            continue
        if sp.run(['pgrep','-x','qemu-system-x86'],stdout=sp.DEVNULL).returncode!=1:
            break
        manifest = history[directory.name]
        if (manifest.get('owner')!='nanami-debian-macro-v1'
                or json.loads(paths[-1].read_bytes())!=manifest
                or any(sha(p)!=manifest['files'].get(p.name) for p in paths[:-1])):
            continue
        for p in paths:
            p.unlink()
        directory.rmdir()
        pruned.append(directory.name)
    return pruned
