/* Optional native private-file COW probe; no libc or image packages needed. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
static unsigned char block[65536];
static const char path[] = "/tmp/nanami-file-cow-probe";
static long call(long n, word a, word b, word c) { return linux_call(n, a, b, c, 0, 0, 0); }
static void text(const char *s, word n) { call(1, 1, (word)s, n); }
#define TEXT(s) text(s, sizeof(s) - 1)
static void number(word n) {
    char bytes[24]; word count = 0;
    do { bytes[count++] = '0' + n % 10; n /= 10; } while (n != 0);
    for (word i = 0; i < count / 2; ++i) {
        char c = bytes[i]; bytes[i] = bytes[count - 1 - i]; bytes[count - 1 - i] = c;
    }
    text(bytes, count);
}
static word now(void) {
    word stamp[2] = {0, 0};
    if (call(228, 1, (word)stamp, 0) != 0) { return 0; }
    return stamp[0] * 1000000000UL + stamp[1];
}
static unsigned char pattern(word offset, word salt) { return (offset / 4096 * 17 + offset % 4096 + salt * 31) % 239; }
static void put(word at, word value, word width) {
    for (word i = 0; i < width; ++i) { block[at + i] = value >> (i * 8); }
}
static void elf(void) {
    for (word i = 0; i < 176; ++i) { block[i] = 0; }
    block[0] = 0x7f; block[1] = 'E'; block[2] = 'L'; block[3] = 'F';
    block[4] = 2; block[5] = 1; block[6] = 1;
    put(16, 3, 2); put(18, 62, 2); put(20, 1, 4); put(24, 4096, 8);
    put(32, 64, 8); put(52, 64, 2); put(54, 56, 2); put(56, 2, 2);
    for (word i = 0; i < 2; ++i) {
        word ph = 64 + 56 * i;
        put(ph, 1, 4); put(ph + 4, 4 | i, 4);
        put(ph + 8, i * 4096, 8); put(ph + 16, i * 4096, 8);
        put(ph + 32, 4096, 8); put(ph + 40, 4096, 8); put(ph + 48, 4096, 8);
    }
    block[4096] = 0xc3;
}
static int make_file(word pages, word salt) {
    long fd = linux_call(257, (word)-100, (word)path, 2 | 64 | 128, 0600, 0, 0);
    if (fd < 0) { return -1; }
    word size = (pages + 2) * 4096 - 13;
    for (word done = 0; done < size;) {
        word count = size - done;
        if (count > sizeof(block)) { count = sizeof(block); }
        for (word i = 0; i < count; ++i) { block[i] = pattern(done + i, salt); }
        if (done == 0) { elf(); }
        word written = 0;
        while (written < count) {
            long n = call(1, fd, (word)block + written, count - written);
            if (n <= 0) { call(3, fd, 0, 0); return -1; }
            written += n;
        }
        done += count;
    }
    return fd;
}
static int selected(word index, word mode) {
    if (mode == 0) { return 0; }
    if (mode == 1) { return index == 0; }
    if (mode == 2) { return index % 2 == 0; }
    return 1;
}
static int trial(word pages, word mode, word salt, int fork_check) {
    long fd = make_file(pages, salt);
    if (fd < 0) { return 0; }
    word mapped = (pages + 2) * 4096;
    long base = linux_call(9, 0, mapped, 1, 2, fd, 0);
    if (base < 0) { return 0; }
    word data = (word)base + 8192;
    word before = now();
    long result = linux_call(9, data, pages * 4096, 3, 2 | 16, fd, 8192);
    word upgraded = now();
    if (before == 0 || upgraded < before || result != (long)data) { return 0; }
    if (call(3, fd, 0, 0) != 0) { return 0; }
    volatile unsigned char *bytes = (volatile unsigned char *)data;
    if (fork_check) {
        long child = call(57, 0, 0, 0);
        if (child < 0) { return 0; }
        if (child == 0) {
            bytes[0] = 0xa1; bytes[(pages - 1) * 4096] = 0xb2;
            call(60, 0, 0, 0); return 0;
        }
        int status = -1;
        if (call(61, child, (word)&status, 0) != child || status != 0
            || bytes[0] != pattern(8192, salt)
            || bytes[(pages - 1) * 4096] != pattern((pages + 1) * 4096, salt)) { return 0; }
    }
    word writing = now();
    for (word i = 0; i < pages; ++i) {
        if (selected(i, mode)) { bytes[i * 4096] = pattern((i + 2) * 4096, salt) ^ 0x5a; }
    }
    word stored = now();
    if (writing == 0 || stored < writing) { return 0; }
    fd = linux_call(257, (word)-100, (word)path, 0, 0, 0, 0);
    if (fd < 0) { return 0; }
    long peer = linux_call(9, 0, mapped, 1, 2, fd, 0);
    if (peer < 0 || call(3, fd, 0, 0) != 0 || call(87, (word)path, 0, 0) != 0) { return 0; }
    volatile unsigned char *original = (volatile unsigned char *)peer;
    for (word i = 0; i < pages; ++i) {
        unsigned char expected = pattern((i + 2) * 4096, salt);
        if (original[(i + 2) * 4096] != expected) { return 0; }
        if (selected(i, mode)) { expected ^= 0x5a; }
        if (bytes[i * 4096] != expected) { return 0; }
    }
    for (word i = mapped - 13; i < mapped; ++i) {
        if (original[i] != 0 || ((volatile unsigned char *)base)[i] != 0) { return 0; }
    }
    if (call(11, data + pages / 2 * 4096, 4096, 0) != 0
        || original[8192] != pattern(8192, salt)) { return 0; }
    if (call(11, base, mapped, 0) != 0 || call(11, peer, mapped, 0) != 0) { return 0; }
    TEXT("FILE-COW pages="); number(pages); TEXT(" mode="); number(mode);
    TEXT(" fork="); number(fork_check); TEXT(" upgrade_ns="); number(upgraded - before);
    TEXT(" stores_ns="); number(stored - writing);
    TEXT(" combined_ns="); number(upgraded - before + stored - writing); TEXT("\n");
    return 1;
}
int test_main(void) {
    for (word size = 0; size < 2; ++size) {
        for (word mode = 0; mode < 4; ++mode) {
            if (!trial(size == 0 ? 64 : 256, mode, 1 + size * 4 + mode, 0)) {
                TEXT("FILE-COW-FAIL\n"); return 1;
            }
        }
    }
    if (!trial(64, 1, 9, 1)) { TEXT("FILE-COW-FORK-FAIL\n"); return 1; }
    TEXT("FILE-COW-PASS\n"); return 0;
}
