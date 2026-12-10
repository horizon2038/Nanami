/* Freestanding x86-64 Linux eventfd/epoll regression. Reuse signals-x86_64.S. */
typedef unsigned long Word;
typedef unsigned long long U64;
extern long linux_call(long, long, long, long, long, long, long);
#define sc(n,a,b,c) linux_call(n, (long)(a), (long)(b), (long)(c), 0, 0, 0)
#define sc4(n,a,b,c,d) linux_call(n, (long)(a), (long)(b), (long)(c), (long)(d), 0, 0)

static void put64(unsigned char *p, U64 value)
{
    for (Word i = 0; i < 8; ++i) {
        p[i] = (unsigned char)(value >> (8 * i));
    }
}

static U64 get64(const unsigned char *p)
{
    U64 value = 0;
    for (Word i = 0; i < 8; ++i) {
        value |= (U64)p[i] << (8 * i);
    }
    return value;
}

static void put32(unsigned char *p, unsigned value)
{
    for (Word i = 0; i < 4; ++i) { p[i] = (unsigned char)(value >> (8 * i)); }
}

static unsigned get32(const unsigned char *p)
{
    unsigned value = 0;
    for (Word i = 0; i < 4; ++i) { value |= (unsigned)p[i] << (8 * i); }
    return value;
}

/* Exercise the real notifier and epoll consumer together, including a parked
 * parent. Empty scans must not consume future edges or copyout-failure retries. */
static int unix_edges(void)
{
    int pair[2];
    unsigned char event[12] = {0};
    unsigned char output[12] = {0};
    const unsigned edge = 0x80000000U, oneshot = 0x40000000U, rdhup = 8192;
    const U64 token = 0x1122334455667788ULL;
    if (sc4(53, 1, 1 | 0x800, 0, pair) != 0) { return 40; }
    long ep = sc(291, 0, 0, 0);
    put32(event, edge | 1 | rdhup);
    put64(event + 4, token);
    if (ep < 0 || sc4(233, ep, 1, pair[1], event) != 0) { return 41; }
    for (int i = 0; i < 64; ++i) {
        if (sc4(232, ep, output, 1, 0) != 0) { return 42; }
    }
    char bytes[2];
    if (sc(1, pair[0], "a", 1) != 1 || sc4(232, ep, output, 1, 0) != 1
        || get64(output + 4) != token || get32(output) != 1
        || sc4(232, ep, output, 1, 0) != 0) { return 43; }
    if (sc(0, pair[1], bytes, 1) != 1 || bytes[0] != 'a') { return 44; }
    if (sc(1, pair[0], "b", 1) != 1 || sc4(232, ep, 0, 1, 0) != -14
        || sc4(232, ep, output, 1, 0) != 1 || get64(output + 4) != token
        || sc(0, pair[1], bytes, 1) != 1 || bytes[0] != 'b') { return 45; }
    put32(event, edge | oneshot | 1 | rdhup);
    if (sc4(233, ep, 3, pair[1], event) != 0
        || sc4(232, ep, output, 1, 0) != 0
        || sc(1, pair[0], "c", 1) != 1 || sc4(232, ep, output, 1, 0) != 1
        || sc(0, pair[1], bytes, 1) != 1 || bytes[0] != 'c'
        || sc(1, pair[0], "d", 1) != 1 || sc4(232, ep, output, 1, 0) != 0) { return 46; }
    // MOD re-arms existing data without requiring another send notification.
    put32(event, edge | 1 | rdhup);
    if (sc4(233, ep, 3, pair[1], event) != 0
        || sc4(232, ep, output, 1, 0) != 1
        || sc(0, pair[1], bytes, 1) != 1 || bytes[0] != 'd') { return 47; }
    long alias = sc(32, pair[1], 0, 0);
    if (alias < 0 || sc(3, pair[1], 0, 0) != 0) { return 48; }
    long replacement = sc(290, 0, 0, 0);
    if (replacement != pair[1] || sc(1, pair[0], "e", 1) != 1
        || sc4(232, ep, output, 1, 0) != 1 || get64(output + 4) != token
        || sc(0, alias, bytes, 1) != 1 || bytes[0] != 'e') { return 49; }
    long child = sc(57, 0, 0, 0);
    if (child < 0) { return 50; }
    if (child == 0) {
        long delay[2] = {0, 2000000};
        long result = sc(35, delay, 0, 0);
        if (result == 0) { result = sc(1, pair[0], "f", 1); }
        sc(231, result == 1 ? 0 : 51, 0, 0);
        return 51;
    }
    if (sc4(232, ep, output, 1, 1000) != 1 || get64(output + 4) != token
        || sc(0, alias, bytes, 1) != 1 || bytes[0] != 'f') { return 52; }
    int status = -1;
    if (sc4(61, child, &status, 0, 0) != child || status != 0) { return 53; }
    long half = sc(291, 0, 0, 0);
    put32(event, edge | rdhup);
    if (half < 0 || sc4(233, half, 1, alias, event) != 0
        || sc4(232, half, output, 1, 0) != 0
        || sc(48, pair[0], 1, 0) != 0
        || sc4(232, half, output, 1, 0) != 1
        || get32(output) != rdhup || get64(output + 4) != token
        || sc4(232, half, output, 1, 0) != 0
        || sc(0, alias, bytes, 1) != 0) { return 54; }
    if (sc(3, pair[0], 0, 0) != 0 || sc4(232, half, output, 1, 0) != 1
        || (get32(output) & 16) == 0) { return 55; }
    if (sc(3, alias, 0, 0) != 0 || sc4(232, ep, output, 1, 0) != 0
        || sc4(232, half, output, 1, 0) != 0
        || sc(3, half, 0, 0) != 0 || sc(3, ep, 0, 0) != 0
        || sc(3, replacement, 0, 0) != 0) { return 56; }
    return 0;
}

