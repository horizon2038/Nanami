/* Native shared-RAM lifetime/coherence regression. Integer-only, no libc. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
static long call(long n, word a, word b, word c) {
    return linux_call(n, a, b, c, 0, 0, 0);
}
#define PAGE 4096UL
#define TEXT(s) call(1, 1, (word)(s), sizeof(s) - 1)
static int trial(word size) {
    long fd = call(319, (word)"page-span-regression", 2, 0);
    if (fd < 0 || call(77, fd, size, 0) != 0) { return 0; }
    word bytes = (size + PAGE - 1) & ~(PAGE - 1);
    long first = linux_call(9, 0, bytes, 3, 1, fd, 0);
    long second = linux_call(9, 0, bytes, 3, 1, fd, 0);
    if (first < 0 || second < 0) { return 0; }
    volatile unsigned char *a = (volatile unsigned char *)first;
    volatile unsigned char *b = (volatile unsigned char *)second;
    for (word i = 0; i < bytes; ++i) {
        if (a[i] != 0 || b[i] != 0) { return 0; }
    }
    for (word i = 0; i < size; i += PAGE) {
        a[i] = 1 + i / PAGE % 251;
        if (b[i] != a[i]) { return 0; }
    }
    a[size - 1] = 0xdb;
    if (b[size - 1] != 0xdb) { return 0; }
    for (word i = size; i < bytes; ++i) {
        if (b[i] != 0) { return 0; }
    }
    if (bytes > 2 * PAGE) {
        word middle = bytes / PAGE / 2 * PAGE;
        if (call(11, first + middle, PAGE, 0) != 0) { return 0; }
        b[middle] = 0xa5;
        if (b[middle] != 0xa5 || b[0] != a[0]) { return 0; }
    }
    if (call(77, fd, 3, 0) != 0 || call(77, fd, size, 0) != 0) { return 0; }
    for (word i = 3; i < bytes; ++i) {
        if (b[i] != 0) { return 0; }
    }
    long child = call(57, 0, 0, 0);
    if (child < 0) { return 0; }
    if (child == 0) {
        b[0] = 0x73;
        call(60, a[0] == 0x73 ? 0 : 1, 0, 0);
        return 0;
    }
    int status = -1;
    if (call(61, child, (word)&status, 0) != child || status != 0 || b[0] != 0x73) { return 0; }
    if (call(3, fd, 0, 0) != 0 || call(11, first, bytes, 0) != 0) { return 0; }
    b[size - 1] = 0xef;
    if (b[size - 1] != 0xef || call(11, second, bytes, 0) != 0) { return 0; }
    return 1;
}
static int reuse_trial(void) {
    const word bytes = 37 * PAGE;
    for (word round = 0; round < 4; ++round) {
        long fd = call(319, (word)"page-reuse-regression", 2, 0);
        if (fd < 0 || call(77, fd, bytes - 17, 0) != 0) { return 0; }
        long first = linux_call(9, 0, bytes, 3, 1, fd, 0);
        long second = linux_call(9, 0, bytes, 3, 1, fd, 0);
        if (first < 0 || second < 0 || call(3, fd, 0, 0) != 0) { return 0; }
        volatile unsigned char *a = (volatile unsigned char *)first;
        volatile unsigned char *b = (volatile unsigned char *)second;
        for (word i = 0; i < bytes; ++i) {
            if (a[i] != 0 || b[i] != 0) { return 0; }
            a[i] = 1 + (i + round) % 251;
            if (b[i] != a[i]) { return 0; }
        }
        if (call(11, first, bytes, 0) != 0) { return 0; }
        for (word i = 0; i < bytes; ++i) {
            if (b[i] != 1 + (i + round) % 251) { return 0; }
        }
        if (call(11, second, bytes, 0) != 0) { return 0; }
    }
    return 1;
}
int test_main(void) {
    const word sizes[] = {17, 17 * PAGE + 17, 4 * 1024 * 1024 + 17};
    for (word i = 0; i < sizeof(sizes) / sizeof(sizes[0]); ++i) {
        if (!trial(sizes[i])) { TEXT("MEMFD-PAGE-SPANS-FAIL\n"); return 1; }
    }
    if (!reuse_trial()) { TEXT("MEMFD-PAGE-REUSE-FAIL\n"); return 1; }
    TEXT("MEMFD-PAGE-REUSE-PASS\n");
    TEXT("MEMFD-PAGE-SPANS-PASS\n");
    return 0;
}
