/* Check a blocked read's open-description lifetime across CLONE_FILES dup2. */
struct timespec { long seconds, nanoseconds; };
static long sc(long number, long a, long b, long c, long d, long e, long f) {
    register long r10 __asm__("r10") = d;
    register long r8 __asm__("r8") = e;
    register long r9 __asm__("r9") = f;
    long result;
    __asm__ volatile("syscall" : "=a"(result) : "a"(number), "D"(a), "S"(b), "d"(c),
        "r"(r10), "r"(r8), "r"(r9) : "rcx", "r11", "memory");
    return result;
}
#define S(n,a,b,c) sc(n,(long)(a),(long)(b),(long)(c),0,0,0)
#define CHECK(value) do { if (!(value)) { return __LINE__; } } while (0)
static long parent_pid;
static int cancel_read;
static volatile int signal_seen;
static void on_signal(int signal) { signal_seen = signal; }
extern void signal_return(void);
static int await_parent_state(char state) {
    char path[64] = "/proc/", digits[24];
    unsigned count = 0, used = 6;
    unsigned long pid = (unsigned long)parent_pid;
    do { digits[count++] = '0' + pid % 10; pid /= 10; } while (pid != 0);
    while (count != 0) { path[used++] = digits[--count]; }
    static const char suffix[] = "/stat";
    for (unsigned index = 0; index < sizeof(suffix); ++index) { path[used++] = suffix[index]; }
    for (unsigned attempt = 0; attempt < 100; ++attempt) {
        long fd = S(2, path, 0, 0);
        if (fd < 0) { return 0; }
        char text[256];
        long length = S(0, fd, text, sizeof(text));
        if (S(3, fd, 0, 0) != 0 || length < 4) { return 0; }
        for (long index = length - 3; index >= 0; --index) {
            if (text[index] == ')') {
                if (text[index + 1] == ' ' && text[index + 2] == state) {
                    if (state == 'S') {
                        static const char proof[] = "BLOCKED-FD-REUSE-PARENT-SLEEPING\n";
                        S(1, 1, proof, sizeof(proof) - 1);
                    } else {
                        static const char proof[] = "BLOCKED-FD-REUSE-PARENT-STOPPED\n";
                        S(1, 1, proof, sizeof(proof) - 1);
                    }
                    return 1;
                }
                break;
            }
        }
        struct timespec pause = {0, 2000000};
        if (S(35, &pause, 0, 0) != 0) { return 0; }
    }
    return 0;
}
int reuser_child(int old_read, int next_read, int old_write, int next_write) {
    CHECK(await_parent_state('S'));
    if (cancel_read) {
        CHECK(S(3, old_read, 0, 0) == 0);
        if (cancel_read == 1) {
            CHECK(S(62, parent_pid, 10, 0) == 0);
        } else {
            CHECK(S(62, parent_pid, 19, 0) == 0);
            CHECK(await_parent_state('T'));
            CHECK(sc(44, old_write, (long)"O", 1, 0x4000, 0, 0) == 1);
            CHECK(S(62, parent_pid, 18, 0) == 0);
        }
        return 0;
    }
    CHECK(S(33, next_read, old_read, 0) == old_read);
    long old_result = sc(44, old_write, (long)"O", 1, 0x4000, 0, 0);
    CHECK(S(1, next_write, "N", 1) == 1);
    CHECK(old_result == 1);
    return 0;
}
extern long clone_reuser(void *, int, int, int, int);
static long run_case(void) {
    static unsigned char stack[65536] __attribute__((aligned(16)));
    int old[2], next[2];
    CHECK(S(37, 15, 0, 0) == 0);
    parent_pid = S(39, 0, 0, 0);
    CHECK(parent_pid > 0);
    CHECK(sc(53, 1, 1, 0, (long)old, 0, 0) == 0);
    CHECK(sc(53, 1, 1, 0, (long)next, 0, 0) == 0);
    long child = clone_reuser(stack + sizeof(stack) - 32, old[0], next[0], old[1], next[1]);
    CHECK(child > 0);
    char byte = 0;
    if (cancel_read == 1) {
        CHECK(S(0, old[0], &byte, 1) == -4 && signal_seen == 10);
    } else {
        CHECK(S(0, old[0], &byte, 1) == 1);
        if (byte != 'O') {
            static const char bad[] = "BLOCKED-FD-REUSE-WRONG-DESCRIPTION\n";
            S(1, 1, bad, sizeof(bad) - 1);
            return 78;
        }
        if (cancel_read == 0) { CHECK(S(0, old[0], &byte, 1) == 1 && byte == 'N'); }
    }
    CHECK(sc(44, old[1], (long)"X", 1, 0x4000, 0, 0) == -32);
    int status = -1;
    CHECK(sc(61, child, (long)&status, 0, 0, 0, 0) == child && status == 0);
    CHECK(S(37, 0, 0, 0) > 0);
    if (!cancel_read) { CHECK(S(3, old[0], 0, 0) == 0); }
    CHECK(S(3, old[1], 0, 0) == 0);
    CHECK(S(3, next[0], 0, 0) == 0);
    CHECK(S(3, next[1], 0, 0) == 0);
    return 0;
}
long test_main(void) {
    struct { void (*handler)(int); unsigned long flags; void (*restorer)(void); unsigned long mask; }
        action = {on_signal, 0x04000000, signal_return, 0};
    CHECK(sc(13, 10, (long)&action, 0, 8, 0, 0) == 0);
    for (cancel_read = 0; cancel_read < 3; ++cancel_read) {
        long result = run_case();
        if (result != 0) { return result; }
    }
    static const char done[] = "BLOCKED-FD-REUSE-PASS\n";
    S(1, 1, done, sizeof(done) - 1);
    return 0;
}
__asm__(".global signal_return\nsignal_return:\nmov $15,%eax\nsyscall\nud2\n");
__asm__(".global _start\n_start:\nxor %ebp,%ebp\nand $-16,%rsp\ncall test_main\n"
    "mov %rax,%rdi\nmov $60,%eax\nsyscall\nud2\n");
__asm__(".global clone_reuser\nclone_reuser:\n"
    "mov %esi,0(%rdi)\nmov %edx,8(%rdi)\nmov %ecx,16(%rdi)\nmov %r8d,24(%rdi)\n"
    "mov %rdi,%rsi\nmov $0x511,%edi\nxor %edx,%edx\nxor %r10d,%r10d\nxor %r8d,%r8d\n"
    "mov $56,%eax\nsyscall\ntest %rax,%rax\njnz 1f\n"
    "mov 0(%rsp),%edi\nmov 8(%rsp),%esi\nmov 16(%rsp),%edx\nmov 24(%rsp),%ecx\n"
    "call reuser_child\nmov %eax,%edi\nmov $60,%eax\nsyscall\nud2\n1:\nret\n");