/* A parked multi-watch LT epoll must wake for the changed socket, keep cursor
 * fairness with maxevents=1, and observe shared registrations after fork. */
static int unix_levels(void)
{
    int pairs[8][2];
    unsigned char event[12] = {0}, output[12] = {0};
    long ep = sc(291, 0, 0, 0);
    long counter = sc(290, 1, 0, 0);
    if (ep < 0 || counter < 0) { return 60; }
    for (int i = 0; i < 8; ++i) {
        if (sc4(53, 1, 1 | 0x800, 0, pairs[i]) != 0) { return 61; }
        put32(event, 1);
        put64(event + 4, (U64)i + 100);
        if (sc4(233, ep, 1, pairs[i][1], event) != 0) { return 62; }
    }
    if (sc4(232, ep, output, 1, 0) != 0) { return 63; }
    long child = sc(57, 0, 0, 0);
    if (child < 0) { return 64; }
    if (child == 0) {
        long delay[2] = {0, 2000000};
        int failed = sc(35, delay, 0, 0) != 0;
        for (int i = 1; i < 8; i += 3) {
            if (sc(1, pairs[i][0], "x", 1) != 1) { failed = 1; }
        }
        sc(231, failed ? 65 : 0, 0, 0);
        return 65;
    }
    unsigned seen = 0;
    char byte;
    for (int i = 0; i < 3; ++i) {
        if (sc4(232, ep, output, 1, 1000) != 1) { return 66; }
        U64 token = get64(output + 4);
        if (token < 100 || token >= 108) { return 67; }
        unsigned index = (unsigned)(token - 100);
        if ((seen & (1U << index)) != 0 || sc(0, pairs[index][1], &byte, 1) != 1
            || byte != 'x') { return 68; }
        seen |= 1U << index;
    }
    int status = -1;
    if (seen != ((1U << 1) | (1U << 4) | (1U << 7))
        || sc4(61, child, &status, 0, 0) != child || status != 0) { return 69; }
    // Leave three LT sockets readable and require one turn for each.
    for (int i = 1; i < 8; i += 3) {
        if (sc(1, pairs[i][0], "y", 1) != 1) { return 70; }
    }
    seen = 0;
    for (int i = 0; i < 3; ++i) {
        if (sc4(232, ep, output, 1, 0) != 1) { return 71; }
        U64 token = get64(output + 4);
        if (token < 100 || token >= 108) { return 72; }
        unsigned index = (unsigned)(token - 100);
        if ((seen & (1U << index)) != 0) { return 73; }
        seen |= 1U << index;
    }
    for (int i = 1; i < 8; i += 3) {
        if (sc(0, pairs[i][1], &byte, 1) != 1 || byte != 'y') { return 74; }
    }
    child = sc(57, 0, 0, 0);
    if (child < 0) { return 75; }
    if (child == 0) {
        long delay[2] = {0, 2000000};
        put64(event + 4, 900);
        int failed = sc(35, delay, 0, 0) != 0
            || sc4(233, ep, 1, counter, event) != 0;
        sc(231, failed ? 76 : 0, 0, 0);
        return 76;
    }
    if (sc4(232, ep, output, 1, 1000) != 1 || get64(output + 4) != 900
        || sc4(61, child, &status, 0, 0) != child || status != 0) { return 77; }
    if (sc4(233, ep, 2, counter, 0) != 0 || sc(3, counter, 0, 0) != 0) { return 78; }
    for (int i = 0; i < 8; ++i) {
        if (sc(3, pairs[i][0], 0, 0) != 0 || sc(3, pairs[i][1], 0, 0) != 0) { return 79; }
    }
    if (sc4(232, ep, output, 1, 0) != 0 || sc(3, ep, 0, 0) != 0) { return 80; }
    return 0;
}

