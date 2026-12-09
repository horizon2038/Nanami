/* Freestanding functional fixture, not a throughput or input-latency benchmark.
 * All durations are guest-requested waits, not runtime polling intervals.
 */
typedef unsigned long word;
struct timespec { long seconds, nanos; };
struct spec { struct timespec interval, value; };
struct pollfd { int fd; short events, revents; };
static long child_pid;
static long call6(long number, long a, long b, long c, long d, long e, long f) {
    register long r10 __asm__("r10") = d;
    register long r8 __asm__("r8") = e;
    register long r9 __asm__("r9") = f;
    long result;
    __asm__ volatile("syscall" : "=a"(result)
        : "a"(number), "D"(a), "S"(b), "d"(c), "r"(r10), "r"(r8), "r"(r9)
        : "rcx", "r11", "memory");
    return result;
}
#define sc(n,a,b,c,d) call6((n),(long)(a),(long)(b),(long)(c),(long)(d),0,0)
static long wait_for(long pid, int *status, int options) {
    long result;
    do { result = sc(61, pid, status, options, 0); } while (result == -4);
    return result;
}
static long delay(long nanos) {
    struct timespec requested = {0, nanos}, remaining;
    for (;;) {
        long result = sc(35, &requested, &remaining, 0, 0);
        if (result != -4) { return result; }
        requested = remaining;
    }
}
static long poll_in(int fd, int timeout) {
    struct pollfd poll = {fd, 1, 0};
    long result;
    do { result = sc(7, &poll, 1, timeout, 0); } while (result == -4);
    if (result > 0 && !(poll.revents & 1)) { return -1; }
    return result;
}
static int fail(int line) {
    if (child_pid > 0) {
        int status;
        (void)sc(62, child_pid, 9, 0, 0);
        (void)wait_for(child_pid, &status, 0);
    }
    const char message[] = "MANAGED-DEADLINES-FAIL\n";
    (void)sc(1, 1, message, sizeof(message) - 1, 0);
    return line;
}
#define CHECK(test) do { if (!(test)) { return fail(__LINE__); } } while (0)
long test_main(void) {
    unsigned stopped = 0;
    for (unsigned turn = 0; turn < 32; ++turn) {
        CHECK(sc(37, 5, 0, 0, 0) >= 0); /* Bound even a lost stop/continue wake. */
        int pipe[2];
        CHECK(sc(293, pipe, 0, 0, 0) == 0);
        long pid = sc(57, 0, 0, 0, 0);
        CHECK(pid >= 0);
        if (pid == 0) {
            (void)sc(3, pipe[0], 0, 0, 0);
            char marker = 'R';
            CHECK(sc(1, pipe[1], &marker, 1, 0) == 1);
            CHECK(delay(20000000) == 0);
            marker = 'D';
            CHECK(sc(1, pipe[1], &marker, 1, 0) == 1);
            return 0;
        }
        child_pid = pid;
        CHECK(sc(3, pipe[1], 0, 0, 0) == 0);
        char marker = 0;
        CHECK(sc(0, pipe[0], &marker, 1, 0) == 1 && marker == 'R');
        long sent = sc(62, pid, 19, 0, 0);
        CHECK(sent == 0 || sent == -3);
        int status = -1;
        CHECK(wait_for(pid, &status, 2) == pid);
        if ((status & 255) == 127) {
            CHECK((status >> 8) == 19);
            ++stopped;
            int timer = (int)sc(283, 1, 0x80800, 0, 0);
            CHECK(timer >= 0);
            struct spec spec = {{0, 0}, {0, 1}};
            CHECK(sc(286, timer, 0, &spec, 0) == 0);
            CHECK(poll_in(timer, 2000) == 1);
            word expirations = 0;
            CHECK(sc(0, timer, &expirations, sizeof(expirations), 0) == sizeof(expirations));
            CHECK(expirations > 0);
            CHECK(sc(3, timer, 0, 0, 0) == 0);
            CHECK(delay(40000000) == 0);
            CHECK(poll_in(pipe[0], 0) == 0);
            CHECK(sc(62, pid, 18, 0, 0) == 0);
            CHECK(poll_in(pipe[0], 2000) == 1);
            CHECK(sc(0, pipe[0], &marker, 1, 0) == 1 && marker == 'D');
            CHECK(wait_for(pid, &status, 0) == pid);
        }
        child_pid = 0;
        CHECK(status == 0);
        CHECK(sc(3, pipe[0], 0, 0, 0) == 0);
    }
    CHECK(stopped != 0); /* Early child exits are valid, but not stop coverage. */
    CHECK(sc(37, 0, 0, 0, 0) >= 0);
    const char message[] = "MANAGED-DEADLINES-PASS fork-reuse=32 stopped-cycle-observed\n";
    CHECK(sc(1, 1, message, sizeof(message) - 1, 0) == sizeof(message) - 1);
    return 0;
}
__asm__(".global _start\n_start:\nxor %ebp,%ebp\nand $-16,%rsp\ncall test_main\nmov %rax,%rdi\nmov $60,%eax\nsyscall\nud2\n");
