/* Write first into a fork child's deferred COW tail while CLONE_VM peers run.
 * No preload, libc, timing claim or image package is required. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
extern long thread_start(word, word, word, word, word, int (*)(void));
enum { PAGE = 4096, PAGES = 128, FIRST = 32, PEERS = 3 };
static volatile unsigned char *data;
static _Atomic unsigned int finished;
struct peer { _Atomic unsigned int tid, ready, result; word tls[2]; };
static struct peer peers[PEERS];
static long call(long n, word a, word b, word c, word d) {
    return linux_call(n, a, b, c, d, 0, 0);
}
static unsigned char original(word page) { return (unsigned char)(page * 17 + 3); }
static unsigned char changed(word page) { return (unsigned char)(page * 29 + 7); }
static int fail(int status) {
    call(231, status, 0, 0, 0);
    return status;
}
static int reader(int index) {
    peers[index].ready = 1;
    call(202, (word)&peers[index].ready, 129, 1, 0);
    for (word tries = 0; tries < 0x100000000UL; ++tries) {
        if (finished != 0) {
            for (word page = 0; page < PAGES; ++page) {
                unsigned char expected = original(page);
                if (page >= FIRST) { expected = changed(page); }
                if (data[page * PAGE] != expected || data[page * PAGE + 1] != 0) {
                    peers[index].result = 2;
                    return 1;
                }
            }
            peers[index].result = 1;
            return 0;
        }
        __asm__ volatile("pause" ::: "memory");
    }
    peers[index].result = 3;
    return 2;
}
static int reader0(void) { return reader(0); }
static int reader1(void) { return reader(1); }
static int reader2(void) { return reader(2); }
int test_main(void) {
    const word base = 0x70001000;
    if (linux_call(9, base, PAGES * PAGE, 3, 0x32, (word)-1, 0) != (long)base) {
        return fail(1);
    }
    data = (void *)base;
    for (word page = 0; page < PAGES; ++page) { data[page * PAGE] = original(page); }
    int pipe[2];
    if (call(22, (word)pipe, 0, 0, 0) != 0) { return fail(2); }
    long child = call(57, 0, 0, 0, 0);
    if (child < 0) { return fail(3); }
    if (child == 0) {
        if (call(3, pipe[0], 0, 0, 0) != 0) { return fail(4); }
        long stacks[PEERS];
        int (*functions[PEERS])(void) = { reader0, reader1, reader2 };
        for (int i = 0; i < PEERS; ++i) {
            stacks[i] = linux_call(9, 0, 65536, 3, 0x22, (word)-1, 0);
            if (stacks[i] < 0 || thread_start(0x13d0f00, stacks[i] + 65536,
                (word)&peers[i].tid, (word)&peers[i].tid,
                (word)peers[i].tls, functions[i]) < 0) { return fail(4); }
            while (peers[i].ready == 0) {
                long status = call(202, (word)&peers[i].ready, 128, 0, 0);
                if (status != 0 && status != -11 && status != -4) { return fail(5); }
            }
        }
        /* The ordinary fork constructor defers the tail of this 128-page
         * writable run. Do not read it before the first store. */
        for (word page = FIRST; page < PAGES; ++page) {
            data[page * PAGE] = changed(page);
            if (data[page * PAGE + 1] != 0) { return fail(6); }
        }
        finished = 1;
        for (int i = 0; i < PEERS; ++i) {
            while (peers[i].tid != 0) {
                unsigned int observed = peers[i].tid;
                /* The kernel wakes clear_child_tid with the shared futex key. */
                if (observed != 0) { call(202, (word)&peers[i].tid, 0, observed, 0); }
            }
            if (peers[i].result != 1 || call(11, stacks[i], 65536, 0, 0) != 0) {
                return fail(7);
            }
        }
        unsigned char token = 0x51;
        if (call(1, pipe[1], (word)&token, 1, 0) != 1) { return fail(8); }
        call(60, 0, 0, 0, 0);
        return 9;
    }
    unsigned char token = 0;
    int status = -1;
    if (call(3, pipe[1], 0, 0, 0) != 0
        || call(0, pipe[0], (word)&token, 1, 0) != 1 || token != 0x51
        || call(61, child, (word)&status, 0, 0) != child || status != 0) { return fail(10); }
    for (word page = 0; page < PAGES; ++page) {
        if (data[page * PAGE] != original(page) || data[page * PAGE + 1] != 0) {
            return fail(11);
        }
    }
    // After reap the parent is the only owner. Touch one interior page
    // per 16-page group first, then the rest in reverse order. A protected
    // hole must keep its contents until an explicit write upgrade.
    const word hole = FIRST + 5;
    if (call(10, base + hole * PAGE, PAGE, 1, 0) != 0) { return fail(14); }
    for (word page = 7; page < PAGES; page += 16) {
        data[page * PAGE + 1] = changed(page);
    }
    for (word page = PAGES; page-- > 0;) {
        if (data[page * PAGE] != original(page)
            || data[page * PAGE + 1] != (page % 16 == 7 ? changed(page) : 0)) {
            return fail(15);
        }
        if (page != hole) { data[page * PAGE + 1] = changed(page); }
    }
    if (call(10, base + hole * PAGE, PAGE, 3, 0) != 0) { return fail(16); }
    data[hole * PAGE + 1] = changed(hole);
    for (word page = 0; page < PAGES; ++page) {
        if (data[page * PAGE] != original(page) || data[page * PAGE + 1] != changed(page)
            || data[(page + 1) * PAGE - 1] != 0) { return fail(17); }
    }
    if (call(3, pipe[0], 0, 0, 0) != 0
        || call(11, base, PAGES * PAGE, 0, 0) != 0) { return fail(12); }
    static const char pass[] = "FORK-COW-WRITE-PASS deferred tail, live readers, parent isolated\n"
        "FORK-PARENT-PASS after reap, write around readonly hole\n";
    return call(1, 1, (word)pass, sizeof(pass) - 1, 0) == sizeof(pass) - 1 ? 0 : 13;
}
