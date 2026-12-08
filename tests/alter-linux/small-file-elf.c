/* Small ET_DYN snapshots: deferred reads, RX fixed remaps, EOF and fork/COW. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
static unsigned char header[176];
static const char path[] = "/tmp/nanami-small-file-elf.bin";
static long call(long number, word a, word b, word c, word d) {
    return linux_call(number, a, b, c, d, 0, 0);
}
static void put(word offset, word value, word bytes) {
    for (word i = 0; i < bytes; ++i) { header[offset + i] = (unsigned char)(value >> (8 * i)); }
}
#ifdef SMALL_ELF_MAP_BENCH
static word now(void) {
    word stamp[2];
    if (call(228, 1, (word)stamp, 0, 0) != 0) { return 0; }
    return stamp[0] * 1000000000UL + stamp[1];
}
static void number(word value, int newline) {
    char digits[32];
    word pos = sizeof(digits);
    if (newline) { digits[--pos] = '\n'; }
    do { digits[--pos] = '0' + value % 10; value /= 10; } while (value != 0);
    call(1, 1, (word)&digits[pos], sizeof(digits) - pos, 0);
}
#endif
int test_main(void) {
    const word sizes[] = { 8192, 12288, 32768, 65536, 131072, 262161 };
    for (word trial = 0; trial < sizeof(sizes) / sizeof(sizes[0]); ++trial) {
        const word size = sizes[trial];
        const word mapped = (size + 4095) & ~4095UL;
        const word base = 0x58000000;
        const unsigned char mark = 0x39 + trial;
        header[0] = 0x7f; header[1] = 'E'; header[2] = 'L'; header[3] = 'F';
        header[4] = 2; header[5] = 1; header[6] = 1;
        put(16, 3, 2); put(18, 62, 2); put(20, 1, 4); put(24, 4096, 8);
        put(32, 64, 8); put(52, 64, 2); put(54, 56, 2); put(56, 2, 2);
        put(64, 1, 4); put(68, 4, 4); put(96, 4096, 8); put(104, 4096, 8); put(112, 4096, 8);
        put(120, 1, 4); put(124, 5, 4); put(128, 4096, 8); put(136, 4096, 8);
        put(152, size - 4096, 8); put(160, size - 4096, 8); put(168, 4096, 8);
        const unsigned char code[] = { 0xb8, 0x2a, 0, 0, 0, 0xc3 };
        long fd = call(2, (word)path, 2 | 64 | 512, 0600, 0);
        if (fd < 0 || call(77, fd, size, 0, 0) != 0
            || call(18, fd, (word)header, sizeof(header), 0) != sizeof(header)
            || call(18, fd, (word)code, sizeof(code), 4096) != sizeof(code)
            || call(18, fd, (word)&mark, 1, size - 1) != 1
            || call(3, fd, 0, 0, 0) != 0) { return 1; }
        fd = call(2, (word)path, 0, 0, 0);
#ifdef SMALL_ELF_MAP_BENCH
        if (fd < 0) { return 20; }
        word start = now();
        for (word repeat = 0; repeat < 24; ++repeat) {
            if (linux_call(9, base, size, 1, 2 | 16, fd, 0) != base
                || linux_call(9, base + 4096, mapped - 4096, 5, 2 | 16, fd, 4096) != base + 4096
                || ((int (*)(void))(base + 4096))() != 42
                || call(11, base, mapped, 0, 0) != 0) { return 21; }
        }
        word finish = now();
        if (start == 0 || finish < start) { return 22; }
        static const char name[] = "SMALL-ELF-MAP-BENCH bytes=";
        call(1, 1, (word)name, sizeof(name) - 1, 0);
        number(size, 0);
        call(1, 1, (word)" ns=", 4, 0);
        number(finish - start, 1);
#endif
        if (fd < 0 || linux_call(9, base, size, 1, 2 | 16, fd, 0) != base) { return 2; }
        volatile unsigned char *bytes = (void *)base;
        if (bytes[0] != 0x7f || bytes[56] != 2) { return 3; }
        // Even trials reuse the original extent before fork can invalidate
        // its remap proof. Odd trials fork while the tail is still cold.
        if ((trial & 1) == 0
            && linux_call(9, base + 4096, mapped - 4096, 5, 2 | 16, fd, 4096) != base + 4096) { return 18; }
        long child = call(57, 0, 0, 0, 0);
        if (child < 0) { return 4; }
        if (child == 0) {
            call(60, bytes[size - 1] == mark ? 0 : 5, 0, 0, 0);
            return 6;
        }
        int status = -1;
        if (call(61, child, (word)&status, 0, 0) != child || status != 0) { return 7; }
        if ((trial & 1) != 0
            && linux_call(9, base + 4096, mapped - 4096, 5, 2 | 16, fd, 4096) != base + 4096) { return 8; }
        if (((int (*)(void))(base + 4096))() != 42) { return 19; }
        if (call(3, fd, 0, 0, 0) != 0 || call(87, (word)path, 0, 0, 0) != 0) { return 9; }
        if (bytes[size - 1] != mark || bytes[4096 + 17] != 0) { return 10; }
        for (word offset = size; offset < mapped; ++offset) {
            if (bytes[offset] != 0) { return 11; }
        }
        if (call(10, base + 4096, 4096, 3, 0) != 0) { return 12; }
        bytes[4096 + 17] = 0x5a;
        child = call(57, 0, 0, 0, 0);
        if (child < 0) { return 13; }
        if (child == 0) {
            bytes[4096 + 17] = 0xa5;
            call(60, bytes[4096 + 17] == 0xa5 ? 0 : 14, 0, 0, 0);
            return 15;
        }
        status = -1;
        if (call(61, child, (word)&status, 0, 0) != child || status != 0
            || bytes[4096 + 17] != 0x5a || bytes[size - 1] != mark) { return 16; }
        if (call(11, base, mapped, 0, 0) != 0) { return 17; }
    }
    static const char pass[] = "SMALL-FILE-ELF-PASS sizes=6 cold-fork rx-remap eof private-write\n";
    return call(1, 1, (word)pass, sizeof(pass) - 1, 0) == sizeof(pass) - 1 ? 0 : 18;
}
