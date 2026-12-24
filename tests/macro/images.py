"""Debian payload, common disk and local workload plan for the two kernels."""
import argparse
import utd
import copy
import hashlib
import io
import json
import os
from pathlib import Path
import re
import runpy
import shutil
import subprocess as sp
import tarfile
import tempfile

from newc import replace_alpha, replace_ext2
from reference import ROOT, HERE, CC, sha

DEBIAN = runpy.run_path(str(ROOT/'thirdparty/debian/build.py'))
PREFIX = 'debian/rootfs/'
OFFSET = 65 * 1024**2
SIZE = 1536 * 1024**2
AGENT = '/alter/linux/debian/rootfs/usr/local/bin/measure'


def dataset():
    # 65,536 sortable 64-byte records. Integer and byte operations are stable
    # across Python releases, unlike a distribution-specific random generator.
    return b''.join(f'{(i * 7919) % 65536:05d} idx={i:05d} '.encode()
                    + hashlib.sha256(str(i).encode()).hexdigest()[:47].encode()
                    + b'\n' for i in range(65536))


def manifest(archive, entries):
    installed = {}
    status = archive.extractfile(entries['var/lib/dpkg/status']).read().decode()
    for paragraph in status.split('\n\n'):
        fields = dict(line.split(': ',1) for line in paragraph.splitlines()
                      if not line.startswith(' ') and ': ' in line)
        if fields.get('Status') == 'install ok installed':
            installed[fields['Package']] = fields['Version']
    binaries = {}
    for name,member in entries.items():
        if member.isfile() and (name.startswith(('usr/bin/', 'usr/sbin/','usr/libexec/'))
                                or '.so' in name or name == 'etc/ld.so.cache'):
            with archive.extractfile(member) as stream:
                binaries['/'+name] = hashlib.file_digest(stream, 'sha256').hexdigest()
    return dict(packages=installed, files=binaries)


def overlay(debian, work):
    work.mkdir(exist_ok=True,parents=True)
    config = DEBIAN['configuration']()
    config['process']['args'] = ['/usr/local/bin/measure']
    data = dataset()
    if len(data) != 4*1024**2:
        raise ValueError(len(data))
    sp.run([*CC, HERE/'measure.c', '-o', work/'measure'],check=True)
    with tarfile.open(debian) as src:
        entries = DEBIAN['archive_entries'](src)
        version = src.extractfile(entries['etc/debian_version']).read().decode().strip()
        if not version.startswith('13.'):
            raise ValueError(version)
        inventory = manifest(src,entries)
        inventory.update(debian_version=version, archive_sha256=sha(debian),
                         input_sha256=hashlib.sha256(data).hexdigest(), input_size=len(data),
                         measure_sha256=sha(work/'measure'), agent_flags=CC,
                         agent_source=sha(HERE/'measure.c'), config=config)
        with tarfile.open(work/'overlay.tar','x') as dest:
            for name,member in sorted(entries.items(), key=lambda kv:(kv[0].count('/'),kv[0])):
                target = copy.copy(member)
                target.name = PREFIX + name
                target.pax_headers = {}
                target.mode &= 0o1777
                if member.islnk():
                    target.linkname = PREFIX + DEBIAN['archive_name'](member.linkname)
                if member.isfile():
                    with src.extractfile(member) as data_stream:
                        dest.addfile(target, data_stream)
                else:
                    dest.addfile(target)
            def put(name,body,mode=0o644):
                info = tarfile.TarInfo(name)
                info.size = len(body)
                info.mode = mode
                dest.addfile(info,io.BytesIO(body))
            put('debian/config.json',json.dumps(config,indent=2).encode())
            put(PREFIX+'usr/local/bin/measure',(work/'measure').read_bytes(),0o755)
            put(PREFIX+'etc/macro-plan',b'/usr/bin/true\n')
            put(PREFIX+'opt/records',data)
        (work/'inventory.json').write_text(json.dumps(inventory,sort_keys=True,indent=2)+'\n')
    print('Debian',version,len(inventory['packages']),'packages',len(inventory['files']),'file hashes')


