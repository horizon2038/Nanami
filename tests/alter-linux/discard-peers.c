/* Discard an empty range, let a VM peer write it, then discard it again. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
extern long thread_start(word, word, word, word, word, int (*)(void));
enum { PAGE = 4096, PAGES = 66, STACK = 65536, DONTNEED = 4 };
static _Atomic unsigned stage, tid;
static word tls[2];
static volatile unsigned char *area;

static long call(long nr, word a, word b, word c) {
    return linux_call(nr, a, b, c, 0, 0, 0);
}
static int fail(int code) {
    call(231, code, 0, 0);
    return code;
}
static void wait_stage(unsigned expected) {
    for (word i = 0; i < 0x100000000UL; ++i) {
        if (stage == expected) { return; }
        __asm__ volatile("pause");
    }
    fail(20 + expected);
}
static int writer(void) {
    stage = 1;
    wait_stage(2);
    area[PAGE] = 0x3c;
    area[65 * PAGE - 1] = 0xd4;
    stage = 3;
    wait_stage(4);
    if (area[PAGE] || area[65 * PAGE - 1]) { return fail(11); }
    area[PAGE] = 0xb7;
    stage = 5;
    return 0;
}
int test_main(void) {
    long base = linux_call(9, 0, PAGES * PAGE, 0, 0x22, (word)-1, 0);
    long stack = linux_call(9, 0, STACK, 3, 0x22, (word)-1, 0);
    if (base <= 0 || stack <= 0) { return fail(1); }
    area = (void *)base;
    if (thread_start(0x13d0f00, stack + STACK, (word)&tid, (word)&tid,
                     (word)tls, writer) < 0) { return fail(2); }
    wait_stage(1);
    /* 64 pages after rounding. Neither the discard nor mincore should
       populate the untouched PROT_NONE reservation. */
    const word start = base + PAGE, len = 63 * PAGE + 1;
    unsigned char resident[64];
    if (call(28, start, len, DONTNEED) || call(27, start, len, (word)resident)) {
        return fail(3);
    }
    for (int i = 0; i < 64; ++i) {
        if (resident[i] & 1) { return fail(4); }
    }
    if (call(10, base, PAGES * PAGE, 3)) { return fail(5); }
    area[PAGE - 1] = 0x55;
    area[65 * PAGE] = 0xaa;
    stage = 2;
    wait_stage(3);
    if (area[PAGE] != 0x3c || area[65 * PAGE - 1] != 0xd4) { return fail(6); }
    if (call(28, start, len, DONTNEED)) { return fail(7); }
    stage = 4;
    wait_stage(5);
    for (;;) {
        unsigned current = tid;
        if (!current) { break; }
        call(202, (word)&tid, 0, current);
    }
    if (area[PAGE] != 0xb7 || area[PAGE - 1] != 0x55 || area[65 * PAGE] != 0xaa) {
        return fail(8);
    }
    if (call(28, base, 65 * PAGE, DONTNEED) || area[PAGE] || area[65 * PAGE] != 0xaa) {
        return fail(9);
    }
    if (call(11, base, PAGES * PAGE, 0) || call(11, stack, STACK, 0)) { return fail(10); }
    static const char pass[] = "DISCARD-PEERS-PASS empty, peer write, rounded discard, guards\n";
    return call(1, 1, (word)pass, sizeof(pass) - 1) == sizeof(pass) - 1 ? 0 : 12;
}
