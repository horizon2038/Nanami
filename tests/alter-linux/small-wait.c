/* Real Linux traps: small/full poll snapshot boundaries and unrelated wakeups. */
typedef unsigned long word;
struct timespec { long sec, nsec; };
struct pollfd { int fd; short events, revents; };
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
static int run(void) {
    static const int sizes[] = {1, 8, 9, 32, 64};
    for (int mode = 0; mode < 2; ++mode) {
        for (word k = 0; k < sizeof(sizes) / sizeof(sizes[0]); ++k) {
            int pipes[2], noise[2];
            CHECK(s3(22,pipes,0,0) == 0 && s3(22,noise,0,0) == 0);
            struct pollfd fds[64];
            int count = sizes[k];
            for (int i = 0; i < count; ++i) {
                fds[i] = (struct pollfd){pipes[0], 1, -1};
            }
            long child = s3(57,0,0,0);
            CHECK(child >= 0);
            if (child == 0) {
                struct timespec delay = {0, 15000000};
                int bad = 0;
                for (int i = 0; i < 3; ++i) {
                    bad |= s3(35,&delay,0,0) != 0;
                    bad |= s3(1,noise[1],"n",1) != 1;
                }
                bad |= s3(1,pipes[1],"x",1) != 1;
                s3(60,bad,0,0);
                __builtin_unreachable();
            }
            if (mode == 0) {
                CHECK(s3(7,fds,count,2000) == count);
            } else {
                struct timespec timeout = {2, 0};
                CHECK(sc(271,(long)fds,count,(long)&timeout,0,0,0) == count);
                CHECK(timeout.sec < 2);
            }
            for (int i = 0; i < count; ++i) {
                CHECK(fds[i].fd == pipes[0] && fds[i].events == 1 && fds[i].revents == 1);
            }
            char byte;
            CHECK(s3(0,pipes[0],&byte,1) == 1 && byte == 'x');
            int status = -1;
            CHECK(sc(61,child,(long)&status,0,0,0,0) == child && status == 0);
            CHECK(s3(3,pipes[1],0,0) == 0);
            CHECK(s3(7,fds,count,0) == count);
            for (int i = 0; i < count; ++i) {
                CHECK(fds[i].revents == 16);
            }
            CHECK(s3(3,pipes[0],0,0) == 0);
            CHECK(s3(3,noise[0],0,0) == 0 && s3(3,noise[1],0,0) == 0);
        }
    }
    CHECK(s3(7,0,0,5) == 0);
    s3(1,1,"SMALL-WAIT-PASS\n",16);
    return 0;
}
long test_main(void) { return run(); }
__asm__(".global _start\n_start:\nxor %ebp,%ebp\nand $-16,%rsp\ncall test_main\nmov %rax,%rdi\nmov $60,%eax\nsyscall\nud2\n");
