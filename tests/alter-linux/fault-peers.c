/* Integer-only: missing private pages with running CLONE_VM peers, followed
 * by real zero-COW writes. The readers do bounded work, not timed sleeps. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
extern long thread_start(word, word, word, word, word, int (*)(void));
enum { PEERS = 3, PAGES = 512, PAGE = 4096 };
struct peer { _Atomic unsigned int tid, ready, result; word tls[2]; };
static struct peer peers[PEERS];
static _Atomic unsigned int phase;
static volatile unsigned char *demand, *cow;
static long call(long n, word a, word b, word c, word d) {
    return linux_call(n, a, b, c, d, 0, 0);
}
static int reader(int index) {
    struct peer *p = &peers[index];
    p->ready = 1;
    call(202, (word)&p->ready, 129, 1, 0);
    for (word i = 0; i < 0x100000000UL; ++i) {
        if (phase != 0) {
            int ok = 1;
            for (word page = 0; page < PAGES; ++page) {
                ok = ok && demand[page * PAGE] == (unsigned char)(page * 17 + 3);
            }
            for (word page = 16; page < 256; ++page) {
                ok = ok && cow[page * PAGE] == (unsigned char)(page * 29 + 7);
            }
            p->result = ok ? 1 : 2;
            return ok ? 0 : 1;
        }
        __asm__ volatile("pause" ::: "memory");
    }
    p->result = 3;
    return 2;
}
static int reader0(void) { return reader(0); }
static int reader1(void) { return reader(1); }
static int reader2(void) { return reader(2); }
static word now(void) {
    word stamp[2];
    if (call(228, 1, (word)stamp, 0, 0) != 0) { return 0; }
    return stamp[0] * 1000000000UL + stamp[1];
}
static int fail(int error) {
    /* On fixture failure, do not leave workers alive in the test container. */
    call(231, error, 0, 0, 0);
    return error;
}
static void metric(const char *name, word length, word value) {
    char digits[32];
    word pos = sizeof(digits);
    digits[--pos] = '\n';
    do { digits[--pos] = '0' + value % 10; value /= 10; } while (value != 0);
    call(1, 1, (word)name, length, 0);
    call(1, 1, (word)&digits[pos], sizeof(digits) - pos, 0);
}
int test_main(void) {
    long stacks[PEERS];
    int (*functions[PEERS])(void) = { reader0, reader1, reader2 };
    /* Neither range can contain a 2-MiB leaf. The first is a true unbacked
     * MAP_NORESERVE VMA; the second admits initialized zero-COW backing. */
    long missing = linux_call(9, 0x50001000, PAGES * PAGE, 3, 0x4032, (word)-1, 0);
    if (missing != 0x50001000) { return fail(1); }
    demand = (void *)missing;
    for (int i = 0; i < PEERS; ++i) {
        stacks[i] = linux_call(9, 0, 65536, 3, 0x22, (word)-1, 0);
        if (stacks[i] < 0 || thread_start(0x13d0f00, stacks[i] + 65536,
            (word)&peers[i].tid, (word)&peers[i].tid, (word)peers[i].tls, functions[i]) < 0) {
            return fail(2);
        }
        while (peers[i].ready == 0) {
            long status = call(202, (word)&peers[i].ready, 128, 0, 0);
            if (status != 0 && status != -11 && status != -4) { return fail(3); }
        }
    }
    word start = now();
    for (word page = 0; page < PAGES; ++page) {
        // Store first: this must be a non-COW missing write fault, not a
        // read fault which already creates a writable resident page.
        demand[page * PAGE] = (unsigned char)(page * 17 + 3);
        if (demand[page * PAGE + 1] != 0) { return fail(4); }
    }
    word missing_done = now();
    // Only now introduce writable COW. Admission must mark all already-live
    // peers, not leave an earlier readonly-only negative proof valid.
    long zero = linux_call(9, 0x60001000, 256 * PAGE, 3, 0x32, (word)-1, 0);
    if (zero != 0x60001000) { return fail(1); }
    cow = (void *)zero;
    for (word page = 16; page < 256; ++page) {
        if (cow[page * PAGE] != 0) { return fail(5); }
        cow[page * PAGE] = (unsigned char)(page * 29 + 7);
    }
    word cow_done = now();
    phase = 1;
    for (int i = 0; i < PEERS; ++i) {
        while (peers[i].tid != 0) {
            unsigned int observed = peers[i].tid;
            if (observed != 0) { call(202, (word)&peers[i].tid, 128, observed, 0); }
        }
        if (peers[i].result != 1) { return fail(6); }
        if (call(11, stacks[i], 65536, 0, 0) != 0) { return fail(7); }
    }
    if (start == 0 || missing_done < start || cow_done < missing_done
        || call(11, missing, PAGES * PAGE, 0, 0) != 0
        || call(11, zero, 256 * PAGE, 0, 0) != 0) { return fail(8); }
    static const char missing_label[] = "FAULT-PEERS-MISSING-NS=";
    static const char cow_label[] = "FAULT-PEERS-COW-NS=";
    metric(missing_label, sizeof(missing_label) - 1, missing_done - start);
    metric(cow_label, sizeof(cow_label) - 1, cow_done - missing_done);
    static const char pass[] = "FAULT-PEERS-PASS missing private-write zero-cow coherent-readers\n";
    return call(1, 1, (word)pass, sizeof(pass) - 1, 0) == sizeof(pass) - 1 ? 0 : 9;
}
