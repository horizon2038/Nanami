/* x86-64, freestanding. Run as root on a disposable writable ext2 rootfs. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
#define CALL(n,a,b,c,d,e) linux_call((n),(word)(a),(word)(b),(word)(c),(word)(d),(word)(e),0)
static int owner(long fd, unsigned uid, unsigned gid, unsigned mode) {
    unsigned stat[36] __attribute__((aligned(8)));
    if (CALL(5,fd,stat,0,0,0)) return 0;
    return stat[7] == uid && stat[8] == gid && (stat[6] & 07777) == mode;
}
int test_main(void) {
    const char *path = "/tmp/owner-regression";
    const char *link = "/tmp/owner-regression-link";
    long dir = CALL(2,"/tmp",65536,0,0,0);
    long fd = CALL(2,path,0302,0600,0,0);
    long other = CALL(2,path,0,0,0,0);
    if (dir < 0 || fd < 0 || other < 0) return 1;
    if (CALL(91,fd,06750,0,0,0) || CALL(92,path,70001,80002,0,0)) return 2;
    if (!owner(other,70001,80002,0750)) return 3;
    if (CALL(93,other,-1,5000,0,0) || !owner(fd,70001,5000,0750)) return 4;
    if (CALL(260,dir,"owner-regression",2000,-1,0) || !owner(other,2000,5000,0750)) return 5;
    if (CALL(260,fd,"",3000,4000,0x1000) || !owner(fd,3000,4000,0750)) return 6;
    if (CALL(260,dir,"owner-regression",1,1,8) != -22 || CALL(93,-1,0,0,0,0) != -9) return 7;
    if (CALL(88,"owner-regression",link,0,0,0) || CALL(94,link,123,456,0,0)) return 8;
    unsigned statx[64] __attribute__((aligned(8)));
    if (CALL(332,dir,link,0x100,0x7ff,statx) || statx[5] != 123 || statx[6] != 456) return 9;
    if (!owner(fd,3000,4000,0750) || CALL(92,link,1000,-1,0,0)) return 10;
    if (CALL(74,fd,0,0,0,0) || CALL(3,other,0,0,0,0) || CALL(3,fd,0,0,0,0)) return 11;
    fd = CALL(2,path,0,0,0,0);
    if (fd < 0 || !owner(fd,1000,4000,0750)) return 12;
    if (CALL(87,link,0,0,0,0) || CALL(87,path,0,0,0,0)) return 13;
    long replacement = CALL(2,path,0302,0600,0,0);
    if (replacement < 0 || CALL(93,fd,9000,9001,0,0)) return 14;
    if (!owner(fd,9000,9001,0750) || !owner(replacement,0,0,0600)) return 15;
    if (CALL(87,path,0,0,0,0)) return 16;
    static const char pass[] = "FILE-OWNER-PASS\n";
    CALL(1,1,pass,sizeof(pass)-1,0,0);
    return 0;
}
