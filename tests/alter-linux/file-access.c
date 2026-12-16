/* x86-64, freestanding. Run as root on a disposable writable ext2 rootfs. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
#define CALL(n,a,b,c,d,e) linux_call((n),(word)(a),(word)(b),(word)(c),(word)(d),(word)(e),0)
int test_main(void) {
    const char *path = "/tmp/access-regression";
    const char *link = "/tmp/access-regression-link";
    long dir = CALL(2,"/tmp",65536,0,0,0);
    long fd = CALL(2,path,0302,0600,0,0);
    if (dir < 0 || fd < 0) return 1;
    if (CALL(21,path,0,0,0,0) || CALL(21,path,6,0,0,0)) return 2;
    if (CALL(21,path,1,0,0,0) != -13 || CALL(269,dir,"access-regression",7,0,0) != -13) return 3;
    if (CALL(21,path,8,0,0,0) != -22 || CALL(439,dir,path,0,8,0) != -22) return 4;
    if (CALL(439,-1,"",0,0x1000,0) != -9 || CALL(439,fd,"",0,0,0) != -2) return 5;
    if (CALL(439,-100,"",1,0x1000,0) || CALL(439,fd,"",1,0x1200,0) != -13) return 6;
    if (CALL(88,"access-regression",link,0,0,0)) return 7;
    if (CALL(21,link,1,0,0,0) != -13 || CALL(439,dir,link,1,0x100,0)) return 8;
    if (CALL(91,fd,0001,0,0,0) || CALL(269,dir,"access-regression",7,0,0)) return 9;
    if (CALL(87,path,0,0,0,0) || CALL(21,link,0,0,0,0) != -2) return 10;
    if (CALL(439,dir,link,0,0x100,0) || CALL(87,link,0,0,0,0)) return 11;
    long replacement = CALL(2,path,0302,0600,0,0);
    if (replacement < 0 || CALL(439,fd,"",1,0x1200,0)) return 12;
    if (CALL(439,replacement,"",1,0x1200,0) != -13 || CALL(87,path,0,0,0,0)) return 13;
    static const char pass[] = "FILE-ACCESS-PASS\n";
    CALL(1,1,pass,sizeof(pass)-1,0,0);
    return 0;
}
