/* Freestanding x86-64 guest with disposable ext2 /tmp. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
#define CALL(n,a,b,c) linux_call(n,(word)(a),(word)(b),(word)(c),0,0,0)
#define CHECK(ok) do { if (!(ok)) return __LINE__; } while (0)
enum { WRITE = 1, OPEN = 2, CLOSE = 3, MMAP = 9, MUNMAP = 11,
       PREAD = 17, PWRITE = 18, MSYNC = 26, FORK = 57, WAIT4 = 61, FSYNC = 74,
       FTRUNCATE = 77, UNLINK = 87, EXIT_GROUP = 231 };
static const char path[] = "/tmp/nanami-shared-named";

static int exercise(word size) {
    long fd = CALL(OPEN, path, 2 | 64 | 128, 0600);
    CHECK(fd >= 0 && CALL(FTRUNCATE, fd, size, 0) == 0);
    long rd = CALL(OPEN, path, 0, 0);
    CHECK(rd >= 0);
    CHECK(linux_call(MMAP, 0, size, 3, 1, rd, 0) == -13);
    long base = linux_call(MMAP, 0, size, 3, 1, fd, 0);
    CHECK(base > 0);
    CHECK(CALL(FTRUNCATE, fd, size - 1, 0) == -16);
    volatile unsigned char *rw = (void *)base;
    unsigned char value = 0;
    rw[size - 1] = 0x51;
    CHECK(linux_call(PREAD, rd, (word)&value, 1, size - 1, 0, 0) == 1 && value == 0x51);
    // First access to this file page is a kernel copyout.
    CHECK(linux_call(PREAD, rd, base + 4096, 1, size - 1, 0, 0) == 1 && rw[4096] == 0x51);
    value = 0x17;
    CHECK(linux_call(PWRITE, fd, (word)&value, 1, 4096, 0, 0) == 1 && rw[4096] == 0x17);
    CHECK(CALL(CLOSE, rd, 0, 0) == 0);
    if (size > 0x100000) {
        long child = CALL(FORK, 0, 0, 0);
        CHECK(child >= 0);
        if (!child) {
            rw[8192] = 0x89;
            CALL(EXIT_GROUP, rw[size - 1] != 0x51, 0, 0);
            return 1;
        }
        int status = -1;
        CHECK(CALL(WAIT4, child, &status, 0) == child && status == 0);
        CHECK(rw[8192] == 0x89);
    }
    if (size > 1024 * 4096) {
        // Keep more than 1024 provider pages live concurrently.
        for (word i = 0; i <= 1024; ++i) rw[i * 4096 + 1] = 1 + i % 251;
        for (word i = 0; i <= 1024; ++i) CHECK(rw[i * 4096 + 1] == 1 + i % 251);
        CHECK(CALL(FSYNC, fd, 0, 0) == 0);
    }
    CHECK(CALL(CLOSE, fd, 0, 0) == 0);
    rw[0] = 0x42;
    if (size & 4095) rw[size] = 0xc5;
    CHECK(CALL(MSYNC, base + 1, size, 1) == -22);
    CHECK(CALL(MSYNC, base, size, 5) == -22);
    CHECK(CALL(MSYNC, base, size, 8) == -22);
    CHECK(CALL(MSYNC, base, 0, 4) == 0);
    CHECK(CALL(MSYNC, base, size, 0) == 0);
    CHECK(CALL(MSYNC, base, size, 1) == 0);
    CHECK(CALL(MSYNC, base, size, 3) == 0);
    CHECK(CALL(MSYNC, base, size, 4) == 0);
    CHECK(CALL(MUNMAP, base, size, 0) == 0);
    CHECK(CALL(MSYNC, base, 4096, 1) == -12);
    rd = CALL(OPEN, path, 0, 0);
    CHECK(rd >= 0);
    CHECK(linux_call(PREAD, rd, (word)&value, 1, 0, 0, 0) == 1 && value == 0x42);
    CHECK(linux_call(PREAD, rd, (word)&value, 1, size - 1, 0, 0) == 1 && value == 0x51);
    CHECK(linux_call(PREAD, rd, (word)&value, 1, size, 0, 0) == 0);
    if (size > 1024 * 4096) {
        CHECK(linux_call(PREAD, rd, (word)&value, 1, 1024 * 4096 + 1, 0, 0) == 1);
        CHECK(value == 1 + 1024 % 251);
    }
    CHECK(CALL(CLOSE, rd, 0, 0) == 0 && CALL(UNLINK, path, 0, 0) == 0);
    return 0;
}

int test_main(void) {
    static const word sizes[] = {0x1131, 0x8000, 0xa3791, 0x140008, 0x800011};
    for (word i = 0; i < sizeof(sizes) / sizeof(sizes[0]); ++i) {
        int status = exercise(sizes[i]);
        if (status) return status;
    }
    static const char pass[] = "SHARED-NAMED-PASS\n";
    CHECK(CALL(WRITE, 1, pass, sizeof(pass) - 1) == sizeof(pass) - 1);
    return 0;
}
