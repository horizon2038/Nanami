/* Real traps: unrelated UNIX hints, shared FD replacement and nested epoll. */
typedef unsigned long word;
struct timespec { long sec, nsec; };
struct pollfd { int fd; short events, revents; };
struct event { unsigned events; unsigned long data; } __attribute__((packed));
static long sc(long n, long a, long b, long c, long d, long e, long f) {
    register long r10 __asm__("r10") = d;
    register long r8 __asm__("r8") = e;
    register long r9 __asm__("r9") = f;
    long result;
    __asm__ volatile("syscall" : "=a"(result) : "a"(n), "D"(a), "S"(b), "d"(c),
                     "r"(r10), "r"(r8), "r"(r9) : "rcx", "r11", "memory");
    return result;
}
#define s3(n,a,b,c) sc(n,(long)(a),(long)(b),(long)(c),0,0,0)
#define CHECK(x) do { if (!(x)) { return __LINE__; } } while (0)
static int pair(int fds[2]) { return sc(53,1,1,0,(long)fds,0,0) == 0; }
static int delay(void) {
    struct timespec wait = {0, 15000000};
    return s3(35,&wait,0,0) == 0;
}
static int reaped(long child) {
    int status = -1;
    return sc(61,child,(long)&status,0,0,0,0) == child && status == 0;
}
static long await(int mode, struct pollfd *fds, int count) {
    if (mode == 0) { return s3(7,fds,count,2000); }
    struct timespec timeout = {2, 0};
    if (mode == 1) { return sc(271,(long)fds,count,(long)&timeout,0,0,0); }
    word bits = 1UL << fds[0].fd;
    long result = sc(mode == 2 ? 23 : 270,fds[0].fd+1,(long)&bits,0,0,(long)&timeout,0);
    if (result == 1 && bits != (1UL << fds[0].fd)) { return -1; }
    return result;
}
static int ordinary(void) {
    static const int sizes[] = {1, 8, 32, 64};
    for (int mode = 0; mode < 4; ++mode) {
        for (word k = 0; k < sizeof(sizes)/sizeof(sizes[0]); ++k) {
            int target[2], noise[2];
            CHECK(pair(target) && pair(noise));
            long child = s3(57,0,0,0);
            CHECK(child >= 0);
            if (child == 0) {
                for (int i = 0; i < 3; ++i) {
                    CHECK(delay() && s3(1,noise[1],"n",1) == 1);
                }
                CHECK(s3(1,target[1],"t",1) == 1);
                s3(60,0,0,0);
                __builtin_unreachable();
            }
            struct pollfd fds[64];
            for (int i = 0; i < sizes[k]; ++i) { fds[i] = (struct pollfd){target[0],1,-1}; }
            CHECK(await(mode,fds,sizes[k]) == (mode < 2 ? sizes[k] : 1));
            if (mode < 2) {
                for (int i = 0; i < sizes[k]; ++i) { CHECK(fds[i].revents == 1); }
            }
            char bytes[3];
            CHECK(s3(0,target[0],bytes,1) == 1 && bytes[0] == 't');
            CHECK(s3(0,noise[0],bytes,3) == 3);
            CHECK(bytes[0] == 'n' && bytes[1] == 'n' && bytes[2] == 'n');
            CHECK(reaped(child));
            CHECK(s3(3,target[0],0,0) == 0 && s3(3,target[1],0,0) == 0);
            CHECK(s3(3,noise[0],0,0) == 0 && s3(3,noise[1],0,0) == 0);
        }
    }
    return 0;
}
/* Use an ordinary shared-VM/FD clone and a separate, ABI-aligned child stack. */
int replacement_child(int target, int next_read, int next_write) {
    CHECK(delay());
    CHECK(s3(33,next_read,target,0) == target);
    CHECK(s3(1,next_write,"r",1) == 1);
    return 0;
}
extern long clone_replacer(void *, int, int, int);
static int replacement(void) {
    static unsigned char child_stack[65536] __attribute__((aligned(16)));
    int target[2], next[2];
    CHECK(pair(target) && pair(next));
    long child = clone_replacer(child_stack + sizeof(child_stack) - 32,target[0],next[0],next[1]);
    CHECK(child > 0);
    struct pollfd wait = {target[0],1,-1};
    CHECK(await(0,&wait,1) == 1 && wait.revents == 1);
    char byte;
    CHECK(s3(0,target[0],&byte,1) == 1 && byte == 'r');
    CHECK(reaped(child));
    CHECK(s3(3,target[0],0,0) == 0 && s3(3,target[1],0,0) == 0);
    CHECK(s3(3,next[0],0,0) == 0 && s3(3,next[1],0,0) == 0);
    return 0;
}
static int nested(void) {
    int target[2], added[2];
    CHECK(pair(target) && pair(added));
    long ep = s3(291,0,0,0);
    CHECK(ep >= 0);
    struct event event = {1,17};
    CHECK(sc(233,ep,1,target[0],(long)&event,0,0) == 0);
    long child = s3(57,0,0,0);
    CHECK(child >= 0);
    if (child == 0) {
        CHECK(delay() && s3(1,added[1],"e",1) == 1);
        event.data = 60;
        CHECK(sc(233,ep,1,added[0],(long)&event,0,0) == 0);
        s3(60,0,0,0);
        __builtin_unreachable();
    }
    struct pollfd waits[2] = {{(int)ep,1,-1},{target[0],1,-1}};
    CHECK(await(0,waits,2) == 1 && waits[0].revents == 1 && waits[1].revents == 0);
    CHECK(sc(232,ep,(long)&event,1,0,0,0) == 1 && event.data == 60);
    CHECK(reaped(child));
    CHECK(s3(3,ep,0,0) == 0);
    CHECK(s3(3,target[0],0,0) == 0 && s3(3,target[1],0,0) == 0);
    CHECK(s3(3,added[0],0,0) == 0 && s3(3,added[1],0,0) == 0);
    return 0;
}
long test_main(void) {
    int result = ordinary();
    if (result == 0) { result = replacement(); }
    if (result == 0) { result = nested(); }
    if (result == 0) {
        static const char done[] = "UNIX-WAIT-INTERESTS-PASS\n";
        s3(1,1,done,sizeof(done)-1);
    }
    return result;
}
__asm__(".global _start\n_start:\nxor %ebp,%ebp\nand $-16,%rsp\ncall test_main\nmov %rax,%rdi\nmov $60,%eax\nsyscall\nud2\n");
__asm__(".global clone_replacer\nclone_replacer:\n"
        "mov %esi,0(%rdi)\nmov %edx,8(%rdi)\nmov %ecx,16(%rdi)\n"
        "mov %rdi,%rsi\nmov $0x511,%edi\nxor %edx,%edx\nxor %r10d,%r10d\nxor %r8d,%r8d\n"
        "mov $56,%eax\nsyscall\ntest %rax,%rax\njnz 1f\n"
        "mov 0(%rsp),%edi\nmov 8(%rsp),%esi\nmov 16(%rsp),%edx\n"
        "call replacement_child\nmov %eax,%edi\nmov $60,%eax\nsyscall\nud2\n1:\nret\n");
