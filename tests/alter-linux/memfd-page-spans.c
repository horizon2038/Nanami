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
static int copy_lease_trial(void) {
    long fd = call(319, (word)"unmap-copy-regression", 2, 0);
    if (fd < 0 || call(77, fd, 3 * PAGE, 0) != 0) { return 0; }
    long shared = linux_call(9, 0, 3 * PAGE, 3, 1, fd, 0);
    long peer = linux_call(9, 0, 3 * PAGE, 3, 1, fd, 0);
    long buffers = linux_call(9, 0, 2 * PAGE, 3, 0x22, -1, 0);
    if (shared < 0 || peer < 0 || buffers < 0) { return 0; }
    volatile unsigned char *input = (volatile unsigned char *)buffers;
    volatile unsigned char *output = input + PAGE;
    for (word round = 0; round < 32; ++round) {
        for (word i = 0; i < 64; ++i) { input[i] = (round + i) % 251; }
        /* Warm copy-in/copy-out leases on unrelated private buffers. */
        if (linux_call(18, fd, buffers, 64, 0, 0, 0) != 64
            || linux_call(17, fd, buffers + PAGE, 64, 0, 0, 0) != 64) { return 0; }
        for (word i = 0; i < 64; ++i) {
            if (output[i] != input[i]) { return 0; }
        }
        /* Also warm leases on the shared page which must NOT survive. */
        word middle = shared + PAGE;
        if (linux_call(17, fd, middle, 64, 0, 0, 0) != 64
            || linux_call(18, fd, middle, 64, 0, 0, 0) != 64
            || call(228, 1, buffers + PAGE + 128, 0) != 0
            || call(228, 1, middle + 128, 0) != 0) { return 0; }
        volatile unsigned char *other = (volatile unsigned char *)(peer + PAGE);
        unsigned char old_clock[16];
        for (word i = 0; i < 16; ++i) { old_clock[i] = other[128 + i]; }
        if (call(11, middle + 1, PAGE, 0) != -22
            || call(11, middle, PAGE, 0) != 0) { return 0; }
        long replacement = linux_call(9, middle, PAGE, 3, 0x32, -1, 0);
        if (replacement != (long)middle) { return 0; }
        volatile unsigned char *fresh = (volatile unsigned char *)replacement;
        for (word i = 0; i < 64; ++i) { fresh[i] = 0x80 + (round + i) % 127; }
        if (linux_call(18, fd, middle, 64, 0, 0, 0) != 64
            || linux_call(17, fd, buffers + PAGE, 64, 0, 0, 0) != 64) { return 0; }
        for (word i = 0; i < 64; ++i) {
            if (output[i] != fresh[i] || other[i] != input[i]) { return 0; }
        }
        /* A cached writable alias must also target the replacement page. */
        if (linux_call(17, fd, middle, 64, 0, 0, 0) != 64) { return 0; }
        for (word i = 0; i < 64; ++i) {
            if (fresh[i] != output[i] || other[i] != input[i]) { return 0; }
        }
        if (call(228, 1, middle + 128, 0) != 0) { return 0; }
        for (word i = 0; i < 16; ++i) {
            if (other[128 + i] != old_clock[i]) { return 0; }
        }
        if (call(11, middle, PAGE, 0) != 0
            || linux_call(9, middle, PAGE, 3, 0x11, fd, PAGE) != (long)middle) { return 0; }
    }
    if (call(3, fd, 0, 0) != 0 || call(11, shared, 3 * PAGE, 0) != 0
        || call(11, peer, 3 * PAGE, 0) != 0 || call(11, buffers, 2 * PAGE, 0) != 0) { return 0; }
    return 1;
}
static int fault_lease_trial(void) {
    long fd = call(319, (word)"fault-copy-regression", 2, 0);
    long buffers = linux_call(9, 0, 2 * PAGE, 3, 0x22, -1, 0);
    if (fd < 0 || buffers < 0 || call(77, fd, PAGE, 0) != 0) { return 0; }
    volatile unsigned char *input = (volatile unsigned char *)buffers;
    volatile unsigned char *output = input + PAGE;
    /* Less than a huge leaf, but large enough for shared-zero COW backing. */
    const word pages = 257;
    for (word round = 0; round < 4; ++round) {
        long area = linux_call(9, 0, pages * PAGE, 3, 0x22, -1, 0);
        if (area < 0) { return 0; }
        volatile unsigned char *cow = (volatile unsigned char *)area;
        for (word page = 0; page < pages; ++page) {
            for (word i = 0; i < 64; ++i) { input[i] = (page + round + i) % 251; }
            if (linux_call(18, fd, buffers, 64, 0, 0, 0) != 64
                || call(228, 1, buffers + PAGE + 128, 0) != 0) { return 0; }
            if (cow[page * PAGE] != 0) { return 0; }
            cow[page * PAGE] = 1 + (page + round) % 251;
            if (linux_call(17, fd, buffers + PAGE, 64, 0, 0, 0) != 64
                || call(228, 1, buffers + PAGE + 128, 0) != 0) { return 0; }
            for (word i = 0; i < 64; ++i) {
                if (output[i] != input[i]) { return 0; }
            }
        }
        for (word page = 0; page < pages; ++page) {
            if (cow[page * PAGE] != 1 + (page + round) % 251) { return 0; }
            for (word i = 1; i < PAGE; ++i) {
                if (cow[page * PAGE + i] != 0) { return 0; }
            }
        }
        if (call(11, area, pages * PAGE, 0) != 0) { return 0; }
    }
    if (call(3, fd, 0, 0) != 0 || call(11, buffers, 2 * PAGE, 0) != 0) { return 0; }
    return 1;
}
int test_main(void) {
    const word sizes[] = {17, 17 * PAGE + 17, 4 * 1024 * 1024 + 17};
    for (word i = 0; i < sizeof(sizes) / sizeof(sizes[0]); ++i) {
        if (!trial(sizes[i])) { TEXT("MEMFD-PAGE-SPANS-FAIL\n"); return 1; }
    }
    if (!reuse_trial()) { TEXT("MEMFD-PAGE-REUSE-FAIL\n"); return 1; }
    if (!copy_lease_trial()) { TEXT("MEMFD-UNMAP-COPY-FAIL\n"); return 1; }
    if (!fault_lease_trial()) { TEXT("COW-FAULT-COPY-FAIL\n"); return 1; }
    TEXT("COW-FAULT-COPY-PASS\n");
    TEXT("MEMFD-UNMAP-COPY-PASS\n");
    TEXT("MEMFD-PAGE-REUSE-PASS\n");
    TEXT("MEMFD-PAGE-SPANS-PASS\n");
    return 0;
}
