"""Reproducible archive inputs for Debian installation, builds and extraction."""
import base64
import gzip
import io
from pathlib import PurePosixPath
import tarfile


def compressed_tree(files):
    data = io.BytesIO()
    with tarfile.open(fileobj=data, mode='w', format=tarfile.USTAR_FORMAT) as archive:
        parents = {p for path in files for p in PurePosixPath(path).parents}
        for path in sorted(parents):
            item = tarfile.TarInfo('./' if path==PurePosixPath('.') else './'+str(path)+'/')
            item.type = tarfile.DIRTYPE
            item.mode = 0o755
            item.mtime = 1577836800
            archive.addfile(item)
        for name,payload in sorted(files.items()):
            item = tarfile.TarInfo('./'+name)
            item.size = len(payload)
            item.mtime = 1577836800
            archive.addfile(item,io.BytesIO(payload))
    # No current date, host owner, host path or source file from the guest.
    return gzip.compress(data.getvalue(),compresslevel=6,mtime=0)


def source_deb(payload):
    # Three ordinary ar members with fixed ASCII headers. No scripts, triggers,
    # dependency resolution or generated binaries in this input package.
    control = (b'Package: macro-source\nVersion: 1.0\nArchitecture: all\n'
               b'Maintainer: Bench <bench@example.invalid>\nDescription: Build input\n')
    data = bytearray(b'!<arch>\n')
    for name,body in [('debian-binary',b'2.0\n'),
                      ('control.tar.gz',compressed_tree({'control':control})),
                      ('data.tar.gz',payload)]:
        header = f'{name:<16}{1577836800:<12}{0:<6}{0:<6}{"100644":<8}{len(body):<10}`\n'
        data.extend(header.encode())
        data.extend(body)
        if len(body)%2:
            data.extend(b'\n')
    return bytes(data)


def mixed_cases(Case,pipeline,digest,makefile,source):
    directory = 'usr/src/macro-source'
    entries = {'Makefile':makefile.encode(),'main.c':source.encode()}
    for i in range(8):
        entries[f'f{i}.c'] = f'unsigned f{i}(void) {{ return {i}; }}\n'.encode()
    payload = compressed_tree({directory+'/'+k:v for k,v in entries.items()})

    def fixture(path,blob):
        raw = base64.b64encode(blob).decode()
        # Alter/Linux accepts 4096 bytes per argument including the NUL.
        # Leave room for the shell command and split on base64 quartets.
        chunk_size = 4000
        commands = []
        for start in range(0, len(raw), chunk_size):
            redirect = '>>' if start else '>'
            chunk = raw[start:start+chunk_size]
            commands.append((pipeline(f"printf %s '{chunk}' | base64 -d {redirect} {path}"),''))
        return (*commands, (['/usr/bin/sha256sum',path],digest(blob,path)))

    def check(root):
        files = {root+'/'+directory+'/'+k:v for k,v in sorted(entries.items())}
        return ['/usr/bin/sha256sum',*files],''.join(digest(v,k) for k,v in files.items())

    root = '/tmp/macro-dpkg'
    db = root+'/var/lib/dpkg'
    log = '/tmp/macro-dpkg.log'
    deb = 'macro-source.deb'
    clean = (pipeline(f'rm -rf {root} {log} {deb}; mkdir -p {db}; : > {db}/status'),'')
    status = ['/usr/bin/dpkg-query','--admindir='+db,'--show',
              '--showformat=${Status} ${Package} ${Version} ${Architecture}\\n','macro-source']
    install = Case('mixed','dpkg',
        ['/usr/bin/dpkg','--root='+root,'--log='+log,'--install',deb],1,'packages',
        'Selecting previously unselected package macro-source.\n'
        '(Reading database ... 0 files and directories currently installed.)\n'
        'Preparing to unpack macro-source.deb ...\n'
        'Unpacking macro-source (1.0) ...\nSetting up macro-source (1.0) ...\n',
        prepare=(clean,*fixture(deb,source_deb(payload))),
        verify=((status,'install ok installed macro-source 1.0 all\n'),check(root)))

    programs = {'dpkg-install':install}
    tree = '/tmp/macro-build'
    tar = 'macro-source.tar.gz'
    start = (pipeline(f'rm -rf {tree} {tar}; mkdir {tree}'),'')
    build = tree+'/'+directory
    # Pass make arguments as distinct argv elements, including the explicit
    # jobserver choice. A failed extraction must stop before make starts.
    command = pipeline(f'tar -xzf {tar} -C {tree}; exec make -s -C {build} "$@"')
    for jobs in (1,4):
        suffix = '-pipe' if jobs>1 else ''
        args = ['--jobserver-style=pipe'] if jobs>1 else []
        programs[f'unpack-build-j{jobs}'+suffix] = Case('mixed','make',
            [*command,'build',f'-j{jobs}',*args],9,'translation_units',
            prepare=(start,*fixture(tar,payload)),threads=jobs,
            verify=(check(tree),([build+'/result'],'28\n')))
    # The ordinary tar-extract plan has one flat directory. Exercise a
    # two-level fanout with small objects and independently check every
    # extracted path, type and file digest in C locale.
    shards = {f'{bucket:02d}/{slot:02d}/data': f'{64*bucket+slot:064x}'.encode()
              for bucket in range(32) for slot in range(64)}
    paths = {f'd {parent}\n' for name in shards for parent in PurePosixPath(name).parents
             if parent != PurePosixPath('.')}
    paths.update(f'f {name}\n' for name in shards)
    checksums = ''.join(digest(shards[k], k) for k in sorted(shards))
    archive = 'shards.tar.gz'
    fresh = (pipeline('rm -rf shards; mkdir shards'), '')
    listing = r"find . -mindepth 1 -printf '%y %P\n' | sort | sha256sum"
    content = r"find . -type f -printf '%P\0' | sort -z | xargs -0 -n 128 sha256sum | sha256sum"
    programs['tar-shards'] = Case('metadata','tar',
        ['/usr/bin/tar','-xzf',archive,'-C','shards'],len(shards),'files',
        prepare=(fresh,*fixture(archive,compressed_tree(shards))),
        verify=((pipeline('cd shards; '+listing),digest(''.join(sorted(paths)).encode())),
                (pipeline('cd shards; '+content),digest(checksums.encode()))))
    return programs
