/* Real not-present anonymous writes after fork, with retained COW/shared bytes.
 * Wall times are a bounded native workload, not CPU or whole-browser speed. */
typedef unsigned long word;
struct stamp { long seconds, nanoseconds; };
static long call(long number, word a, word b, word c, word d, word e, word f) {
    register word r10 __asm__("r10") = d;
    register word r8 __asm__("r8") = e;
    register word r9 __asm__("r9") = f;
    long result;
    __asm__ volatile("syscall" : "=a"(result)
        : "a"(number), "D"(a), "S"(b), "d"(c), "r"(r10), "r"(r8), "r"(r9)
        : "rcx", "r11", "memory");
    return result;
}
static int output(const char *text, word bytes) {
    return call(1, 1, (word)text, bytes, 0, 0, 0) == (long)bytes;
}
static int metric(const char *label, word value) {
    char line[128], digits[24];
    word used = 0, count = 0;
    while (*label != 0) { line[used++] = *label++; }
    do { digits[count++] = '0' + value % 10; value /= 10; } while (value != 0);
    while (count != 0) { line[used++] = digits[--count]; }
    line[used++] = '\n';
    return output(line, used);
}
static word now(void) {
    struct stamp value;
    if (call(228, 1, (word)&value, 0, 0, 0, 0) != 0) { return 0; }
    return (word)value.seconds * 1000000000UL + value.nanoseconds;
}
static unsigned char pattern(word page) { return (unsigned char)(page % 251 + 1); }
static int wait_child(long child) {
    int status = -1;
    return call(61, child, (word)&status, 0, 0, 0, 0) == child && status == 0;
}
static volatile unsigned char private_byte = 0x47;

/* Time the entire lifetime separately from the untouched mmap benchmark.
 * Plain MAP_PRIVATE | MAP_ANONYMOUS must also support copyout into a hole. */
static int ordinary_mapping(void) {
    const word size = 2 * 1024 * 1024;
    for (word step = 64; step; step /= 64) {
        for (word round = 0; round < 3; ++round) {
            word start = now();
            long address = call(9, 0, size, 3, 0x22, (word)-1, 0);
            if (!start || address < 0) { return 0; }
            volatile unsigned char *bytes = (void *)address;
            for (word page = 0; page < size / 4096; page += step) {
                bytes[page * 4096] = pattern(page);
                if (bytes[page * 4096 + 4095]) { return 0; }
            }
            for (word page = 0; page < size / 4096; page += step) {
                if (bytes[page * 4096] != pattern(page)) { return 0; }
            }
            if (call(11, address, size, 0, 0, 0, 0)) { return 0; }
            word end = now();
            if (end < start || !metric(step == 1 ? "PRIVATE-DENSE-NS=" : "PRIVATE-SPARSE-NS=",
                                       end - start)) { return 0; }
        }
    }
    long base = call(9, 0, size, 3, 0x22, (word)-1, 0);
    if (base < 0) { return 0; }
    volatile unsigned char *p = (void *)base;
    /* The uname output spans two untouched pages. */
    if (call(63, base + 4095, 0, 0, 0, 0, 0) || !p[4095] || !p[4096]
        || p[4094] || p[8191] || p[size - 1]) { return 0; }
    if (call(10, base + 8192, 4096, 1, 0, 0, 0) || p[8192]
        || call(10, base + 8192, 4096, 3, 0, 0, 0)) { return 0; }
    p[8192] = 0x91;
    long child = call(57, 0, 0, 0, 0, 0, 0);
    if (child < 0) { return 0; }
    if (child == 0) {
        p[8192] = 1;
        p[size / 2] = 2;
        call(60, p[8192] == 1 && p[size / 2] == 2 ? 0 : 3, 0, 0, 0, 0, 0);
        return 0;
    }
    return wait_child(child) && p[8192] == 0x91 && p[size / 2] == 0
        && call(11, base, size, 0, 0, 0, 0) == 0;
}

