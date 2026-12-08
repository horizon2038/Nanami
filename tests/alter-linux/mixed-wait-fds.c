/* Static integer-only regression: unrelated UNIX traffic while poll waits on
 * UNIX + eventfd, followed by shared FD replacement or CLOSE_RANGE_UNSHARE. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
extern long thread_start(word, word, word, word, word, int (*)(void));
struct pollfd { int fd; short events, revents; };
static int a[2], noise[2], pipefd[2];
static long event;
static int separate;
static _Atomic unsigned int tid, ready, go, done;
static word tls[2];
static long call(long n, word x, word y, word z, word w) {
    return linux_call(n, x, y, z, w, 0, 0);
}
static int worker(void) {
    ready = 1;
    call(202, (word)&ready, 129, 1, 0);
    while (go == 0) {
        long result = call(202, (word)&go, 128, 0, 0);
        if (result != 0 && result != -11 && result != -4) { done = 11; return 11; }
    }
    for (word i = 0; i < 2048; ++i) {
        unsigned char byte = (unsigned char)i;
        unsigned char received = 0;
        if (call(1, noise[0], (word)&byte, 1, 0) != 1
            || call(0, noise[1], (word)&received, 1, 0) != 1 || received != byte) {
            done = 12; return 12;
        }
    }
    // Existing close_range with UNSHARE detaches the table even when this
    // selected high descriptor is empty. Do not require the separate unshare
    // syscall, which this fixture is not intended to implement or test.
    if (separate && call(436, 63, 63, 2, 0) != 0) { done = 13; return 13; }
    if (call(33, pipefd[0], event, 0, 0) != event) { done = 14; return 14; }
    if (separate && call(1, a[1], (word)"a", 1, 0) != 1) { done = 15; return 15; }
    done = 1;
    return 0;
}
static word now(void) {
    word stamp[2];
    if (call(228, 1, (word)stamp, 0, 0) != 0) { return 0; }
    return stamp[0] * 1000000000UL + stamp[1];
}
static int fail(int error) {
    call(231, error, 0, 0, 0);
    return error;
}
static void metric(const char *name, word length, word value) {
    char digits[32]; word pos = sizeof(digits);
    digits[--pos] = '\n';
    do { digits[--pos] = '0' + value % 10; value /= 10; } while (value != 0);
    call(1, 1, (word)name, length, 0);
    call(1, 1, (word)&digits[pos], sizeof(digits) - pos, 0);
}
int test_main(void) {
    for (int mode = 0; mode < 2; ++mode) {
        tid = 0; ready = 0; go = 0; done = 0; separate = mode;
        if (call(53, 1, 1, 0, (word)a) != 0
            || call(53, 1, 1, 0, (word)noise) != 0
            || call(22, (word)pipefd, 0, 0, 0) != 0
            || call(1, pipefd[1], (word)"e", 1, 0) != 1) { return fail(1); }
        event = call(290, 0, 0x800, 0, 0);
        long stack = linux_call(9, 0, 65536, 3, 0x22, (word)-1, 0);
        if (event < 0 || stack < 0 || thread_start(0x13d0f00, stack + 65536,
            (word)&tid, (word)&tid, (word)tls, worker) < 0) { return fail(2); }
        while (ready == 0) {
            long result = call(202, (word)&ready, 128, 0, 0);
            if (result != 0 && result != -11 && result != -4) { return fail(3); }
        }
        struct pollfd fds[2] = { { a[0], 1, 0 }, { (int)event, 1, 0 } };
        word start = now();
        go = 1;
        call(202, (word)&go, 129, 1, 0);
        long result = call(7, (word)fds, 2, 5000, 0);
        word finish = now();
        if (result != 1 || fds[mode == 0 ? 1 : 0].revents != 1
            || fds[mode == 0 ? 0 : 1].revents != 0) { return fail(4); }
        while (tid != 0) {
            unsigned int observed = tid;
            if (observed != 0) { call(202, (word)&tid, 128, observed, 0); }
        }
        if (done != 1 || start == 0 || finish < start) { return fail(5); }
        unsigned char byte = 0;
        if (call(0, mode == 0 ? event : a[0], (word)&byte, 1, 0) != 1
            || byte != (mode == 0 ? 'e' : 'a')) { return fail(6); }
        if (mode != 0) {
            word counter = 0;
            if (call(0, event, (word)&counter, 8, 0) != -11) { return fail(7); }
        }
        static const char shared[] = "MIXED-WAIT-SHARED-NS=";
        static const char unshared[] = "MIXED-WAIT-UNSHARED-NS=";
        if (mode == 0) { metric(shared, sizeof(shared) - 1, finish - start); }
        else { metric(unshared, sizeof(unshared) - 1, finish - start); }
        int descriptors[7] = { a[0], a[1], noise[0], noise[1], pipefd[0], pipefd[1], (int)event };
        for (word i = 0; i < 7; ++i) {
            if (call(3, descriptors[i], 0, 0, 0) != 0) { return fail(8); }
        }
        if (call(11, stack, 65536, 0, 0) != 0) { return fail(9); }
    }
    static const char pass[] = "MIXED-WAIT-FDS-PASS unrelated-unix shared-dup2 unshare same-description\n";
    return call(1, 1, (word)pass, sizeof(pass) - 1, 0) == sizeof(pass) - 1 ? 0 : 10;
}