/* POLLOUT can be true while a particular blocking write still needs more
 * capacity. Both semaphore reads must notify that writer, not just the first
 * transition out of a completely full counter. Sleeps schedule the test peer;
 * they are not production polling or timer policy. */
static int counter_write_capacity(void)
{
    long fd = sc(290, 0, 1, 0);
    int sync[2];
    U64 value = ~0ULL - 1;
    if (fd < 0 || sc4(293, sync, 0, 0, 0) != 0
        || sc(1, fd, &value, 8) != 8) { return 80; }
    sc(37, 5, 0, 0); // A lost wake fails this disposable native regression.
    long child = sc(57, 0, 0, 0);
    if (child < 0) { return 81; }
    if (child == 0) {
        sc(3, sync[0], 0, 0);
        value = 2;
        int failed = sc(1, sync[1], "r", 1) != 1 || sc(1, fd, &value, 8) != 8;
        sc(231, failed ? 82 : 0, 0, 0);
        return 82;
    }
    char ready;
    long delay[2] = {0, 2000000};
    int status = -1;
    sc(3, sync[1], 0, 0);
    if (sc(0, sync[0], &ready, 1) != 1 || ready != 'r'
        || sc(35, delay, 0, 0) != 0
        || sc(0, fd, &value, 8) != 8 || value != 1
        || sc(35, delay, 0, 0) != 0
        || sc4(61, child, &status, 1, 0) != 0) { return 83; }
    if (sc(0, fd, &value, 8) != 8 || value != 1
        || sc4(61, child, &status, 0, 0) != child || status != 0) { return 84; }
    sc(37, 0, 0, 0);
    unsigned char event[12] = {0}, output[12] = {0};
    put32(event, 4);
    put64(event + 4, 0xdecaf);
    long ep = sc(291, 0, 0, 0);
    if (ep < 0 || sc4(233, ep, 1, fd, event) != 0
        || sc4(232, ep, output, 1, 0) != 0
        || sc(0, fd, &value, 8) != 8 || value != 1
        || sc4(232, ep, output, 1, 0) != 1
        || get32(output) != 4 || get64(output + 4) != 0xdecaf) { return 85; }
    if (sc(3, ep, 0, 0) != 0 || sc(3, fd, 0, 0) != 0
        || sc(3, sync[0], 0, 0) != 0) { return 86; }
    const char message[] = "eventfd-directions-ok\n";
    sc(1, 1, message, sizeof(message) - 1);
    return 0;
}

