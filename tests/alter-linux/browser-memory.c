/* Freestanding x86-64 guest. Tests storage probes and VM lock lifetime. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
static long call(long n, word a, word b, word c, word d) {
    return linux_call(n, a, b, c, d, 0, 0);
}

int test_main(void) {
    const word path = (word)"/etc/passwd";
    const word name = (word)"user.nanami";
    unsigned char output = 0x57;
    if (call(191, path, name, (word)&output, 1) != -95 || output != 0x57) return 1;
    if (call(192, path, name, 0, 0) != -95) return 2;
    if (call(191, (word)"/tmp/no-nanami-attr", name, 0, 0) != -2) return 3;
    if (call(191, path, 0, 0, 0) != -14 || call(191, path, (word)"", 0, 0) != -34) return 4;
    if (call(193, -1, name, 0, 0) != -9) return 5;
    long fd = call(2, path, 0, 0, 0);
    if (fd < 0 || call(193, fd, name, 0, 0) != -95 || call(3, fd, 0, 0, 0)) return 6;

    const word length = 4096 * 3;
    long region = linux_call(9, 0, length, 3, 0x22, -1, 0);
    if (region < 0) return 7;
    word page = region;
    if (call(28, page, length, 4, 0) || call(149, page + 17, 4096, 0, 0)) return 8;
    unsigned char resident[3] = {0};
    if (call(27, page, length, (word)resident, 0) || !resident[0] || !resident[1]) return 9;
    if (call(149, page, 4096, 0, 0) || call(28, page, 4096, 4, 0) != -22) return 10;
    long child = call(57, 0, 0, 0, 0);
    if (child < 0) return 11;
    if (child == 0) {
        call(60, call(28, page, 4096, 4, 0) != 0, 0, 0, 0);
        return 12;
    }
    int status = -1;
    if (call(61, child, (word)&status, 0, 0) != child || status) return 13;
    if (call(150, page + 10, 1, 0, 0) || call(28, page, 4096, 4, 0)) return 14;
    if (call(28, page + 4096, 4096, 4, 0) != -22) return 15;
    if (call(11, page, length, 0, 0) || call(149, page, length, 0, 0) != -12) return 16;
    if (linux_call(9, page, length, 3, 0x32, -1, 0) != region
        || call(28, page, length, 4, 0) || call(11, page, length, 0, 0)) return 17;
    const char pass[] = "BROWSER-MEMORY-PASS\n";
    call(1, 1, (word)pass, sizeof(pass)-1, 0);
    return 0;
}
