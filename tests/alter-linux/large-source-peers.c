/* Integer-only: a cold immutable fill must not freeze or reserve RAM in its
 * CLONE_VM peers. Close/reuse its shared FD and mutate/fork the VM mid-fill. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
extern long thread_start(word, word, word, word, word, int (*)(void));
static const char path[] = "/tmp/nanami-large-source-peers.bin";
static const word bytes = 96UL * 1024 * 1024 + 17;
static _Atomic unsigned int tid, ready, done;
static word tls[2];
static long source_fd;
static long call(long n, word a, word b, word c, word d) {
    return linux_call(n, a, b, c, d, 0, 0);
}
static int mapper(void) {
    ready = 1;
    long address = linux_call(9, 0, bytes, 1, 2, source_fd, 0);
    if (address < 0) { done = 11; return 11; }
    volatile unsigned char *data = (void *)address;
    word middle = 48UL * 1024 * 1024;
    word rounded = (bytes + 4095) & ~4095UL;
    if (data[0] != 0xa7 || data[middle] != 0x39 || data[bytes - 1] != 0xb8
        || data[7UL * 1024 * 1024 + 31] != 0 || data[bytes] != 0 || data[rounded - 1] != 0) {
        done = 12; return 12;
    }
    if (call(10, address + middle, 4096, 3, 0) != 0) { done = 13; return 13; }
    data[middle] = 0x5a;
    if (data[middle] != 0x5a || call(11, address, rounded, 0, 0) != 0) { done = 14; return 14; }
    done = 1;
    return 0;
}
int test_main(void) {
    long fd = call(2, (word)path, 2 | 64 | 512, 0600, 0);
    unsigned char values[3] = { 0xa7, 0x39, 0xb8 };
    const word offsets[3] = { 0, 48UL * 1024 * 1024, bytes - 1 };
    if (fd < 0 || call(77, fd, bytes, 0, 0) != 0) { return 1; }
    for (word i = 0; i < 3; ++i) {
        if (linux_call(18, fd, (word)&values[i], 1, offsets[i], 0, 0) != 1) { return 2; }
    }
    source_fd = fd;
    long stack = linux_call(9, 0, 65536, 3, 0x22, (word)-1, 0);
    if (stack < 0 || thread_start(0x13d0f00, stack + 65536, (word)&tid, (word)&tid, (word)tls, mapper) < 0) { return 3; }
    word spins = 0;
    while (ready == 0 && spins++ < 100000) { call(39, 0, 0, 0, 0); }
    if (ready == 0) { return 4; }
    for (word i = 0; i < 8; ++i) { call(39, 0, 0, 0, 0); }
    if (done != 0 || call(3, fd, 0, 0, 0) != 0) { return 5; }
    long reused = call(2, (word)"/dev/zero", 0, 0, 0);
    if (reused != fd) { return 6; }
    long page = linux_call(9, 0, 4096, 3, 0x22, (word)-1, 0);
    if (page < 0) { return 7; }
    *(volatile word *)page = 0x12345678;
    if (call(10, page, 4096, 1, 0) != 0) { return 8; }
    long child = call(57, 0, 0, 0, 0);
    if (child < 0) { return 9; }
    if (child == 0) {
        call(60, *(volatile word *)page == 0x12345678 ? 0 : 10, 0, 0, 0);
        return 10;
    }
    int status = -1;
    if (call(61, child, (word)&status, 0, 0) != child || status != 0) { return 15; }
    while (tid != 0) {
        unsigned int observed = tid;
        if (observed != 0) { call(202, (word)&tid, 128, observed, 0); }
    }
    if (done != 1 || *(volatile word *)page != 0x12345678) { return 16; }
    fd = call(2, (word)path, 0, 0, 0);
    long warm = linux_call(9, 0, bytes, 1, 2, fd, 0);
    if (fd < 0 || warm < 0 || *(volatile unsigned char *)(warm + offsets[1]) != 0x39) { return 17; }
    if (call(11, warm, bytes, 0, 0) != 0 || call(11, page, 4096, 0, 0) != 0
        || call(11, stack, 65536, 0, 0) != 0 || call(3, fd, 0, 0, 0) != 0
        || call(3, reused, 0, 0, 0) != 0 || call(87, (word)path, 0, 0, 0) != 0) { return 18; }
    static const char pass[] = "LARGE-SOURCE-PEERS-PASS shared-fd-reuse fork private-write warm-alias\n";
    return call(1, 1, (word)pass, sizeof(pass) - 1, 0) == sizeof(pass) - 1 ? 0 : 19;
}