int test_main(void)
{
#ifndef EVENTS_REDIRECTED_STDIO
    /* The default fixture requires an interactive O_RDWR terminal. Redirected
     * counter/epoll runs omit only these terminal-specific preconditions. */
    if ((sc(72, 0, 3, 0) & 3) != 2 || (sc(72, 1, 3, 0) & 3) != 2) {
        return 16;
    }
#endif
    int pipes[2];
    int nonblocking = 1;
    char byte;
#ifndef EVENTS_REDIRECTED_STDIO
    if (sc(16, 0, 0x5421, &nonblocking) != 0 || sc(0, 0, &byte, 1) != -11) {
        return 17;
    }
    nonblocking = 0;
    if (sc(16, 0, 0x5421, &nonblocking) != 0) {
        return 18;
    }
    nonblocking = 1;
#endif
    if (sc(293, pipes, 0x80000, 0) != 0) {
        return 13;
    }
    long pipe_alias = sc(32, pipes[0], 0, 0);
    if (pipe_alias < 0 || sc(16, pipes[0], 0x5421, &nonblocking) != 0
        || (sc(72, pipe_alias, 3, 0) & 0x800) == 0
        || (sc(72, pipes[1], 3, 0) & 0x800) != 0
        || (sc(72, pipes[0], 3, 0) & 3) != 0
        || (sc(72, pipes[1], 3, 0) & 3) != 1
        || sc(0, pipe_alias, &byte, 1) != -11) {
        return 14;
    }
    nonblocking = 0;
    if (sc(16, pipe_alias, 0x5421, &nonblocking) != 0
        || (sc(72, pipes[0], 3, 0) & 0x800) != 0
        || sc(16, pipe_alias, 0x5421, 0) != -14) {
        return 15;
    }
    sc(3, pipe_alias, 0, 0);
    sc(3, pipes[0], 0, 0);
    sc(3, pipes[1], 0, 0);
    long resolution[2];
    if (sc(229, 1, resolution, 0) != 0 || resolution[0] != 0 || resolution[1] <= 0
        || sc(229, 1, 0, 0) != 0 || sc(229, 99, resolution, 0) != -22) {
        return 1;
    }
    long fd = sc(290, 0, 0x80800, 0);
    long ep = sc(291, 0x80000, 0, 0);
    if (fd < 0 || ep < 0 || sc(72, fd, 1, 0) != 1 || sc(72, ep, 1, 0) != 1) {
        return 2;
    }
    U64 value = 0;
    if (sc(0, fd, &value, 8) != -11) {
        return 3;
    }
    unsigned char event[12] = { 1 };
    const U64 token = 0x1122334455667788ULL;
    put64(event + 4, token);
    if (sc4(233, ep, 1, fd, event) != 0 || sc4(233, ep, 1, fd, event) != -17
        || sc4(232, ep, event, 1, 0) != 0) {
        return 4;
    }
    value = 7;
    if (sc(1, fd, &value, 8) != 8 || sc4(232, ep, event, 1, 0) != 1
        || get64(event + 4) != token || sc4(232, ep, event, 1, 0) != 1) {
        return 5;
    }
    long alias = sc(32, fd, 0, 0);
    if (alias < 0 || sc(3, fd, 0, 0) != 0 || sc4(232, ep, event, 1, 0) != 1
        || sc(0, alias, &value, 8) != 8 || value != 7) {
        return 6;
    }
    if (sc(3, alias, 0, 0) != 0 || sc4(232, ep, event, 1, 0) != 0) {
        return 7;
    }
    fd = sc(290, 0, 0, 0);
    event[0] = 1;
    put64(event + 4, token);
    if (fd < 0 || sc4(233, ep, 1, fd, event) != 0) {
        return 8;
    }
    long child = sc(57, 0, 0, 0);
    if (child < 0) {
        return 9;
    }
    if (child == 0) {
        long delay[2] = { 0, 2000000 };
        value = 3;
        long result = sc(35, delay, 0, 0);
        if (result == 0) {
            result = sc(1, fd, &value, 8);
        }
        sc(231, result == 8 ? 0 : 10, 0, 0);
        return 10;
    }
    if (sc4(232, ep, event, 1, 1000) != 1 || get64(event + 4) != token
        || sc(0, fd, &value, 8) != 8 || value != 3) {
        return 11;
    }
    int status = -1;
    if (sc4(61, child, &status, 0, 0) != child || status != 0
        || sc(3, fd, 0, 0) != 0 || sc(3, ep, 0, 0) != 0) {
        return 12;
    }
    int edges = unix_edges();
    if (edges != 0) { return edges; }
    int levels = unix_levels();
    if (levels != 0) { return levels; }
    int capacity = counter_write_capacity();
    if (capacity != 0) { return capacity; }
    const char message[] = "events-ok\n";
    sc(1, 1, message, sizeof(message) - 1);
    return 0;
}
