/* Fixed work across disjoint logical VMAs; no package or default-image change. */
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
    const word base = 0x50000000, stride = 17 * 4096;
    const word counts[] = {128, 512, 1024};
    word installed = 0;
    for (word phase = 0; phase < sizeof(counts) / sizeof(counts[0]); ++phase) {
        const word count = counts[phase];
        for (word index = installed; index < count; ++index) {
            word address = base + index * stride;
            if (linux_call(9, address, 4096, 1, 2 | 16 | 32, -1, 0) != address) { return 1; }
            // Thirty-two output pages spread across all sixteen lease sets.
            // Each has a forbidden neighbor, so eight interval proofs cannot
            // hide an unbounded cold permission scan for this working set.
            if (index < 32 && linux_call(9, address + 4096, 4096, 3,
                                         2 | 16 | 32, -1, 0) != address + 4096) { return 2; }
        }
        installed = count;
        if (call(228, 1, base, 0, 0) != -14) { return 3; }
        for (word sample = 0; sample < 3; ++sample) {
            word previous = 0;
            word start = now();
            for (word repeat = 0; repeat < 4096; ++repeat) {
                volatile word *stamp = (void *)(base + (repeat % 32) * stride + 4096);
                if (call(228, 1, (word)stamp, 0, 0) != 0) { return 4; }
                word current = stamp[0] * 1000000000UL + stamp[1];
                if (current < previous || stamp[1] >= 1000000000UL) { return 5; }
                previous = current;
            }
            word finish = now();
            if (start == 0 || finish < start) { return 6; }
            static const char label[] = "PERMISSION-LOOKUPS ro-vmas=";
            call(1, 1, (word)label, sizeof(label) - 1, 0);
            number(count, 0);
            call(1, 1, (word)" ns=", 4, 0);
            number(finish - start, 1);
        }
        // Permission mutation must revoke a cached output lease/proof.
        if (call(10, base + 4096, 4096, 1, 0) != 0
            || call(228, 1, base + 4096, 0, 0) != -14
            || call(10, base + 4096, 4096, 3, 0) != 0
            || call(228, 1, base + 4096, 0, 0) != 0) { return 7; }
    }
    if (call(11, base, installed * stride, 0, 0) != 0) { return 8; }
    static const char pass[] = "PERMISSION-LOOKUPS-PASS clocks=36864 readonly-fault protect-revoke release\n";
    return call(1, 1, (word)pass, sizeof(pass) - 1, 0) == sizeof(pass) - 1 ? 0 : 9;
}