int main(void) {
    if (!ordinary_mapping()) { return 22; }
    /* A real private fork installs the conservative sharing marker. Verify a
     * present COW write still detaches before testing genuinely empty pages. */
    long child = call(57, 0, 0, 0, 0, 0, 0);
    if (child < 0) { return 1; }
    if (child == 0) {
        private_byte = 0x98;
        call(60, private_byte == 0x98 ? 0 : 2, 0, 0, 0, 0, 0);
        return 2;
    }
    if (!wait_child(child) || private_byte != 0x47) { return 3; }
    const word pages = 1024, size = pages * 4096;
    for (word round = 0; round < 3; ++round) {
        long mapped = call(9, 0, size, 3, 0x4022, (word)-1, 0);
        if (mapped < 0) { return 4; }
        volatile unsigned char *data = (void *)mapped;
        word begin = now();
        if (begin == 0) { return 5; }
        for (word page = 0; page < pages; ++page) {
            /* Write FIRST: an initial read would populate an RW page before
             * the write, so would never exercise the intended write fault. */
            data[page * 4096] = pattern(page);
            if (data[page * 4096 + 123] != 0 || data[page * 4096 + 4095] != 0) { return 6; }
        }
        word end = now();
        if (end < begin || !metric("ANONYMOUS-HOLE-WRITE-NS=", end - begin)) { return 7; }
        for (word page = 0; page < pages; ++page) {
            if (data[page * 4096] != pattern(page)) { return 8; }
        }
        word protected_page = mapped + 511 * 4096;
        if (call(10, protected_page, 4096, 1, 0, 0, 0) != 0
            || data[511 * 4096] != pattern(511)
            || call(10, protected_page, 4096, 3, 0, 0, 0) != 0) { return 9; }
        child = call(57, 0, 0, 0, 0, 0, 0);
        if (child < 0) { return 10; }
        if (child == 0) {
            data[511 * 4096] = 0xa6;
            call(60, data[511 * 4096] == 0xa6 ? 0 : 11, 0, 0, 0, 0, 0);
            return 11;
        }
        if (!wait_child(child) || data[511 * 4096] != pattern(511)) { return 12; }
        long fd = call(319, (word)"anon-hole-shared", 0, 0, 0, 0, 0);
        if (fd < 0 || call(77, fd, 8192, 0, 0, 0, 0) != 0) { return 13; }
        long shared = call(9, mapped + 700 * 4096, 8192, 3, 0x11, fd, 0);
        long alias = call(9, 0, 8192, 3, 1, fd, 0);
        if (shared != mapped + 700 * 4096 || alias < 0) { return 14; }
        volatile unsigned char *first = (void *)shared, *second = (void *)alias;
        first[0] = 0xbd;
        second[8191] = 0xce;
        if (second[0] != 0xbd || first[8191] != 0xce
            || data[699 * 4096] != pattern(699) || data[702 * 4096] != pattern(702)) { return 15; }
        if (call(11, alias, 8192, 0, 0, 0, 0) != 0
            || call(3, fd, 0, 0, 0, 0, 0) != 0
            || call(11, mapped, size, 0, 0, 0, 0) != 0) { return 16; }
    }
    const word sparse_size = 256UL * 1024 * 1024 * 1024;
    long sparse = call(9, 0, sparse_size, 3, 0x4022, (word)-1, 0);
    if (sparse < 0) { return 17; }
    volatile unsigned char *data = (void *)sparse;
    word offsets[] = {0, sparse_size / 2, sparse_size - 4096};
    for (word i = 0; i < 3; ++i) {
        data[offsets[i]] = (unsigned char)(0x71 + i);
        if (data[offsets[i] + 1] != 0) { return 18; }
    }
    for (word i = 0; i < 3; ++i) {
        if (data[offsets[i]] != 0x71 + i) { return 19; }
    }
    if (call(11, sparse, sparse_size, 0, 0, 0, 0) != 0) { return 20; }
    static const char pass[] = "ANONYMOUS-HOLE-PASS writes=3072 sparse=256GiB cow=preserved shared=coherent\n";
    return output(pass, sizeof(pass) - 1) ? 0 : 21;
}
