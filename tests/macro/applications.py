"""Additional application plans with independent output checks."""
import shlex


def applications(Case, pipeline, digest, data):
    n = len(data)
    def cmd(line):
        return pipeline(line),''
    def checksum(line):
        return pipeline(line+' | sha256sum'),digest(data)
    def checked(path):
        return ['/usr/bin/sha256sum',path],digest(data,path)
    # Fixed, public inputs for a bulk cipher throughput measurement.
    aes = ['/usr/bin/openssl','enc','-aes-256-ctr','-nosalt','-K','01'*32,'-iv','02'*16]
    encrypt = aes+['-in','/opt/records','-out','cipher']
    decrypt = aes+['-d','-in','cipher','-out','clear']
    ff = ['/usr/bin/ffmpeg','-v','error','-nostdin','-y','-threads','1','-filter_threads','1']
    encode = ff+['-f','rawvideo','-pixel_format','gray','-video_size','256x256',
                 '-i','/opt/records','-c:v','ffv1','-threads','1','frames.mkv']
    decode = ff+['-i','frames.mkv','-f','rawvideo','-pix_fmt','gray','-threads','1','frames.raw']
    # One deterministic directory. Sort paths before hashing the concatenation.
    files = (cmd('rm -rf tree && mkdir tree && split -d -a 3 -b 16384 /opt/records tree/f'),)
    names = ''.join(f'tree/f{i:03d}\n' for i in range(256)).encode()
    def tree_ok(directory):
        return (checksum(f'find {directory} -type f -print0 | sort -z | xargs -0 cat'),
                (pipeline(f'find {directory} -type f | wc -l'),'256\n'))
    archive = ['/usr/bin/tar','--sort=name','-cf','tree.tar','tree']
    # Eight translation units for both serial and parallel builds.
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
    programs = {
        'openssl-encrypt': Case('cpu','openssl',encrypt,n,'bytes',
                                verify=((decrypt,''),checked('clear'))),
        'openssl-decrypt': Case('cpu','openssl',decrypt,n,'bytes',
                                prepare=((encrypt,''),),verify=(checked('clear'),)),
        'ffmpeg-encode': Case('cpu','ffmpeg',encode,64,'frames',
                               verify=((decode,''),checked('frames.raw'))),
        'tar-create': Case('storage','tar',archive,n,'bytes',prepare=files,
                           verify=(checksum('tar -xOf tree.tar'),)),
        'tar-extract': Case('storage','tar',['/usr/bin/tar','-xf','tree.tar'],n,'bytes',
                            prepare=(*files,(archive,''),cmd('rm -rf tree')),verify=tree_ok('tree')),
        'find': Case('metadata','findutils',pipeline('find tree -type f | sort | sha256sum'),
                     256,'files',digest(names),prepare=files),
        'copy-tree': Case('metadata','coreutils',['/usr/bin/cp','-R','--reflink=never','tree','clone'],
                          256,'files',prepare=(*files,cmd('rm -rf clone')),verify=tree_ok('clone')),
        'remove-tree': Case('metadata','coreutils',['/usr/bin/rm','-r','tree'],256,'files',
                            prepare=files,verify=(cmd('test ! -e tree'),)),
    }
    for jobs in (1,4):
        programs[f'build-j{jobs}'] = Case('process','make',['/usr/bin/make','-s','-C','project',f'-j{jobs}'],
                                         9,'translation_units',prepare=clean_build,
                                         verify=((['/tmp/project/result'],'28\n'),),threads=jobs)
    return programs
