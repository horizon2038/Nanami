/* Exercise DSO-shaped file mappings beyond the former 512-VMA ceiling. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
enum { PAGE = 4096, LIBRARIES = 180, FILE_BYTES = 8 * PAGE };
static unsigned char contents[FILE_BYTES];
static word bases[LIBRARIES];

static long call(long number, word a, word b, word c, word d) {
    return linux_call(number, a, b, c, d, 0, 0);
}

static int failed(long result) {
    return (word)result >= (word)-4095;
}

int test_main(void) {
    const char path[] = "/tmp/nanami-mapping-growth";
    long fd = call(2, (word)path, 0x242, 0600, 0);
    if (fd < 0) { return 10; }
    for (word i = 0; i < FILE_BYTES; i++) {
        contents[i] = (unsigned char)(i % 239);
    }
    word written = 0;
    while (written < FILE_BYTES) {
        long bytes = call(1, fd, (word)contents + written, FILE_BYTES - written, 0);
        if (bytes <= 0) { return 11; }
        written += bytes;
    }
    for (int i = 0; i < LIBRARIES; i++) {
        long base = linux_call(9, 0, FILE_BYTES, 1, 2, fd, 0);
        if (failed(base)) { return 20; }
        bases[i] = base;
        if (linux_call(9, base + PAGE, 3 * PAGE, 5, 0x12, fd, PAGE) != base + PAGE) {
            return 21;
        }
        if (linux_call(9, base + 6 * PAGE, 2 * PAGE, 3, 0x12, fd, 6 * PAGE) != base + 6 * PAGE) {
            return 22;
        }
        if (call(10, base + 6 * PAGE, PAGE, 1, 0) != 0) { return 23; }
        if (*(volatile unsigned char *)(base + PAGE) != contents[PAGE]
            || *(volatile unsigned char *)(base + 6 * PAGE) != contents[6 * PAGE]) {
            return 24;
        }
        *(volatile unsigned char *)(base + 7 * PAGE) = (unsigned char)i;
    }
    long child = call(57, 0, 0, 0, 0);
    if (child == 0) {
        for (int i = 0; i < LIBRARIES; i++) {
            if (*(volatile unsigned char *)(bases[i] + 7 * PAGE) != (unsigned char)i) {
                return 30;
            }
            *(volatile unsigned char *)(bases[i] + 7 * PAGE) = 255;
        }
        return 0;
    }
    int status = -1;
    if (child < 0 || call(61, child, (word)&status, 0, 0) != child || status != 0) {
        return 31;
    }
    for (int i = 0; i < LIBRARIES; i++) {
        if (*(volatile unsigned char *)(bases[i] + 7 * PAGE) != (unsigned char)i) {
            return 32;
        }
        if (call(11, bases[i], FILE_BYTES, 0, 0) != 0) { return 33; }
    }
    if (call(17, fd, (word)contents, PAGE, 7 * PAGE) != PAGE
        || contents[0] != (unsigned char)((7 * PAGE) % 239)) {
        return 34;
    }
    if (call(3, fd, 0, 0, 0) != 0 || call(87, (word)path, 0, 0, 0) != 0) {
        return 35;
    }
    const char pass[] = "MAPPING-GROWTH-PASS\n";
    call(1, 1, (word)pass, sizeof(pass) - 1, 0);
    return 0;
}
