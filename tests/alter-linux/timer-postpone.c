/* Freestanding x86-64: postponed one-shot deadlines must not fire early.
 * Reuse signals-x86_64.S. No periodic polling or terminal assumptions. */
typedef unsigned long Word;
extern long linux_call(long, long, long, long, long, long, long);
#define sc(n,a,b,c) linux_call(n, (long)(a), (long)(b), (long)(c), 0, 0, 0)
#define sc4(n,a,b,c,d) linux_call(n, (long)(a), (long)(b), (long)(c), (long)(d), 0, 0)
struct timespec { long seconds, nanos; };
struct pollfd { int fd; short events, revents; };
static Word now(void)
{
    struct timespec value = {0};
    if (sc(228, 1, &value, 0) != 0) { return 0; }
    return (Word)value.seconds * 1000000000UL + (Word)value.nanos;
}
static long arm(long fd, long nanos)
{
    struct timespec spec[2] = {{0, 0}, {0, nanos}};
    return sc4(286, fd, 0, spec, 0);
}
int test_main(void)
{
    sc(37, 15, 0, 0); /* Disposable-test failure guard, not a poll period. */
    long fd = sc(283, 1, 0x800, 0);
    if (fd < 0 || arm(fd, 20000000) != 0) { return 1; }
    for (int index = 0; index < 256; ++index) {
        if (arm(fd, 500000000) != 0) { return 2; }
    }
    struct timespec delay = {0, 40000000};
    if (sc(35, &delay, 0, 0) != 0) { return 3; }
    struct pollfd poller = {(int)fd, 1, 0};
    Word count = 0;
    if (sc(7, &poller, 1, 0) != 0 || sc(0, fd, &count, sizeof(count)) != -11) { return 4; }
    Word begin = now();
    if (begin == 0 || arm(fd, 5000000) != 0) { return 5; }
    if (sc(7, &poller, 1, 2000) != 1 || poller.revents != 1
        || sc(0, fd, &count, sizeof(count)) != sizeof(count) || count != 1) { return 6; }
    if (now() - begin < 5000000) { return 7; }
    if (arm(fd, 10000000) != 0 || arm(fd, 0) != 0 || arm(fd, 200000000) != 0) { return 8; }
    if (sc(35, &delay, 0, 0) != 0) { return 9; }
    poller.revents = 0;
    if (sc(7, &poller, 1, 0) != 0 || sc(0, fd, &count, sizeof(count)) != -11) { return 10; }
    if (arm(fd, 0) != 0 || sc(3, fd, 0, 0) != 0) { return 11; }
    sc(37, 0, 0, 0);
    const char passed[] = "TIMER-POSTPONE-PASS\n";
    sc(1, 1, passed, sizeof(passed) - 1);
    return 0;
}
