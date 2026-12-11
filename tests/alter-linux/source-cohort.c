/* Cold 96-MiB requests overlap. Cancel either participant, reuse the parent's
 * FD, and verify independent R/RX aliases, EOF padding and private COW. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
static const char path[] = "/tmp/nanami-source-cohort.bin";
static const word size = 96UL * 1024 * 1024 + 17;
enum { MAPPERS = 4 };
static long call(long n, word a, word b, word c, word d) {
    return linux_call(n, a, b, c, d, 0, 0);
}
static word stamp(void) {
    word time[2];
    if (call(228, 1, (word)time, 0, 0) != 0) { return 0; }
    return time[0] * 1000000000UL + time[1];
}
static void print_number(word value) {
    char text[24]; word count = 0;
    do { text[count++] = '0' + value % 10; value /= 10; } while (value != 0);
    for (word i = 0; i < count / 2; ++i) {
        char byte = text[i]; text[i] = text[count - i - 1]; text[count - i - 1] = byte;
    }
    call(1, 1, (word)text, count, 0);
}
static int await(volatile word *value, word minimum) {
    for (word progress = 0; progress < 300000; ++progress) {
        if (*value >= minimum) { return 1; }
        call(39, 0, 0, 0, 0);
    }
    return 0;
}
static unsigned char marker(word piece, word seed) {
    return (unsigned char)((piece * 17 + seed * 59) % 251 + 1);
}
#ifdef SOURCE_COHORT_EVICTION
static int evict_source(void) {
    char name[] = "/tmp/nanami-cohort-pressure-0";
    // Keep distinct inodes until all fills complete: reusing one unlinked
    // inode would preferentially retire superseded versions, not our source.
    for (word file = 0; file < 6; ++file) {
        name[sizeof(name) - 2] = (char)('0' + file);
        long fd = call(2, (word)name, 2 | 64 | 512, 0600, 0);
        unsigned char value = (unsigned char)(0xc0 + file);
        if (fd < 0 || call(77, fd, size, 0, 0) != 0
            || call(18, fd, (word)&value, 1, 0) != 1) { return 0; }
        long base = linux_call(9, 0, size, 1, 2, fd, 0);
        if (base < 0 || *(volatile unsigned char *)base != value
            || call(11, base, size, 0, 0) != 0 || call(3, fd, 0, 0, 0) != 0) { return 0; }
    }
    for (word file = 0; file < 6; ++file) {
        name[sizeof(name) - 2] = (char)('0' + file);
        if (call(87, (word)name, 0, 0, 0) != 0) { return 0; }
    }
    return 1;
}
#endif
static int map_one(word i, word writer, volatile word *stages, long fd, int ready[2], int start[2], word seed) {
    unsigned char token = 0;
    call(3, ready[0], 0, 0, 0); call(3, start[1], 0, 0, 0);
    if (call(1, ready[1], (word)&token, 1, 0) != 1
        || call(0, start[0], (word)&token, 1, 0) != 1) { return 3; }
    stages[i] = 1;
    long base = linux_call(9, 0, size, 1 | ((i & 1) * 4), 2, fd, 0);
    if (base < 0) { return 4; }
    volatile unsigned char *data = (void *)base;
    word rounded = (size + 4095) & ~4095UL;
    if (data[0] != 0xa4 + seed || data[size - 1] != 0xb5 - seed || data[size / 2] != 0
        || data[size] != 0 || data[rounded - 1] != 0) { return 5; }
    // Every continuation boundary has distinct data, and every new file
    // version has a different pattern. Repeated windows / stale hits must fail.
    for (word piece = 0; piece < 48; ++piece) {
        word offset = piece * 2UL * 1024 * 1024 + 37;
        if (data[offset] != marker(piece, seed) || data[offset + 1] != 0) { return 24; }
    }
    stages[i] = 2;
    for (word peer = 0; peer < MAPPERS; ++peer) {
        if (!await(&stages[peer], 2)) { return 6; }
    }
#ifdef SOURCE_COHORT_EVICTION
    if (seed == 1 && !await(&stages[MAPPERS], 1)) { return 26; }
    // Re-read after retirement AND reuse of the source owner's native VA.
    for (word piece = 0; piece < 48; ++piece) {
        if (data[piece * 2UL * 1024 * 1024 + 37] != marker(piece, seed)) { return 27; }
    }
#endif
    if (i == writer) {
        if (call(10, base, 4096, 3, 0) != 0) { return 7; }
        data[0] = 0xee;
        if (data[0] != 0xee) { return 8; }
        stages[i] = 3;
    } else {
        if (!await(&stages[writer], 3) || data[0] != 0xa4 + seed) { return 9; }
    }
    if (call(11, base, rounded, 0, 0) != 0) { return 10; }
    stages[i] = 4;
    return 0;
}
static int trial(int cancelled) {
    word seed = (word)(cancelled + 2);
    long shared = linux_call(9, 0, 4096, 3, 0x21, (word)-1, 0);
    long fd = call(2, (word)path, 2 | 64 | 512, 0600, 0);
    unsigned char first = (unsigned char)(0xa4 + seed), last = (unsigned char)(0xb5 - seed);
    int ready[2], start[2];
    if (shared < 0 || fd < 0 || call(77, fd, size, 0, 0) != 0
        || call(18, fd, (word)&first, 1, 0) != 1
        || linux_call(18, fd, (word)&last, 1, size - 1, 0, 0) != 1
        || call(22, (word)ready, 0, 0, 0) != 0 || call(22, (word)start, 0, 0, 0) != 0) { return 1; }
    for (word piece = 0; piece < 48; ++piece) {
        unsigned char value = marker(piece, seed);
        if (linux_call(18, fd, (word)&value, 1, piece * 2UL * 1024 * 1024 + 37, 0, 0) != 1) { return 25; }
    }
#ifdef SOURCE_COHORT_READONLY
    // A new readonly description obtains a positioned-read grant. Keep the
    // original writable-description trial available as an independent path.
    if (call(3, fd, 0, 0, 0) != 0) { return 30; }
    fd = call(2, (word)path, 0, 0, 0);
    if (fd < 0) { return 31; }
#endif
    volatile word *stages = (void *)shared;
    long children[MAPPERS];
    word writer = cancelled == 0 ? 1 : 0;
    for (word i = 0; i < MAPPERS; ++i) {
        long child = call(57, 0, 0, 0, 0);
        if (child < 0) { return 2; }
        if (child == 0) {
            int result = map_one(i, writer, stages, fd, ready, start, seed);
            call(60, result, 0, 0, 0);
            return 99;
        }
        children[i] = child;
    }
    call(3, ready[1], 0, 0, 0); call(3, start[0], 0, 0, 0);
    unsigned char tokens[MAPPERS] = {0};
    for (word i = 0; i < MAPPERS; ++i) {
        if (call(0, ready[0], (word)&tokens[i], 1, 0) != 1) { return 11; }
    }
    if (call(1, start[1], (word)tokens, MAPPERS, 0) != MAPPERS) { return 12; }
    for (word i = 0; i < MAPPERS; ++i) {
        if (!await(&stages[i], 1)) { return 13; }
    }
    if (call(3, fd, 0, 0, 0) != 0) { return 14; }
    long reused = call(2, (word)"/dev/zero", 0, 0, 0);
    if (reused != fd) { return 15; }
    if (cancelled >= 0) {
        if (stages[cancelled] != 1 || call(62, children[cancelled], 9, 0, 0) != 0) { return 16; }
        stages[cancelled] = 4;
    }
#ifdef SOURCE_COHORT_EVICTION
    if (cancelled < 0) {
        for (word peer = 0; peer < MAPPERS; ++peer) {
            if (!await(&stages[peer], 2)) { return 28; }
        }
        if (!evict_source()) { return 29; }
        stages[MAPPERS] = 1;
    }
#endif
    for (word i = 0; i < MAPPERS; ++i) {
        int status = -1;
        if (call(61, children[i], (word)&status, 0, 0) != children[i]) { return 17; }
        if ((int)i == cancelled) {
            if ((status & 127) != 9) { return 18; }
        } else {
            if (status != 0 || stages[i] != 4) { return 19; }
        }
    }
    fd = call(2, (word)path, 0, 0, 0);
    long warm = linux_call(9, 0, size, 1, 2, fd, 0);
    if (fd < 0 || warm < 0 || *(volatile unsigned char *)warm != first) { return 20; }
    if (call(11, warm, size, 0, 0) != 0 || call(3, fd, 0, 0, 0) != 0
        || call(3, reused, 0, 0, 0) != 0 || call(11, shared, 4096, 0, 0) != 0
        || call(87, (word)path, 0, 0, 0) != 0) { return 21; }
    call(3, ready[0], 0, 0, 0); call(3, start[1], 0, 0, 0);
    return 0;
}
int test_main(void) {
    for (int cancelled = -1; cancelled < 2; ++cancelled) {
        word before = stamp();
        int result = trial(cancelled);
        if (result != 0) { return result; }
        word after = stamp();
        if (before == 0 || after < before) { return 23; }
        static const char timing[] = "SOURCE-COHORT-NS=";
        call(1, 1, (word)timing, sizeof(timing) - 1, 0);
        print_number(after - before); call(1, 1, (word)"\n", 1, 0);
    }
    static const char pass[] = "SOURCE-COHORT-PASS mappers=4 cancel=first,second private-write warm-alias\n";
#ifdef SOURCE_COHORT_EVICTION
    static const char evicted[] = "SOURCE-COHORT-EVICTION-PASS held-aliases=4\n";
    call(1, 1, (word)evicted, sizeof(evicted) - 1, 0);
#endif
    return call(1, 1, (word)pass, sizeof(pass) - 1, 0) == sizeof(pass) - 1 ? 0 : 22;
}