def placement_diagnostic(head):
    """Use the syscall control's priority-4 placement in a diagnostic boot only."""
    old = b'@fork-local 4\n'
    new = b'@placement 4 0\n'
    title = b'# Alpha embedded boot list.'
    if head.count(old)!=1 or head.count(title)!=1:
        raise ValueError('cannot identify unique boot-list directives')
    # Keep the CPIO length constant by taking a space from the comment.
    result = head.replace(old,new,1).replace(title,title.replace(b'# ',b'#'),1)
    if len(result)!=len(head):
        raise ValueError('boot archive geometry changed')
    return result


def patch(base, dst, files, boot_images=None, ext2=None, place=False, *, alpha=None, launch=None, boot_list=None):
    """Edit the ext2 partition in memory and verify all replacements before boot."""
    if dst.exists() or base.stat().st_size < OFFSET+SIZE:
        raise ValueError('need a new path and a complete Nanami disk')
    with os.fdopen(os.memfd_create('macro-root'),'w+b',buffering=0) as dev, base.open('rb') as src:
        devpath = f'/proc/{os.getpid()}/fd/{dev.fileno()}'
        head = src.read(OFFSET)
        if boot_list is not None:
            original, replacement = boot_list
            if place or head.count(original) != 1 or len(original) != len(replacement):
                raise ValueError('ambiguous boot list or changed geometry')
            head = head.replace(original, replacement)
        if place:
            head = placement_diagnostic(head)
        binaries = {}
        if alpha:
            if ext2 or place:
                raise ValueError('expected an isolated Alpha replacement')
            boot_images = dict(boot_images)
            head = replace_alpha(head,boot_images['alpha'].read_bytes(),alpha.read_bytes())
            boot_images['alpha'] = alpha
        if ext2:
            boot_images = dict(boot_images)
            head = replace_ext2(head,boot_images['ext2-server'].read_bytes(),ext2.read_bytes())
            boot_images['ext2-server'] = ext2
        for name,path in (boot_images or {}).items():
            data = path.read_bytes()
            if not data or data not in head:
                raise ValueError(f'boot image missing {name}')
            binaries[name] = hashlib.sha256(data).hexdigest()
        for _ in range(SIZE//1048576):
            block = src.read(1048576)
            if len(block)!=1048576 or dev.write(block)!=len(block):
                raise OSError('short partition')
        def debug(cmd):
            return sp.check_output(['debugfs','-w','-R',cmd,devpath],stderr=sp.DEVNULL,
                                   env={**os.environ, 'LC_ALL':'C'})
        for guestpath,local in files.items():
            if any(c.isspace() for c in guestpath) or not guestpath.startswith('/'):
                raise ValueError(guestpath)
            debug('rm '+guestpath)
            debug(f'write "{local}" {guestpath}')
            # debugfs inherits the staging file's mode, which can lose +x
            # during copying. Install the same mode as the original images.
            if guestpath in (AGENT, '/bin/alter-linux', '/bin/negoto'):
                debug(f'set_inode_field {guestpath} mode 0100755')
                if not re.search(rb'\bMode:\s+0755\b', debug('stat '+guestpath)):
                    raise ValueError('missing executable mode for '+guestpath)
            if debug('cat '+guestpath) != local.read_bytes():
                raise ValueError('disk mismatch for '+guestpath)
        if launch is not None:
            launch.update(utd.launch(debug('cat /nanami/session-list')))
        for name in ('alter-linux','negoto','posix-server','alter'):
            data = debug('cat /bin/'+name)
            if name == 'alter-linux' and launch and launch.get('receiver'):
                utd.check_embedding(data,launch['receiver'])
            if not data.startswith(b'\x7fELF'):
                raise ValueError(f'rootfs missing {name}')
            binaries[name] = hashlib.sha256(data).hexdigest()
        sp.run(['e2fsck','-fn',devpath],check=True,capture_output=True)
        with dst.open('xb') as result:
            result.write(head)
            dev.seek(0)
            shutil.copyfileobj(dev,result,1048576)
            shutil.copyfileobj(src,result,1048576)
    if dst.stat().st_size != base.stat().st_size:
        raise ValueError('changed image geometry')
    return binaries


if __name__ == '__main__':
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('archive',type=Path)
    p.add_argument('work',type=Path)
    args = p.parse_args()
    overlay(args.archive,args.work)
