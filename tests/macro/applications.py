"""Additional application plans with independent output checks."""
import hashlib
import shlex
from project_input import mixed_cases


def applications(Case, pipeline, digest, data):
    n = len(data)
    def cmd(line):
        return pipeline(line),''
    def checksum(line):
        return pipeline(line+' | sha256sum'),digest(data)
    def checked(path):
        return ['/usr/bin/sha256sum',path],digest(data,path)
    # Fixed, public inputs for a bulk cipher throughput measurement. Check
    # ciphertext as well as the round trip so two skipped transforms fail.
    aes = ['/usr/bin/openssl','enc','-aes-256-ctr','-nosalt','-K','01'*32,'-iv','02'*16]
    encrypt = aes+['-in','/opt/records','-out','cipher']
    decrypt = aes+['-d','-in','cipher','-out','clear']
    ciphertext = (['/usr/bin/sha256sum','cipher'],
                  '302aed9b9a3aedd82db0a8712544bfa7f976e156d126033c9853b30037f1cd29  cipher\n')
    clean_cipher = (['/usr/bin/rm','-f','cipher','clear'],'')
    ff = ['/usr/bin/ffmpeg','-v','error','-nostdin','-y','-threads','1','-filter_threads','1']
    encode = ff+['-f','rawvideo','-pixel_format','gray','-video_size','256x256',
                 '-i','/opt/records','-c:v','ffv1','-threads','1','frames.mkv']
    decode = ff+['-i','frames.mkv','-f','rawvideo','-pix_fmt','gray','-threads','1','frames.raw']
    # One deterministic directory. Sort paths before hashing the concatenation.
    files = (cmd('rm -rf tree && mkdir tree && split -d -a 3 -b 16384 /opt/records tree/f'),)
    names = ''.join(f'tree/f{i:03d}\n' for i in range(256)).encode()
    def tree_ok(directory):
        entries = ''.join(f'f 16384 f{i:03d}\n' for i in range(256)).encode()
        listing = f"find {directory} -mindepth 1 -printf '%y %s %P\\n' | sort | sha256sum"
        return ((pipeline(listing),digest(entries)),
                checksum(f'find {directory} -type f -print0 | sort -z | xargs -0 cat'))
    archive = ['/usr/bin/tar','--sort=name','-cf','tree.tar','tree']
    clean_archive = (['/usr/bin/rm','-f','tree.tar'],'')
    # Keep type, byte length and path from GNU tar's C-locale listing.
    # The owner, permissions and timestamps can differ between filesystems.
    listing = (r"tar --numeric-owner -tvf tree.tar | "
               r"sed -E 's/^(.)[^ ]* +[^ ]+ +([0-9]+) [^ ]+ [^ ]+ /\1 \2 /' | sha256sum")
    members = b'd 0 tree/\n'+b''.join(b'- 16384 '+name for name in names.splitlines(True))
    archive_ok = ((pipeline(listing),digest(members)),checksum('tar -xOf tree.tar'))
    # Eight objects plus main.c compiled in the link command.
    makefile = ('all: main.c '+ ' '.join(f'f{i}.o' for i in range(8)) +
                '\n\tgcc -O2 -o result $^\n')
    source = ('#include <stdio.h>\n'+''.join(f'unsigned f{i}(void);\n' for i in range(8))+
              'int main(void) { printf("%u\\n", '+'+'.join(f'f{i}()' for i in range(8))+
              '); return 0; }\n')
    def emit(path,text):
        return "printf '%b' "+shlex.quote(text.replace('\\','\\\\').replace('\n','\\n').replace('\t','\\t'))+' >'+path
    setup = 'rm -rf project; mkdir project; cd project; '+emit('Makefile',makefile)+'; '+emit('main.c',source)
    setup += '; for i in {0..7}; do echo "unsigned f$i(void) { return $i; }" >f$i.c; done'
    clean_build = (cmd(setup),)
    # Check the order of all fixed-width keys as well as total input bytes.
    lines = data.splitlines()
    weighted = sum(i * int(line[:5]) for i, line in enumerate(lines, 1))
    scan = (r'$bytes += length($_); $sum += ++$n * substr($_,0,5); '
            r'END { print "$n $bytes $sum\n" }')
    programs = {
        'perl-scan': Case('mixed','perl-base',['/usr/bin/perl','-ne',scan,'/opt/records'],
                          n,'bytes',f'{len(lines)} {n} {weighted}\n'),
        'fifo-transfer': Case('process','bash',
            pipeline('cat /opt/records > channel & writer=$!; sha256sum < channel; wait "$writer"'),
            n,'bytes',digest(data),
            prepare=(cmd('rm -f channel; mkfifo -m 600 channel; test -p channel; '
                         'exec 3<>channel; exec 4>&3; exec 3>&-; rm channel; '
                         'mkfifo -m 600 channel; test -p channel; exec 5<>channel; '
                         'echo old >&4; echo new >&5; read -r -t 2 new <&5; '
                         'read -r -t 2 old <&4; test "$new/$old" = new/old; exec 4>&-; exec 5>&-'),),
            verify=(cmd('test -p channel; rm channel'),)),
        'openssl-encrypt': Case('cpu','openssl',encrypt,n,'bytes',
                                prepare=(clean_cipher,),verify=(ciphertext,(decrypt,''),checked('clear'))),
        'openssl-decrypt': Case('cpu','openssl',decrypt,n,'bytes',
                                prepare=(clean_cipher,(encrypt,''),ciphertext),verify=(checked('clear'),)),
        'ffmpeg-encode': Case('cpu','ffmpeg',encode,64,'frames',
                               prepare=((['/usr/bin/rm','-f','frames.mkv','frames.raw'],''),),
                               verify=((decode,''),checked('frames.raw'))),
        'tar-create': Case('storage','tar',archive,n,'bytes',prepare=(clean_archive,*files),
                           verify=archive_ok),
        'tar-extract': Case('storage','tar',['/usr/bin/tar','-xf','tree.tar'],n,'bytes',
                            prepare=(clean_archive,*files,(archive,''),*archive_ok,cmd('rm -rf tree')),
                            verify=tree_ok('tree')),
        'find': Case('metadata','findutils',pipeline('find tree -type f | sort | sha256sum'),
                     256,'files',digest(names),prepare=files),
        'copy-tree': Case('metadata','coreutils',['/usr/bin/cp','-R','--reflink=never','tree','clone'],
                          256,'files',prepare=(*files,cmd('rm -rf clone')),verify=tree_ok('clone')),
        'remove-tree': Case('metadata','coreutils',['/usr/bin/rm','-r','tree'],256,'files',
                            prepare=files,verify=(cmd('test ! -e tree'),)),
    }
    # GNU Make 4.4 defaults to a named FIFO for its parallel jobserver.
    # Check type and round trip outside the timed region. A regular file
    # can otherwise produce correct object files while spinning on EOF.
    fifo = (pipeline('cd project; mkfifo -m 600 jobs; test -p jobs; '
                     'exec 3<>jobs; echo token >&3; read -r -t 2 token <&3; '
                     'test "$token" = token; exec 3>&-; rm jobs; echo fifo-ok'), 'fifo-ok\n')
    for jobs,style in [(1,''),(4,''),(4,'pipe')]:
        options = ['--jobserver-style='+style] if style else []
        name = f'build-j{jobs}' + ('-'+style if style else '')
        steps = (*clean_build,fifo) if jobs>1 and not style else clean_build
        programs[name] = Case('process','make',['/usr/bin/make','-s','-C','project',f'-j{jobs}',*options],
                              9,'translation_units',prepare=steps,
                              verify=((['/tmp/project/result'],'28\n'),),threads=jobs)
    programs.update(mixed_cases(Case,pipeline,digest,makefile,source))
    return programs


