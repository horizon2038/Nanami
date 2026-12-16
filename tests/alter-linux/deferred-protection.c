/* File-snapshot protection: cold logical-only tails, rollback-independent COW. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
static unsigned char header[176];
static long call(long n, word a, word b, word c, word d) {
    return linux_call(n, a, b, c, d, 0, 0);
}
static void put(word offset, word value, word bytes) {
    for (word i = 0; i < bytes; ++i) { header[offset + i] = value >> (8 * i); }
}
static word now(void) {
    word time[2];
    if (call(228, 1, (word)time, 0, 0) != 0) { return 0; }
    return time[0] * 1000000000UL + time[1];
}
static void number(word value) {
    char bytes[32];
    word pos = sizeof(bytes);
    do { bytes[--pos] = '0' + value % 10; value /= 10; } while (value != 0);
    call(1, 1, (word)(bytes + pos), sizeof(bytes) - pos, 0);
}
int test_main(void) {
    const char *path = "/tmp/nanami-deferred-protection.bin";
    const word sizes[] = {8UL * 1024 * 1024 + 17, 24UL * 1024 * 1024 + 17,
#ifdef NANAMI_LARGE_EXECUTABLE
        65UL * 1024 * 1024 + 17,
#endif
    };
    for (word trial = 0; trial < sizeof(sizes) / sizeof(sizes[0]); ++trial) {
        const word size = sizes[trial];
        const word mapped = (size + 4095) & ~4095UL;
        word base = 0x68000000;
        const int executable = size > 64UL * 1024 * 1024;
        unsigned char mark = 0x59 + trial;
        const unsigned char code[] = {0xb8, 42, 0, 0, 0, 0xc3};
        header[0] = 0x7f; header[1] = 'E'; header[2] = 'L'; header[3] = 'F';
        header[4] = 2; header[5] = 1; header[6] = 1;
        put(16, 3, 2); put(18, 62, 2); put(20, 1, 4); put(24, 4096, 8);
        put(32, 64, 8); put(52, 64, 2); put(54, 56, 2); put(56, 2, 2);
        put(64, 1, 4); put(68, 4, 4); put(96, 4096, 8); put(104, 4096, 8); put(112, 4096, 8);
        put(120, 1, 4); put(124, 5, 4); put(128, 4096, 8); put(136, 4096, 8);
        put(152, size - 4096, 8); put(160, size - 4096, 8); put(168, 4096, 8);
        long fd = call(2, (word)path, 2 | 64 | 512, 0600, 0);
        if (fd < 0 || call(77, fd, size, 0, 0) != 0
            || call(18, fd, (word)header, sizeof(header), 0) != sizeof(header)
            || call(18, fd, (word)code, sizeof(code), 4096) != sizeof(code)
            || (executable && call(18, fd, (word)code, sizeof(code), size - 17) != sizeof(code))
            || call(18, fd, (word)&mark, 1, size - 1) != 1
            || call(3, fd, 0, 0, 0) != 0) { return 1; }
        fd = call(2, (word)path, 0, 0, 0);
        if (fd < 0) { return 2; }
        if (executable) {
            long address = linux_call(9, 0, size, 5, 2, fd, 0);
            if (address <= 0) { return 2; }
            base = (word)address;
            // Fetch an instruction on the last page before any data read
            // or mprotect can populate that part of the executable.
            if (((int (*)(void))(base + size - 17))() != 42) { return 14; }
        } else if (linux_call(9, base, size, 1, 2 | 16, fd, 0) != (long)base) { return 2; }
        volatile unsigned char *data = (void *)base;
        if (data[0] != 0x7f || data[56] != 2) { return 3; }
        if (!executable) {
            // Reinstall a cold read-only segment from the same file before
            // touching it. Read the last page through kernel copyin first.
            const word offset = mapped - 8192;
            if (linux_call(9, base + offset, 8192, 1, 2 | 16, fd, offset)
                != (long)(base + offset)) { return 15; }
            int pipefd[2];
            unsigned char seen = 0;
            if (call(22, (word)pipefd, 0, 0, 0) != 0
                || call(1, pipefd[1], base + size - 1, 1, 0) != 1
                || call(0, pipefd[0], (word)&seen, 1, 0) != 1
                || call(3, pipefd[0], 0, 0, 0) || call(3, pipefd[1], 0, 0, 0)
                || seen != mark || data[size - 1] != mark || data[size] != 0) { return 16; }
        }
        // Setup, file I/O, fork, faults and data checks are outside this loop.
        for (word sample = 0; sample < 3; ++sample) {
            word start = now();
            for (word repeat = 0; repeat < 16; ++repeat) {
                if (call(10, base, mapped, 5, 0) != 0 || call(10, base, mapped, 1, 0) != 0) { return 4; }
            }
            word finish = now();
            if (start == 0 || finish < start) { return 5; }
            static const char label[] = "DEFERRED-PROTECTION bytes=";
            call(1, 1, (word)label, sizeof(label) - 1, 0);
            number(size);
            call(1, 1, (word)" ns=", 4, 0);
            number(finish - start);
            call(1, 1, (word)"\n", 1, 0);
        }
        if (data[size - 1] != mark || data[8192] != 0) { return 6; }
        for (word i = size; i < mapped; ++i) {
            if (data[i] != 0) { return 7; }
        }
        if (call(10, base + 4096, 4096, 5, 0) != 0 || ((int (*)(void))(base + 4096))() != 42
            || call(3, fd, 0, 0, 0) != 0 || call(87, (word)path, 0, 0, 0) != 0) { return 8; }
        long child = call(57, 0, 0, 0, 0);
        if (child < 0) { return 9; }
        if (child == 0) {
            word tail = (base + size - 1) & ~4095UL;
            int good = call(10, tail, 4096, 3, 0) == 0;
            if (good) { data[size - 1] = 0xa5; good = data[size - 1] == 0xa5; }
            call(60, good ? 0 : 10, 0, 0, 0);
            return 11;
        }
        int status = -1;
        if (call(61, child, (word)&status, 0, 0) != child || status != 0 || data[size - 1] != mark
            || call(11, base, mapped, 0, 0) != 0) { return 12; }
    }
    static const char pass[] = "DEFERRED-PROTECTION-PASS\n";
    return call(1, 1, (word)pass, sizeof(pass) - 1, 0) == sizeof(pass) - 1 ? 0 : 13;
}
