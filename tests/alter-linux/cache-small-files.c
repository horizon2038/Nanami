/* Exercise readonly mmap admission/fallback with distinct small files,
 * descriptor close/unlink, fork, private writes and EOF zero padding. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
static volatile unsigned char *views[48];
static long call(long n, word a, word b, word c, word d) {
    return linux_call(n, a, b, c, d, 0, 0);
}
int test_main(void) {
    const word size = 32768 + 17;
    const word mapped = (size + 4095) & ~4095UL;
    char path[] = "/tmp/nanami-cache-small-00";
    for (word i = 0; i < 48; ++i) {
        path[sizeof(path) - 3] = (char)('0' + i / 10);
        path[sizeof(path) - 2] = (char)('0' + i % 10);
        long fd = call(2, (word)path, 2 | 64 | 512, 0600, 0);
        if (fd < 0 || call(77, fd, size, 0, 0) != 0) { return 1; }
        unsigned char first = (unsigned char)(i + 1);
        unsigned char last = (unsigned char)(0xa0 + i);
        if (call(18, fd, (word)&first, 1, 0) != 1
            || call(18, fd, (word)&last, 1, size - 1) != 1) { return 2; }
        long base = linux_call(9, 0, size, 1, 2, fd, 0);
        if (base < 0) { return 3; }
        views[i] = (void *)base;
        if (call(3, fd, 0, 0, 0) != 0 || call(87, (word)path, 0, 0, 0) != 0) { return 4; }
    }
    for (word i = 0; i < 48; ++i) {
        if (views[i][0] != i + 1 || views[i][size - 1] != 0xa0 + i
            || views[i][12293] != 0 || views[i][size] != 0 || views[i][mapped - 1] != 0) { return 5; }
    }
    long child = call(57, 0, 0, 0, 0);
    if (child < 0) { return 6; }
    if (child == 0) {
        for (word i = 0; i < 48; ++i) {
            if (views[i][0] != i + 1 || views[i][size - 1] != 0xa0 + i) {
                call(60, 7, 0, 0, 0);
                return 8;
            }
        }
        if (call(10, (word)views[35], 4096, 3, 0) != 0) {
            call(60, 9, 0, 0, 0);
            return 10;
        }
        views[35][0] = 0x75;
        call(60, views[35][0] == 0x75 ? 0 : 11, 0, 0, 0);
        return 12;
    }
    int status = -1;
    if (call(61, child, (word)&status, 0, 0) != child || status != 0
        || views[35][0] != 36) { return 13; }
    if (call(10, (word)views[10], 4096, 3, 0) != 0) { return 14; }
    views[10][0] = 0xe7;
    if (views[10][0] != 0xe7 || views[9][0] != 10 || views[11][0] != 12) { return 15; }
    for (word i = 0; i < 48; ++i) {
        if (call(11, (word)views[i], mapped, 0, 0) != 0) { return 16; }
    }
    static const char pass[] = "SMALL-CACHE-PASS\n";
    return call(1, 1, (word)pass, sizeof(pass) - 1, 0) == sizeof(pass) - 1 ? 0 : 17;
}
