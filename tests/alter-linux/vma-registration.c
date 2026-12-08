/* Fixed anonymous-map work; bytes/PTEs and requested permissions are identical. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
static long call(long number, word a, word b, word c, word d) {
    return linux_call(number, a, b, c, d, 0, 0);
}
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
int test_main(void) {
    const word base = 0x50000000, output = 0x60000000;
    const word counts[] = {128, 1024, 4096};
    word installed = 0;
    for (word phase = 0; phase < sizeof(counts) / sizeof(counts[0]); ++phase) {
        const word count = counts[phase];
        for (word index = installed; index < count; ++index) {
            word address = base + index * 8192;
            if (linux_call(9, address, 4096, 1, 2 | 16 | 32, -1, 0) != address) { return 1; }
        }
        installed = count;
        for (word sample = 0; sample < 3; ++sample) {
            word start = now();
            for (word index = 0; index < 128; ++index) {
                word address = output + index * 8192;
                if (linux_call(9, address, 4096, 3, 2 | 16 | 32, -1, 0) != address) { return 2; }
            }
            word finish = now();
            if (start == 0 || finish < start) { return 3; }
            static const char label[] = "VMA-REGISTRATION prefix=";
            call(1, 1, (word)label, sizeof(label) - 1, 0);
            number(count, 0);
            call(1, 1, (word)" ns=", 4, 0);
            number(finish - start, 1);
            for (word index = 0; index < 128; ++index) {
                volatile unsigned char *bytes = (void *)(output + index * 8192);
                if (bytes[0] != 0 || bytes[4095] != 0) { return 4; }
                bytes[0] = index + 1;
            }
            for (word index = 0; index < 128; ++index) {
                volatile unsigned char *bytes = (void *)(output + index * 8192);
                if (bytes[0] != index + 1) { return 5; }
            }
            // Fill a gap touching both neighbors, then split its permissions.
            // An indexed positive must keep ordinary coalescing and revocation.
            if (linux_call(9, output + 4096, 4096, 3, 2 | 16 | 32, -1, 0) != output + 4096
                || call(10, output + 4096, 4096, 1, 0) != 0
                || call(228, 1, output + 4096, 0, 0) != -14
                || call(10, output + 4096, 4096, 3, 0) != 0
                || call(228, 1, output + 4096, 0, 0) != 0) { return 6; }
            if (sample == 2) {
                long child = call(57, 0, 0, 0, 0);
                if (child < 0) { return 7; }
                if (child == 0) {
                    volatile unsigned char *bytes = (void *)output;
                    bytes[0] = 0xa5;
                    call(60, bytes[0] == 0xa5 ? 0 : 8, 0, 0, 0);
                    return 9;
                }
                int status = -1;
                if (call(61, child, (word)&status, 0, 0) != child || status != 0
                    || *(volatile unsigned char *)output != 1) { return 10; }
            }
            if (call(11, output, 128 * 8192, 0, 0) != 0) { return 11; }
        }
    }
    if (call(11, base, installed * 8192, 0, 0) != 0) { return 12; }
    static const char pass[] = "VMA-REGISTRATION-PASS batches=9 zero private fork merge protect release\n";
    return call(1, 1, (word)pass, sizeof(pass) - 1, 0) == sizeof(pass) - 1 ? 0 : 13;
}
