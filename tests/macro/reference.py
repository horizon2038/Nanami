"""Build a minimal Linux initrd with the AHCI drivers matching the syscall control."""
from pathlib import Path
import argparse
import hashlib
import json
import shutil
import stat
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
RELEASE = '7.0.0-48'
KERNEL = 'f913bd9c704ac8a5fc7f06603d8edc5f93714e9ebadade2a846c4cb0beb410a3'
PACKAGES = {'image': '2dbea377706d1344c0bd9e98d094356e9698311bdc4d7b0aa457b42417e7d109',
            'modules': '0f87d62c2a7204e4e27e7b7f7a3915d39b920fc1fac145fc315564b2d3a0f39b'}
MODULES = {'ahci': '3328d826beaf46177ef1f34d5ae5c56de18b1acd273e58b6ba64b33c8bde56c4',
           'libahci': '8636f2d0024eec1e3736f66af716b2e8e2ed8dd65b63492dba74115120d0f384'}
CC = ['gcc','-static','-O2','-no-pie','-s','-Wall','-Wextra','-Werror']


def sha(p):
    with Path(p).open('rb') as f:
        return hashlib.file_digest(f, 'sha256').hexdigest()


def check(p, digest):
    if sha(p) != digest:
        raise ValueError(f'Unexpected SHA-256 for {p}')


def extract(kind, tmp):
    name = f'linux-{kind}-{RELEASE}-generic={RELEASE}.48'
    subprocess.run(['apt-get','download',name], cwd=tmp, check=True)
    [deb] = tmp.glob(f'linux-{kind}-*.deb')
    check(deb, PACKAGES[kind])
    subprocess.run(['dpkg-deb','-x',deb,tmp], check=True)


def cpio(files):
    """Write newc without requiring mknod or mounting an image on the host."""
    data = bytearray()
    def add(name, mode, body=b'', major=0, minor=0):
        path = name.encode() + b'\0'
        fields = (len(data)+1,mode,0,0,1,0,len(body),0,0,major,minor,len(path),0)
        data.extend(('070701' + ''.join(f'{v:08x}' for v in fields)).encode() + path)
        data.extend(bytes(-len(data) % 4))
        data.extend(body)
        data.extend(bytes(-len(data) % 4))
    for d in ('disk','dev'):
        add(d, stat.S_IFDIR | 0o755)
    add('dev/console', stat.S_IFCHR | 0o600, major=5, minor=1)
    for name,path in files.items():
        add(name, stat.S_IFREG | 0o755, path.read_bytes())
    add('TRAILER!!!', 0)
    data.extend(bytes(-len(data)%512))
    return data


def prepare(out, kernel=None, modules=None):
    out.mkdir(exist_ok=True, parents=True)
    with tempfile.TemporaryDirectory(dir=out) as work:
        tmp = Path(work)
        if kernel is None:
            extract('image', tmp)
            kernel = tmp/f'boot/vmlinuz-{RELEASE}-generic'
        check(kernel,KERNEL)
        if kernel != out/'vmlinuz':
            shutil.copyfile(kernel, out/'vmlinuz')
        if modules is None:
            extract('modules',tmp)
            modules = tmp
        subprocess.run([*CC,HERE/'linux-init.c','-o',tmp/'init'],check=True)
        entries = {'init':tmp/'init'}
        for name,digest in MODULES.items():
            module = f'{name}.ko.zst'
            path = modules/f'usr/lib/modules/{RELEASE}-generic/kernel/drivers/ata'/module
            check(path,digest)
            entries[module] = path
        (out/'initrd').write_bytes(cpio(entries))
        result = dict(kernel=KERNEL,initrd=sha(out/'initrd'),modules=MODULES,
                      compiler=CC,source=sha(HERE/'linux-init.c'))
        (out/'linux.json').write_text(json.dumps(result, indent=2)+'\n')


if __name__ == '__main__':
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('output',type=Path)
    p.add_argument('--kernel',type=Path)
    p.add_argument('--modules',type=Path)
    args = p.parse_args()
    prepare(args.output,args.kernel,args.modules)
