/* Integer-only real ABI regression: cold copyout with runnable CLONE_VM
 * readers, fork/zero COW, permission changes and fixed shared replacements. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
extern long thread_start(word, word, word, word, word, int (*)(void));
enum { PAGE = 4096, PAGES = 96, PEERS = 3, ROUNDS = 8, STAMP = 64 };
struct peer { _Atomic unsigned int tid, ready, result; word tls[2]; };
static struct peer peers[PEERS];
static _Atomic unsigned int finished;
static volatile unsigned char *buffer;
static long call(long n, word a, word b, word c, word d) {
    return linux_call(n, a, b, c, d, 0, 0);
}
static int fail(int code) {
    call(231, code, 0, 0, 0);
    return code;
}
static volatile word *stamp(word page) {
    return (volatile word *)(buffer + page * PAGE + STAMP);
}
static word now(void) {
    word value[2];
    if (call(228, 1, (word)value, 0, 0) != 0) { return 0; }
    return value[0] * 1000000000UL + value[1];
}
static int reader(int index) {
    struct peer *peer = &peers[index];
    peer->ready = 1;
    call(202, (word)&peer->ready, 129, 1, 0);
    for (word attempt = 0; attempt < 0x100000000UL; ++attempt) {
        if (finished != 0) {
            int ok = 1;
            for (word page = 0; page < PAGES; ++page) {
                ok = ok && buffer[page * PAGE] == (unsigned char)(page + 17)
                    && stamp(page)[0] != 0 && stamp(page)[1] < 1000000000UL;
            }
            peer->result = ok ? 1 : 2;
            return ok ? 0 : 1;
        }
        __asm__ volatile("pause" ::: "memory");
    }
    peer->result = 3;
    return 2;
}
static int reader0(void) { return reader(0); }
static int reader1(void) { return reader(1); }
static int reader2(void) { return reader(2); }
static void metric(word value) {
    static const char label[] = "COPYOUT-PEERS-NS=";
    char digits[32];
    word position = sizeof(digits);
    digits[--position] = '\n';
    do {
        digits[--position] = '0' + value % 10;
        value /= 10;
    } while (value != 0);
    call(1, 1, (word)label, sizeof(label) - 1, 0);
    call(1, 1, (word)&digits[position], sizeof(digits) - position, 0);
}
int test_main(void) {
    long mapping = linux_call(9, 0x50001000, PAGES * PAGE, 3, 0x32, (word)-1, 0);
    if (mapping != 0x50001000) { return fail(1); }
    buffer = (void *)mapping;
    for (word page = 0; page < PAGES; ++page) {
        buffer[page * PAGE] = (unsigned char)(page + 17);
    }
    /* Real fork-COW: copyout in the parent must not change the child's bytes. */
    int pipe[2];
    if (call(293, (word)pipe, 0, 0, 0) != 0) { return fail(2); }
    stamp(20)[0] = 17;
    stamp(20)[1] = 29;
    long child = call(57, 0, 0, 0, 0);
    if (child < 0) { return fail(3); }
    if (child == 0) {
        unsigned char token = 0;
        int valid = call(0, pipe[0], (word)&token, 1, 0) == 1 && token == 0x51
            && stamp(20)[0] == 17 && stamp(20)[1] == 29;
        call(60, valid ? 0 : 1, 0, 0, 0);
        return 4;
    }
    unsigned char token = 0x51;
    int status = -1;
    if (call(228, 1, (word)stamp(20), 0, 0) != 0
        || call(1, pipe[1], (word)&token, 1, 0) != 1
        || call(61, child, (word)&status, 0, 0) != child || status != 0) {
        return fail(5);
    }
    call(3, pipe[0], 0, 0, 0);
    call(3, pipe[1], 0, 0, 0);
    /* Detach all parent pages before timing: grant may validate exclusivity,
     * but must never detach a COW page or stop other VM users by itself. */
    for (word page = 0; page < PAGES; ++page) {
        buffer[page * PAGE] = (unsigned char)(page + 17);
    }
    long stacks[PEERS];
    int (*functions[PEERS])(void) = { reader0, reader1, reader2 };
    for (int i = 0; i < PEERS; ++i) {
        stacks[i] = linux_call(9, 0, 65536, 3, 0x22, (word)-1, 0);
        if (stacks[i] < 0 || thread_start(0x13d0f00, stacks[i] + 65536,
            (word)&peers[i].tid, (word)&peers[i].tid, (word)peers[i].tls, functions[i]) < 0) {
            return fail(6);
        }
        while (peers[i].ready == 0) {
            long result = call(202, (word)&peers[i].ready, 128, 0, 0);
            if (result != 0 && result != -11 && result != -4) { return fail(7); }
        }
    }
    word begin = now();
    for (word round = 0; round < ROUNDS; ++round) {
        for (word page = 0; page < PAGES; ++page) {
            if (call(228, 1, (word)stamp(page), 0, 0) != 0) { return fail(8); }
        }
    }
    word end = now();
    /* Permission revocation must invalidate a cached writable lease. */
    word target = (word)buffer + 17 * PAGE;
    word previous[2] = { stamp(17)[0], stamp(17)[1] };
    if (call(10, target, PAGE, 1, 0) != 0
        || call(228, 1, (word)stamp(17), 0, 0) != -14
        || stamp(17)[0] != previous[0] || stamp(17)[1] != previous[1]
        || call(10, target, PAGE, 3, 0) != 0) { return fail(9); }
    /* A fixed shared replacement cannot keep the private lease. A second
     * mapping observes copyout, but not a later private replacement. */
    static const char name[] = "copyout-peers";
    long fd = call(319, (word)name, 0, 0, 0);
    if (fd < 0 || call(77, fd, PAGE, 0, 0) != 0
        || linux_call(9, target, PAGE, 3, 0x11, fd, 0) != target) { return fail(10); }
    long alias = linux_call(9, 0, PAGE, 3, 1, fd, 0);
    volatile word *shared = (volatile word *)(alias + STAMP);
    if (alias < 0 || call(228, 1, target + STAMP, 0, 0) != 0
        || shared[0] != stamp(17)[0] || shared[1] != stamp(17)[1]) { return fail(11); }
    previous[0] = shared[0];
    previous[1] = shared[1];
    if (linux_call(9, target, PAGE, 3, 0x32, (word)-1, 0) != target) { return fail(12); }
    buffer[17 * PAGE] = 34;
    if (call(228, 1, (word)stamp(17), 0, 0) != 0
        || shared[0] != previous[0] || shared[1] != previous[1]) { return fail(13); }
    if (call(11, alias, PAGE, 0, 0) != 0 || call(3, fd, 0, 0, 0) != 0) { return fail(14); }
    /* First copyout into zero-COW, while peers run, keeps the checked COW
     * mutation barrier. Neither adjacent zero bytes nor readers may change. */
    long cow = linux_call(9, 0x60001000, 128 * PAGE, 3, 0x32, (word)-1, 0);
    word cow_stamp = cow + 40 * PAGE + STAMP;
    if (cow != 0x60001000 || call(228, 1, cow_stamp, 0, 0) != 0
        || *(volatile word *)cow_stamp == 0
        || *(volatile unsigned char *)(cow_stamp - 1) != 0
        || *(volatile unsigned char *)(cow_stamp + 16) != 0) { return fail(15); }
    finished = 1;
    for (int i = 0; i < PEERS; ++i) {
        while (peers[i].tid != 0) {
            unsigned int observed = peers[i].tid;
            if (observed != 0) { call(202, (word)&peers[i].tid, 128, observed, 0); }
        }
        if (peers[i].result != 1 || call(11, stacks[i], 65536, 0, 0) != 0) { return fail(16); }
    }
    if (begin == 0 || end < begin || call(11, mapping, PAGES * PAGE, 0, 0) != 0
        || call(11, cow, 128 * PAGE, 0, 0) != 0) { return fail(17); }
    metric(end - begin);
    static const char pass[] = "COPYOUT-PEERS-PASS live-readers fork-cow zero-cow revoke replace coherent\n";
    return call(1, 1, (word)pass, sizeof(pass) - 1, 0) == sizeof(pass) - 1 ? 0 : 18;
}
