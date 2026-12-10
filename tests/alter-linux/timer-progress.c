/* Freestanding x86-64: app-requested deadlines under concurrent syscall load.
 * Timing observations are not CPU accounting or a whole-desktop benchmark.
 * Reuse signals-x86_64.S. No terminal-specific descriptor assumptions. */
typedef unsigned long Word;
extern long linux_call(long, long, long, long, long, long, long);
#define sc(n,a,b,c) linux_call(n, (long)(a), (long)(b), (long)(c), 0, 0, 0)
#define sc4(n,a,b,c,d) linux_call(n, (long)(a), (long)(b), (long)(c), (long)(d), 0, 0)

struct timespec { long seconds, nanos; };
struct pollfd { int fd; short events, revents; };

static Word now(void)
{
    struct timespec value = {0};
    if (sc(228, 1, &value, 0) != 0 || value.seconds < 0 || value.nanos < 0) {
        return 0;
    }
    return (Word)value.seconds * 1000000000UL + (Word)value.nanos;
}

static void elapsed(const char *kind, Word bytes, Word ns)
{
    char digits[21];
    Word size = 0;
    do {
        digits[20 - size++] = '0' + ns % 10;
        ns /= 10;
    } while (ns != 0);
    sc(1, 1, kind, bytes);
    sc(1, 1, digits + 21 - size, size);
    sc(1, 1, "\n", 1);
}

int test_main(void)
{
    enum { PEERS = 8, CALLS = 4000 };
    int sync[2];
    long peers[PEERS];
    if (sc4(293, sync, 0, 0, 0) != 0) { return 1; }
    sc(37, 15, 0, 0); // Disposable-test failure guard, not a polling period.
    for (int index = 0; index < PEERS; ++index) {
        peers[index] = sc(57, 0, 0, 0);
        if (peers[index] < 0) { return 2; }
        if (peers[index] == 0) {
            sc(3, sync[0], 0, 0);
            long me = sc(39, 0, 0, 0);
            int failed = me <= 0 || sc(1, sync[1], "r", 1) != 1;
            for (int call = 0; call < CALLS && !failed; ++call) {
                failed = sc(39, 0, 0, 0) != me;
            }
            sc(231, failed ? 3 : 0, 0, 0);
            return 3;
        }
    }
    if (sc(3, sync[1], 0, 0) != 0) { return 4; }
    for (int index = 0; index < PEERS; ++index) {
        char ready = 0;
        if (sc(0, sync[0], &ready, 1) != 1 || ready != 'r') { return 5; }
    }
    struct timespec delay = {0, 2000000};
    for (int sample = 0; sample < 4; ++sample) {
        Word begin = now();
        if (begin == 0 || sc(35, &delay, 0, 0) != 0) { return 6; }
        Word end = now();
        if (end < begin || end - begin < 2000000) { return 7; }
        const char label[] = "TIMER-PROGRESS sleep-ns=";
        elapsed(label, sizeof(label) - 1, end - begin);
    }
    long fd = sc(283, 1, 0x800, 0);
    struct timespec setting[2] = {{0, 0}, {0, 2000000}};
    Word begin = now();
    if (fd < 0 || begin == 0 || sc4(286, fd, 0, setting, 0) != 0) { return 8; }
    struct pollfd poller = {(int)fd, 1, 0};
    Word count = 0;
    if (sc(7, &poller, 1, 5000) != 1 || poller.revents != 1
        || sc(0, fd, &count, sizeof(count)) != sizeof(count) || count != 1) { return 9; }
    Word end = now();
    if (end < begin || end - begin < 2000000) { return 10; }
    const char label[] = "TIMER-PROGRESS timerfd-ns=";
    elapsed(label, sizeof(label) - 1, end - begin);
    for (int sample = 0; sample < 64; ++sample) {
        if (sc(39, 0, 0, 0) <= 0) { return 11; }
    }
    poller.revents = 0;
    // A later queued alarm must not invent another one-shot expiration.
    if (sc(7, &poller, 1, 0) != 0 || sc(0, fd, &count, sizeof(count)) != -11) { return 12; }
    if (sc(3, fd, 0, 0) != 0 || sc(3, sync[0], 0, 0) != 0) { return 13; }
    for (int index = 0; index < PEERS; ++index) {
        int status = -1;
        if (sc4(61, peers[index], &status, 0, 0) != peers[index] || status != 0) { return 14; }
    }
    sc(37, 0, 0, 0);
    const char passed[] = "TIMER-PROGRESS-PASS\n";
    sc(1, 1, passed, sizeof(passed) - 1);
    return 0;
}
