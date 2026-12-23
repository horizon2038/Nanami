"""Application commands and independent oracles. The unit of a sample is one command."""
from dataclasses import asdict, dataclass
import hashlib
from images import dataset
from network import URL
from applications import applications, repository_cases, http_case

ENV = dict(PATH='/usr/bin:/bin:/usr/sbin:/sbin', LC_ALL='C', TZ='UTC',
           HOME='/root', USER='root', TMPDIR='/tmp')


@dataclass(frozen=True)
class Case:
    category: str
    package: str
    command: list
    amount: int
    unit: str
    stdout: str = ''
    verify: tuple = ()
    prepare: tuple = ()
    threads: int = 1

    def series(self):
        return [*self.prepare, (self.command,self.stdout), *self.verify]


def digest(data, path='-'):
    return hashlib.sha256(data).hexdigest()+'  '+path+'\n'


def pipeline(command):
    return ['/usr/bin/bash','-e','-o','pipefail','-c',command]


def cases():
    data = dataset()
    n = len(data)
    ordered = b''.join(sorted(data.splitlines(keepends=True)))
    def checked(path, expected=data):
        return (['/usr/bin/sha256sum',path],digest(expected,path))
    xz = ['/usr/bin/xz','-T1','-3','-kf','/opt/records']
    zstd = ['/usr/bin/zstd','-q','--single-thread','-3','-f','/opt/records','-o','/tmp/records.zst']
    clear_zstd = (['/usr/bin/rm','-f','/tmp/records.zst','/tmp/restored'],'')
    count = 64
    shell = (f'i=0; while [ "$i" -lt {count} ]; do /usr/bin/true || exit 1; '
             'i=$((i+1)); done; echo "$i"')
    # A command substitution forks Bash and returns its output over a pipe.
    # Check that the child ran and mutated only its own shell variables.
    records = 128
    substitutions = (
        'parent=$BASHPID; sum=0; '
        f'for ((i=1;i<={records};i++)); do '
        'path=/data/set/$i.csv; '
        'key=$( [[ $BASHPID != "$parent" ]] || exit 1; '
        'path=${path##*/}; printf "%s" "${path%.csv}" ); '
        '[[ $key == "$i" && $path == "/data/set/$i.csv" ]] || exit 1; '
        'sum=$((sum+key)); done; echo "$sum"')
    commands = {
        'xz-compress': Case('cpu','xz-utils',xz,n,'bytes',
                         verify=((pipeline('/usr/bin/xz -T1 -dc /opt/records.xz | /usr/bin/sha256sum'), digest(data)),)),
        'xz-decompress': Case('cpu','xz-utils',['/usr/bin/xz','-T1','-dkf','/tmp/data.xz'],n,'bytes',
                         prepare=((xz,''),(['/usr/bin/cp','/opt/records.xz','/tmp/data.xz'],'')),
                         verify=(checked('/tmp/data'),)),
        'zstd-compress': Case('cpu','zstd',zstd,n,'bytes',
                         prepare=(clear_zstd,),
                         verify=((pipeline('/usr/bin/zstd -qdc /tmp/records.zst | /usr/bin/sha256sum'),digest(data)),)),
        'zstd-decompress': Case('cpu','zstd',['/usr/bin/zstd','-qdf','--single-thread',
                            '/tmp/records.zst','-o','/tmp/restored'],n,'bytes',
                         prepare=(clear_zstd,(zstd,'')),verify=(checked('/tmp/restored'),)),
        'sort': Case('memory','coreutils',['/usr/bin/sort','--parallel=1','-S','32M',
                     '-o','/tmp/sorted','/opt/records'],n,'bytes',verify=(checked('/tmp/sorted',ordered),)),
        'copy': Case('storage','coreutils',['/usr/bin/cp','--reflink=never','--sparse=never',
                    '/opt/records','/tmp/copy'],n,'bytes',verify=(checked('/tmp/copy'),)),
        'write-buffered': Case('storage','coreutils',['/usr/bin/dd','if=/opt/records','of=/tmp/buffered',
                       'bs=64K','status=none'],n,'bytes',verify=(checked('/tmp/buffered'),)),
        'write-sync': Case('storage','coreutils',['/usr/bin/dd','if=/opt/records','of=/tmp/persisted',
                       'bs=64K','conv=fdatasync','status=none'],n,'bytes',verify=(checked('/tmp/persisted'),)),
        # Force every block to change, including on the first timed write.
        # The zero pass and its oracle also belong to the through-sync total.
        'write-sync-changed': Case('storage','coreutils',
                         ['/usr/bin/dd','if=/opt/records','of=/tmp/changed',
                          'bs=64K','conv=fdatasync','status=none'],n,'bytes',
                         prepare=((['/usr/bin/dd','if=/dev/zero','of=/tmp/changed',
                                     'bs=64K','iflag=fullblock',f'count={n // 65536}',
                                     'conv=fdatasync','status=none'],''),
                                  checked('/tmp/changed',bytes(n))),
                         verify=(checked('/tmp/changed'),)),
        'stream-sync': Case('storage','coreutils',['/usr/bin/dd','if=/dev/zero','of=/tmp/stream',
                       'bs=256K','iflag=fullblock','count=96','conv=fdatasync','status=none'],24*1024**2,'bytes',
                       verify=(checked('/tmp/stream',bytes(24*1024**2)),)),
        'read-hash': Case('storage','coreutils',['/usr/bin/sha256sum','/opt/records'],n,'bytes',digest(data,'/opt/records')),
        # Keep the 4 MiB working set constant while increasing work per exec.
        # Verify every digest and count bytes processed across all passes.
        'read-hash-16': Case('storage','coreutils',
            ['/usr/bin/sha256sum']+['/opt/records']*16,16*n,'bytes',digest(data,'/opt/records')*16),
        'shell-exec': Case('process','dash',['/usr/bin/dash','-ec',shell],count,'executions',f'{count}\n'),
        'shell-substitution': Case('process','bash',['/usr/bin/bash','-ec',substitutions],
                                   records,'records',f'{sum(range(1,records+1))}\n'),
        'pipeline': Case('process','bash',pipeline('cat /opt/records | tr a-f A-F | sha256sum'),
                         n,'bytes',digest(data.translate(bytes.maketrans(b'abcdef',b'ABCDEF')))),
        'sqlite-transaction': Case('storage','sqlite3',['/usr/bin/sqlite3','-batch','-bail','/tmp/db',
            'PRAGMA synchronous=FULL; BEGIN; CREATE TABLE v(i INTEGER PRIMARY KEY, x INTEGER); '
            'WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<50000) '
            'INSERT INTO v SELECT i,2*i FROM n; UPDATE v SET x=x+1; COMMIT;'],50000,'rows',
            prepare=((['/usr/bin/rm','-f','/tmp/db','/tmp/db-journal'],''),),
            verify=((['/usr/bin/sqlite3','-batch','-bail','/tmp/db',
                'PRAGMA integrity_check; SELECT count(*),sum(x),min(x),max(x) FROM v;'],
                'ok\n50000|2500100000|3|100001\n'),))
    }
    # Fixed working set and destination lifetime across request sizes.
    # Remove the old output first so a skipped copy cannot pass verification.
    dest = '/tmp/records.dd'
    for kib in (4, 8, 16, 32, 64, 128):
        commands[f'copy-{kib}k'] = Case(
            'storage','coreutils',['/usr/bin/dd','if=/opt/records',f'of={dest}',
                                   f'bs={kib}K','iflag=fullblock','status=none'],
            n,'bytes',prepare=((['/usr/bin/rm','-f',dest],''),),verify=(checked(dest),))
    commands.update(applications(Case,pipeline,digest,data))
    commands.update(repository_cases(Case,pipeline,digest,data))
    commands["http-transfer"] = http_case(Case,pipeline,digest,data)
    commands["http-download"] = Case(
        'network','curl',['/usr/bin/curl','--http1.1','--noproxy','*','--fail','--silent',
                          '--show-error','--max-time','30','--output','/tmp/records.http',
                          '--write-out','%{http_code} %{size_download}',URL],
        n,'bytes',f'200 {n}',prepare=((['/usr/bin/rm','-f','/tmp/records.http'],''),),
        verify=(checked('/tmp/records.http'),))
    return commands


def plan(selection, warmups, iterations):
    lines = []
    events = []
    for name, case in selection.items():
        for i in range(-warmups, iterations):
            for step,(argv,expected) in enumerate(case.series()):
                if any(any(c in a for c in '\n\t\0') for a in argv):
                    raise ValueError('invalid argument')
                line = '\t'.join(argv)
                if len(line.encode()) >= 8190:
                    raise ValueError('command line too long')
                lines.append(line+'\n')
                phase = ('setup' if step<len(case.prepare) else
                         'verify' if step>len(case.prepare) else 'timed')
                events.append(dict(workload=name, iteration=i, warmup=i<0, phase=phase,
                                   argv=argv,expected_stdout=expected))
    return ''.join(lines).encode(), events
