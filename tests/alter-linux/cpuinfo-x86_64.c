/* Actual Linux reads, CPUID parity and guarded execution of an SSE3 instruction. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
static char text[16384];
static word length(const char *s) {
    word n = 0;
    while (s[n] != 0) { ++n; }
    return n;
}
static int equal(const char *a, const char *b, word size) {
    for (word i = 0; i < size; ++i) {
        if (a[i] != b[i]) { return 0; }
    }
    return 1;
}
static int has_flag(const char *start, const char *end, const char *name) {
    word size = length(name);
    while (start < end) {
        while (start < end && (*start == ' ' || *start == '\t' || *start == ':')) { ++start; }
        const char *stop = start;
        while (stop < end && *stop != ' ' && *stop != '\t') { ++stop; }
        if ((word)(stop - start) == size && equal(start, name, size)) { return 1; }
        start = stop;
    }
    return 0;
}
int test_main(void) {
    long fd = linux_call(2, (word)"/proc/cpuinfo", 0, 0, 0, 0, 0);
    if (fd < 0) { return 1; }
    word used = 0;
    for (;;) {
        if (used + 37 >= sizeof(text)) { return 2; }
        long count = linux_call(0, fd, (word)(text + used), 37, 0, 0, 0);
        if (count < 0 || count > 37) { return 3; }
        if (count == 0) { break; }
        used += count;
    }
    if (linux_call(3, fd, 0, 0, 0, 0, 0) != 0) { return 4; }
    unsigned int a, b, c, d;
    __asm__ volatile("cpuid" : "=a"(a), "=b"(b), "=c"(c), "=d"(d) : "a"(1), "c"(0));
    unsigned int ecx = c;
    unsigned int edx = d;
    static const struct { const char *name; unsigned int bit; int ecx; } checks[] = {
        {"sse", 25, 0}, {"sse2", 26, 0}, {"pni", 0, 1}, {"ssse3", 9, 1},
        {"sse4_1", 19, 1}, {"sse4_2", 20, 1}, {"aes", 25, 1}, {"pclmulqdq", 1, 1},
    };
    int lines = 0;
    for (word offset = 0; offset < used;) {
        word end = offset;
        while (end < used && text[end] != '\n') { ++end; }
        if (end - offset >= 6 && equal(text + offset, "flags\t", 6)) {
            ++lines;
            for (word i = 0; i < sizeof(checks) / sizeof(checks[0]); ++i) {
                unsigned int bits = edx;
                if (checks[i].ecx) { bits = ecx; }
                if (has_flag(text + offset + 6, text + end, checks[i].name)
                    != ((bits & (1U << checks[i].bit)) != 0)) { return 5; }
            }
            if (has_flag(text + offset + 6, text + end, "avx")
                || has_flag(text + offset + 6, text + end, "xsave")) { return 6; }
        }
        offset = end + 1;
    }
    if (lines != 4) { return 7; }
    if ((ecx & 1) != 0) {
        word source = 0x123456789abcdef0UL;
        word result[2] = {0, 0};
        __asm__ volatile("movddup (%0), %%xmm0\nmovupd %%xmm0, (%1)"
            : : "r"(&source), "r"(result) : "xmm0", "memory");
        if (result[0] != source || result[1] != source) { return 8; }
    }
    linux_call(1, 1, (word)text, used, 0, 0, 0);
    static const char pass[] = "CPUINFO-PASS\n";
    return linux_call(1, 1, (word)pass, sizeof(pass) - 1, 0, 0, 0) == sizeof(pass) - 1 ? 0 : 9;
}