def repository_cases(Case,pipeline,digest,data):
    def setup(line):
        return pipeline(line),''
    init = setup('rm -rf repo cloned; git init -q -b first repo; cd repo; '
                 'git config user.email bench@example.invalid; git config user.name Bench; '
                 'export GIT_AUTHOR_DATE=2020-01-01T00:00:00Z GIT_COMMITTER_DATE=2020-01-01T00:00:00Z; '
                 'mkdir payload; split -d -a 3 -b 16384 /opt/records payload/f; git add payload; '
                 'git commit -qm first; git checkout -qb second; git rm -qr payload; '
                 'git commit -qm second; git checkout -q first')
    def verify(path):
        return ((pipeline(f'cat {path}/payload/f* | sha256sum'),digest(data)),
                setup(f'test "$(git -C {path} rev-parse HEAD)" = "$(git -C repo rev-parse first)"'))
    control = ('Package: macro-records\\nVersion: 1.0\\nArchitecture: all\\n'
               'Maintainer: Bench <bench@example.invalid>\\nDescription: Debian benchmark input\\n')
    package = setup("rm -rf unpacked pkg records.deb; mkdir -p pkg/DEBIAN pkg/opt; "
                    f"printf '{control}' > pkg/DEBIAN/control; "
                    'cp /opt/records pkg/opt/from-package; '
                    'SOURCE_DATE_EPOCH=1577836800 dpkg-deb --root-owner-group -Zgzip -z1 --build pkg records.deb >/dev/null')
    # Unlike the repository fixtures, a single blob needs no Git preparation.
    # Run this workload alone to observe the first Git invocation in the guest.
    blob = hashlib.sha1(f'blob {len(data)}\0'.encode() + data, usedforsecurity=False)
    return {
        'git-hash-object': Case('mixed','git',['/usr/bin/git','hash-object','--no-filters','/opt/records'],
                                len(data),'bytes',blob.hexdigest()+'\n'),
        'git-status': Case('metadata','git',['/usr/bin/git','-C','repo','status','--porcelain=v1'],
                           256,'files',prepare=(init,),verify=verify('repo')),
        'git-checkout': Case('metadata','git',['/usr/bin/git','-C','repo','checkout','-q','first'],256,'files',
                             prepare=(init,setup('git -C repo checkout -q second')),verify=verify('repo')),
        'git-clone': Case('mixed','git',['/usr/bin/git','clone','-q','--no-hardlinks','repo','cloned'],
                          256,'files',prepare=(init,),verify=verify('cloned')),
        'dpkg-extract': Case('metadata','dpkg',['/usr/bin/dpkg-deb','-x','records.deb','unpacked'],
                             len(data),'bytes',prepare=(package,),
                             verify=((['/usr/bin/sha256sum','unpacked/opt/from-package'],
                                      digest(data,'unpacked/opt/from-package')),)),
    }


