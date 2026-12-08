/* Integer-only native ownership/coherence check, not a CPU benchmark. */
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
static int trial(word size) {
    long id = call(29, 0, size, 0600);
    if (id < 0) { return 0; }
    word before = now();
    long first = call(30, id, 0, 0);
    word attached = now();
    if (before == 0 || attached < before || first < 0) { return 0; }
    word attach_ns = attached - before;
    volatile unsigned char *a = (volatile unsigned char *)first;
    word rounded = (size + 4095) & ~4095UL;
    for (word i = 0; i < rounded; ++i) {
        if (a[i] != 0) { return 0; }
    }
    for (word i = 0; i < size; i += 4096) { a[i] = 1 + i / 4096 % 251; }
    a[size - 1] = 0xdb;
    long second = call(30, id, 0, 010000);
    if (second < 0) { return 0; }
    volatile unsigned char *b = (volatile unsigned char *)second;
    for (word i = 0; i < size; i += 4096) {
        if (i != size - 1 && b[i] != 1 + i / 4096 % 251) { return 0; }
    }
    if (b[size - 1] != 0xdb) { return 0; }
    for (word i = size; i < rounded; ++i) {
        if (b[i] != 0) { return 0; }
    }
    if (size < 65536) {
        long child = call(57, 0, 0, 0);
        if (child < 0) { return 0; }
        if (child == 0) {
            a[0] = 0xa5;
            call(60, b[0] == 0xa5 ? 0 : 1, 0, 0);
            return 0;
        }
        int status = -1;
        if (call(61, child, (word)&status, 0) != child || status != 0 || b[0] != 0xa5) { return 0; }
    }
    // Removed segments retain the same pages until their last attachment exits.
    if (call(31, id, 0, 0) != 0 || call(67, first, 0, 0) != 0 || b[size - 1] != 0xdb) { return 0; }
    before = now();
    if (call(67, second, 0, 0) != 0) { return 0; }
    word detached = now();
    if (before == 0 || detached < before) { return 0; }
    TEXT("SYSV-CONSTRUCTOR bytes="); number(size);
    TEXT(" first_attach_ns="); number(attach_ns);
    TEXT(" detach_ns="); number(detached - before); TEXT("\n");
    return 1;
}
int test_main(void) {
    const word sizes[] = {17, 17 * 4096 + 17, 4 * 1024 * 1024 + 17};
    for (word i = 0; i < sizeof(sizes) / sizeof(sizes[0]); ++i) {
        if (!trial(sizes[i])) { TEXT("SYSV-CONSTRUCTOR-FAIL\n"); return 1; }
    }
    TEXT("SYSV-CONSTRUCTOR-PASS\n"); return 0;
}
