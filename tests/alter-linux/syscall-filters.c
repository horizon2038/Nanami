/* Freestanding x86-64 Linux guest. Install as /usr/local/bin/syscall-filters. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
extern void signal_restorer(void);
extern long thread_start(word, word, word, word, word, int (*)(void));
#define CALL(n,a,b,c,d) linux_call((n),(word)(a),(word)(b),(word)(c),(word)(d),0,0)

struct instruction { unsigned short op; unsigned char yes, no; unsigned value; };
struct program { unsigned short length; struct instruction *code; };
struct action { word handler, flags, restorer, mask; };
struct info { int signal, error, code, pad; word address; unsigned number, arch; };
struct context { word flags, link, stack[3], gregs[32], mask; };
static volatile int trapped;
static _Atomic unsigned tid, release, checked;
static word tls[2], timeout[] = { 5, 0 };

static int worker(void) {
    while (!release) {
        long rc = CALL(202,&release,128,0,timeout);
        if (rc != 0 && rc != -11) return 20;
    }
    if (CALL(39,0,0,0,0) == -13 && CALL(157,21,0,0,0) == 2
        && CALL(157,39,0,0,0) == 1) checked = 1;
    return 0;
}

static void trap(int signal, struct info *info, struct context *context) {
    if (signal == 31 && info->signal == 31 && info->code == 1 && info->error == 17
        && info->number == 102 && info->arch == 0xc000003e
        && info->address == context->gregs[16]) {
        trapped++;
        context->gregs[13] = 4321;
    }
}

int test_main(void) {
    const word mode = CALL(157,21,0,0,0);
    if (mode == 2) {
        /* Re-entry after fork/exec. */
        return CALL(39,0,0,0,0) == -13 && CALL(157,39,0,0,0) == 1 ? 0 : 1;
    }
    if (mode != 0) return 2;
    struct instruction deny[] = {
        { 0x20,0,0,0 }, { 0x15,0,1,39 }, { 6,0,0,0x0005000d }, { 6,0,0,0x7fff0000 }
    };
    struct program program = { 4, deny };
    if (CALL(317,1,0,&program,0) != -13) return 3;
    /* A preexisting thread must acquire both the filter and no_new_privs. */
    long stack = linux_call(9,0,65536,3,0x22,(word)-1,0);
    if (stack < 0 || thread_start(0x13d0f00,stack+65536,(word)&tid,(word)&tid,
                                  (word)tls,worker) < 0) return 16;
    if (CALL(157,38,1,0,0)) return 4;
    unsigned action = 0x50000;
    if (CALL(317,2,0,&action,0)) return 5;
    deny[0].value = 64;
    if (CALL(317,1,0,&program,0) != -22 || CALL(157,21,0,0,0)) return 6;
    deny[0].value = 0;
    if (CALL(317,1,1,&program,0) || CALL(157,21,0,0,0) != 2) return 7;
    release = 1;
    CALL(202,&release,129,1,0);
    for (;;) {
        unsigned observed = tid;
        if (!observed) break;
        long rc = CALL(202,&tid,128,observed,timeout);
        if (rc != 0 && rc != -11) return 17;
    }
    if (!checked || CALL(11,stack,65536,0,0)) return 18;
    deny[2].value = 0x7fff0000; /* The installed program owns its copy. */
    for (int i = 0; i < 64; i++) {
        if (CALL(186,0,0,0,0) <= 0 || CALL(39,0,0,0,0) != -13) return 8;
    }
    struct action sa = { (word)trap, 4 | 0x04000000, (word)signal_restorer, 0 };
    if (CALL(13,31,&sa,0,8)) return 9;
    deny[1].value = 102;
    deny[2].value = 0x00030011;
    if (CALL(157,22,2,&program,0)) return 10;
    if (CALL(102,0,0,0,0) != 4321 || trapped != 1) return 11;
    if (CALL(39,0,0,0,0) != -13) return 12;
    long child = CALL(57,0,0,0,0);
    if (child == 0) {
        const char *argv[] = { "/usr/local/bin/syscall-filters", 0 };
        const char *env[] = { 0 };
        if (CALL(39,0,0,0,0) != -13) return 13;
        CALL(59,argv[0],argv,env,0);
        return 14;
    }
    int status = -1;
    if (child < 0 || CALL(61,child,&status,0,0) != child || status) return 15;
    static const char pass[] = "SYSCALL-FILTERS-PASS\n";
    CALL(1,1,pass,sizeof(pass)-1,0);
    return 0;
}
