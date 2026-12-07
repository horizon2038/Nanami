/* Typed free RAM must still be usable for concurrently live task metadata. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
extern long arena_clone_wait(void *, volatile word *);
enum { CHUNK = 2 << 20, LIMIT = 2048, WORKERS = 96 };
static word mappings[LIMIT], children[WORKERS];
static unsigned char stacks[WORKERS][8192] __attribute__((aligned(16)));
static volatile word stop;

static long call(long number, word a, word b, word c, word d) {
    return linux_call(number, a, b, c, d, 0, 0);
}
static word free_bytes(void) {
    word info[14];
    if (call(99, (word)info, 0, 0, 0) != 0) { return 0; }
    return info[5];
}
static int pressure(void) {
    word count = 0;
    while (count < LIMIT && free_bytes() > (64UL << 20)) {
        long base = linux_call(9, 0, CHUNK, 3, 0x22, (word)-1, 0);
        if ((word)base >= (word)-4095) { break; }
        mappings[count++] = (word)base;
        *(volatile unsigned char *)base = 42;
        *(volatile unsigned char *)(base + CHUNK - 1) = 43;
    }
    if (count < 16) { return 10; }
    for (word i = 0; i < count; ++i) {
        if (*(volatile unsigned char *)mappings[i] != 42
            || *(volatile unsigned char *)(mappings[i] + CHUNK - 1) != 43) { return 11; }
        if (call(11, mappings[i], CHUNK, 0, 0) != 0) { return 12; }
    }
    return 0;
}
int test_main(void) {
    long worker = call(57, 0, 0, 0, 0);
    if (worker < 0) { return 13; }
    if (worker == 0) { return pressure(); }
    int status = -1;
    if (call(61, worker, (word)&status, 0, 0) != worker || status != 0) { return 14; }
    if (free_bytes() < (256UL << 20)) { return 15; }
#ifdef NANAMI_PRESSURE_ONLY
    return 0;
#endif
    const char ready[] = "ARENA-PRESSURE-RAM-FREED\n";
    call(1, 1, (word)ready, sizeof(ready) - 1, 0);
    word live = 0;
    int failed = 0;
    for (; live < WORKERS; ++live) {
        long child = arena_clone_wait(stacks[live] + sizeof(stacks[live]), &stop);
        if (child <= 0) {
            failed = 1;
            break;
        }
        children[live] = (word)child;
    }
    stop = 1;
    call(202, (word)&stop, 129, 0x7fffffff, 0);
    for (word i = 0; i < live; ++i) {
        int status = -1;
        if (call(61, children[i], (word)&status, 0, 0) != (long)children[i] || status != 0) {
            failed = 1;
        }
    }
    if (failed) { return 20; }
    // Exercise initialization/copy cache eviction after pool revocation.
    long base = linux_call(9, 0, 32UL << 20, 3, 0x22, (word)-1, 0);
    if ((word)base >= (word)-4095) { return 21; }
    for (word at = 0; at < (32UL << 20); at += 4096) {
        *(volatile unsigned char *)(base + at) = 42;
    }
    if (call(11, (word)base, 32UL << 20, 0, 0) != 0) { return 22; }
    const char pass[] = "ARENA-PRESSURE-PASS\n";
    call(1, 1, (word)pass, sizeof(pass) - 1, 0);
    return 0;
}