def http_case(Case,pipeline,digest,data):
    # Restrict the server and the client to loopback inside each disposable VM.
    conf = ('pid /tmp/macro-nginx.pid; error_log /tmp/macro-nginx.log warn; '
            'worker_processes 1; events { worker_connections 128; } '
            'http { access_log off; server { listen 127.0.0.1:8180; root /opt; } }')
    url = 'http://127.0.0.1:8180/records'
    args = ['/usr/bin/curl','--noproxy','*','--fail','--silent','--show-error','--max-time','30',
            '--output','download','--write-out','%{http_code} %{size_download}',url]
    # Keep launch and readiness in separate samples even if the worker
    # never responds. Retry refusal while it starts, not a connected stall.
    start = f"rm -f download macro-nginx.log; printf '%s' '{conf}' > nginx.conf; nginx -c /tmp/nginx.conf"
    ready = ('for i in {1..50}; do '
             f'if curl -sSfI --noproxy "*" --max-time 2 {url} >/dev/null 2>http-check.log; then exit 0; '
             'else status=$?; fi; '
             'if test "$status" != 7; then break; fi; sleep 0.05; done; '
             'cat http-check.log >&2; tail -n 12 macro-nginx.log >&2; exit "$status"')
    finish = ('read -r pid < macro-nginx.pid; [[ $pid =~ ^[0-9]+$ && $pid -gt 1 ]]; kill -QUIT "$pid"; '
              'for i in {1..50}; do test ! -e macro-nginx.pid && exit 0; sleep 0.05; done; exit 1')
    return Case('network','curl',args,len(data),'bytes',f'200 {len(data)}',
                prepare=((pipeline(start),''),(pipeline(ready),'')),
                verify=((['/usr/bin/sha256sum','download'],digest(data,'download')),(pipeline(finish),'')))
