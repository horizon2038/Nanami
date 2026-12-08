/* Two independent mappers request the same cold file together. Verify both
 * mappings, untouched holes, EOF padding and cleanup without assuming order. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
static const char path[] = "/tmp/nanami-mmap-cohort.bin";
static long call(long n, word a, word b, word c, word d) {
    return linux_call(n, a, b, c, d, 0, 0);
}
int test_main(void) {
    const word size = 16UL * 1024 * 1024 + 17;
    long shared = linux_call(9, 0, 4096, 3, 0x21, (word)-1, 0);
    long fd = call(2, (word)path, 2 | 64 | 512, 0600, 0);
    unsigned char first = 0xa4, last = 0xb5;
    int ready[2], start[2];
    if (shared < 0 || fd < 0 || call(77, fd, size, 0, 0) != 0
        || call(18, fd, (word)&first, 1, 0) != 1
        || linux_call(18, fd, (word)&last, 1, size - 1, 0, 0) != 1
        || call(22, (word)ready, 0, 0, 0) != 0
        || call(22, (word)start, 0, 0, 0) != 0) { return 1; }
    volatile word *results = (void *)shared;
    long children[2];
    for (word i = 0; i < 2; ++i) {
        long child = call(57, 0, 0, 0, 0);
        if (child < 0) { return 2; }
        if (child == 0) {
            unsigned char token = 0;
            call(3, ready[0], 0, 0, 0); call(3, start[1], 0, 0, 0);
            if (call(1, ready[1], (word)&token, 1, 0) != 1
                || call(0, start[0], (word)&token, 1, 0) != 1) { call(60, 3, 0, 0, 0); return 3; }
            long address = linux_call(9, 0, size, 1, 2, fd, 0);
            int ok = 0;
            if (address >= 0) {
                volatile unsigned char *data = (void *)address;
                ok = data[0] == first && data[size - 1] == last && data[size / 2] == 0
                    && data[((size + 4095) & ~4095UL) - 1] == 0;
                ok = ok && call(11, address, size, 0, 0) == 0;
            }
            results[i] = ok ? 1 : 2;
            call(60, ok ? 0 : 4, 0, 0, 0);
            return 4;
        }
        children[i] = child;
    }
    call(3, ready[1], 0, 0, 0); call(3, start[0], 0, 0, 0);
    unsigned char tokens[2] = {0, 0};
    for (word i = 0; i < 2; ++i) {
        if (call(0, ready[0], (word)&tokens[i], 1, 0) != 1) { return 5; }
    }
    if (call(1, start[1], (word)tokens, 2, 0) != 2) { return 6; }
    for (word i = 0; i < 2; ++i) {
        int status = -1;
        if (call(61, children[i], (word)&status, 0, 0) != children[i]
            || status != 0 || results[i] != 1) { return 7; }
    }
    call(3, ready[0], 0, 0, 0); call(3, start[1], 0, 0, 0); call(3, fd, 0, 0, 0);
    if (call(11, shared, 4096, 0, 0) != 0 || call(87, (word)path, 0, 0, 0) != 0) { return 8; }
    static const char pass[] = "MMAP-COHORT-PASS mappers=2\n";
    call(1, 1, (word)pass, sizeof(pass) - 1, 0);
    return 0;
}
