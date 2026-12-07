/* Integer-only Linux ABI: initialized deferred ELF backing survives fixed R
 * remap, descriptor close/unlink, unread fork faults and private write upgrade. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
static unsigned char header[176];
static const char path[] = "/tmp/nanami-deferred-read-remap.bin";
static void put(word offset, word value, word bytes) {
    for (word i = 0; i < bytes; ++i) { header[offset + i] = (unsigned char)(value >> (i * 8)); }
}
static long call(long number, word a, word b, word c, word d) {
    return linux_call(number, a, b, c, d, 0, 0);
}
int test_main(void) {
    const word size = 32UL * 1024 * 1024 + 17;
    const word mapped = (size + 4095) & ~4095UL;
    const word offsets[] = { 2UL * 1024 * 1024 + 17, 16UL * 1024 * 1024 + 23, size - 1 };
    const unsigned char values[] = { 0x39, 0x7a, 0xb3 };
    header[0] = 0x7f; header[1] = 'E'; header[2] = 'L'; header[3] = 'F';
    header[4] = 2; header[5] = 1; header[6] = 1;
    put(16, 3, 2); put(18, 62, 2); put(20, 1, 4); put(24, 4096, 8);
    put(32, 64, 8); put(52, 64, 2); put(54, 56, 2); put(56, 2, 2);
    put(64, 1, 4); put(68, 4, 4); put(96, 4096, 8); put(104, 4096, 8); put(112, 4096, 8);
    put(120, 1, 4); put(124, 5, 4); put(128, 4096, 8); put(136, 4096, 8);
    put(152, size - 4096, 8); put(160, size - 4096, 8); put(168, 4096, 8);
    long fd = call(2, (word)path, 2 | 64 | 512, 0600, 0);
    if (fd < 0) { return 1; }
    if (call(77, fd, size, 0, 0) != 0 || call(18, fd, (word)header, sizeof(header), 0) != sizeof(header)) { return 2; }
    for (word i = 0; i < 3; ++i) {
        if (call(18, fd, (word)&values[i], 1, offsets[i]) != 1) { return 3; }
    }
    if (call(3, fd, 0, 0, 0) != 0) { return 4; }
    fd = call(2, (word)path, 0, 0, 0);
    if (fd < 0) { return 5; }
    long base = linux_call(9, 0, size, 1, 2, fd, 0);
    if (base < 0) { return 6; }
    if (linux_call(9, base, size, 1, 2 | 16, fd, 0) != base) { return 7; }
    if (call(3, fd, 0, 0, 0) != 0 || call(87, (word)path, 0, 0, 0) != 0) { return 8; }
    volatile unsigned char *bytes = (void *)base;
    for (word i = 0; i < 3; ++i) {
        if (bytes[offsets[i]] != values[i]) { return 9; }
    }
    if (bytes[5UL * 1024 * 1024 + 37] != 0 || bytes[size] != 0 || bytes[mapped - 1] != 0) { return 10; }
    long child = call(57, 0, 0, 0, 0);
    if (child < 0) { return 11; }
    if (child == 0) {
        /* This cluster was never touched by the parent before fork. */
        call(60, bytes[24UL * 1024 * 1024 + 31] == 0 ? 0 : 12, 0, 0, 0);
        return 13;
    }
    int status = -1;
    if (call(61, child, (word)&status, 0, 0) != child || status != 0) { return 14; }
    const word writable = 12UL * 1024 * 1024;
    if (call(10, base + writable, 4096, 3, 0) != 0) { return 15; }
    bytes[writable] = 0x5a;
    if (bytes[writable] != 0x5a || bytes[offsets[1]] != values[1]) { return 16; }
    if (call(11, base, mapped, 0, 0) != 0) { return 17; }
    static const char pass[] = "DEFERRED-REMAP-PASS\n";
    return call(1, 1, (word)pass, sizeof(pass) - 1, 0) == sizeof(pass) - 1 ? 0 : 18;
}
