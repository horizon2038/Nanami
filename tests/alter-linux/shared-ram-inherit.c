/* Native fork/coherence/protection check; elapsed times are not CPU time. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
static long call(long n, word a, word b, word c) {
    return linux_call(n, a, b, c, 0, 0, 0);
}
static void text(const char *s, word n) { call(1, 1, (word)s, n); }
#define TEXT(s) text(s, sizeof(s) - 1)
static void number(word value) {
    char bytes[24]; word count = 0;
    do { bytes[count++] = '0' + value % 10; value /= 10; } while (value != 0);
    for (word i = 0; i < count / 2; ++i) {
        char saved = bytes[i]; bytes[i] = bytes[count - i - 1]; bytes[count - i - 1] = saved;
    }
    text(bytes, count);
}
static word now(void) {
    word stamp[2] = {0, 0};
    if (call(228, 1, (word)stamp, 0) != 0) { return 0; }
    return stamp[0] * 1000000000UL + stamp[1];
}
static int waited(long child, int expected) {
    int status = -1;
    if (call(61, child, (word)&status, 0) != child) { return 0; }
    if (expected == 0) { return status == 0; }
    return (status & 127) == expected && (status & 0xff00) == 0;
}
static int trial(word size, int fault_check) {
    long id = call(29, 0, size, 0600);
    if (id < 0) { return 0; }
    long first = call(30, id, 0, 0);
    long second = call(30, id, 0, 010000);
    if (first < 0 || second < 0) { return 0; }
    volatile unsigned char *a = (volatile unsigned char *)first;
    volatile unsigned char *b = (volatile unsigned char *)second;
    word rounded = (size + 4095) & ~4095UL;
    for (word i = 0; i < rounded; ++i) {
        if (a[i] != 0 || b[i] != 0) { return 0; }
    }
    for (word i = 0; i < size; i += 4096) { a[i] = 1 + i / 4096 % 251; }
    a[size - 1] = 0xdb;
    if (rounded >= 8 * 4096) {
        if (call(10, first + 2 * 4096, 4096, 1) != 0
            || call(10, first + 5 * 4096, 4096, 0) != 0
            || call(10, first + 6 * 4096, 4096, 5) != 0) { return 0; }
    }
    word before = now();
    long child = call(57, 0, 0, 0);
    if (child < 0) { return 0; }
    if (child == 0) {
        int good = b[size - 1] == 0xdb;
        for (word i = 0; i < size; i += 4096) {
            if (i != size - 1 && b[i] != 1 + i / 4096 % 251) { good = 0; }
        }
        for (word i = size; i < rounded; ++i) {
            if (b[i] != 0) { good = 0; }
        }
        a[0] = 0xa5; a[size - 1] = 0xe7;
        good = good && b[0] == 0xa5 && b[size - 1] == 0xe7;
        call(60, good ? 0 : 1, 0, 0);
        return 0;
    }
    word forked = now();
    if (before == 0 || forked < before || !waited(child, 0)
        || a[0] != 0xa5 || b[0] != 0xa5 || b[size - 1] != 0xe7) { return 0; }
    word finished = now();
    if (finished < forked) { return 0; }
    if (fault_check) {
        child = call(57, 0, 0, 0);
        if (child < 0) { return 0; }
        if (child == 0) { b[0] = 0; call(60, 1, 0, 0); return 0; }
        if (!waited(child, 11) || b[0] != 0xa5) { return 0; }
        child = call(57, 0, 0, 0);
        if (child < 0) { return 0; }
        if (child == 0) { unsigned char value = a[5 * 4096]; call(60, value, 0, 0); return 0; }
        if (!waited(child, 11)) { return 0; }
    }
    if (call(31, id, 0, 0) != 0 || call(67, first, 0, 0) != 0
        || b[size - 1] != 0xe7 || call(67, second, 0, 0) != 0) { return 0; }
    TEXT("SHARED-INHERIT bytes="); number(size);
    TEXT(" fork_ns="); number(forked - before);
    TEXT(" wait_ns="); number(finished - forked); TEXT("\n");
    return 1;
}
/* Sealed shared memfds are faulted in on demand. Include an offset,
 * gaps, a singleton and a protection change crossing page 17 of a run. */
static int sparse_trial(void) {
    const word page = 4096, bytes = 32 * 1024 * 1024, offset = 3 * page;
    long fd = call(319, (word)"sparse-inherit", 2, 0);
    if (fd < 0 || call(77, fd, offset + bytes, 0) != 0
        || call(72, fd, 1033, 7) != 0) { return 0; }
    long base = linux_call(9, 0, bytes, 3, 1, fd, offset);
    if (base < 0 || call(3, fd, 0, 0) != 0) { return 0; }
    volatile unsigned char *a = (volatile unsigned char *)base;
    /* Bound RAM read-ahead at the end of each short run. */
    if (call(10, base + 42 * page, page, 0) != 0
        || call(10, base + 100 * page, page, 0) != 0) { return 0; }
    for (word i = 5; i < 42; ++i) { a[i * page] = i; }
    a[99 * page] = 0xab;
    for (word i = 0; i < 25; ++i) { a[bytes - (25 - i) * page] = 99 + i; }
    if (call(10, base + 21 * page, 3 * page, 1) != 0) { return 0; }
    word before = now();
    long child = call(57, 0, 0, 0);
    if (child < 0) { return 0; }
    if (child == 0) {
        int good = a[99 * page] == 0xab && a[101 * page] == 0;
        for (word i = 5; i < 42; ++i) {
            if (a[i * page] != i) { good = 0; }
        }
        for (word i = 0; i < 25; ++i) {
            if (a[bytes - (25 - i) * page] != 99 + i) { good = 0; }
        }
        a[20 * page] = 0x21; a[24 * page] = 0x25;
        a[101 * page] = 0xbe; a[bytes - 1] = 0xef;
        call(60, good ? 0 : 1, 0, 0);
        return 0;
    }
    word forked = now();
    if (before == 0 || forked < before || !waited(child, 0)
        || a[20 * page] != 0x21 || a[24 * page] != 0x25
        || a[101 * page] != 0xbe || a[bytes - 1] != 0xef) { return 0; }
    child = call(57, 0, 0, 0);
    if (child < 0) { return 0; }
    if (child == 0) { a[22 * page] = 0; call(60, 1, 0, 0); return 0; }
    if (!waited(child, 11) || a[22 * page] != 22
        || call(11, base, bytes, 0) != 0) { return 0; }
    TEXT("SPARSE-INHERIT pages=63 fork_ns="); number(forked - before); TEXT("\n");
    return 1;
}
int test_main(void) {
    if (!sparse_trial()) { TEXT("SPARSE-INHERIT-FAIL\n"); return 1; }
    if (!trial(17, 0) || !trial(17 * 4096 + 17, 0)) {
        TEXT("SHARED-INHERIT-FAIL\n"); return 1;
    }
    for (word i = 0; i < 3; ++i) {
        if (!trial(4 * 1024 * 1024 + 17, i == 0)) {
            TEXT("SHARED-INHERIT-FAIL\n"); return 1;
        }
    }
    TEXT("SHARED-INHERIT-PASS\n"); return 0;
}
