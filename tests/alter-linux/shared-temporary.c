/* Freestanding x86-64 guest. Use a fresh writable /tmp in the test image. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
#define CALL(n,a,b,c) linux_call(n,(word)(a),(word)(b),(word)(c),0,0,0)
#define CHECK(ok) do { if (!(ok)) return __LINE__; } while (0)
enum { WRITE = 1, OPEN = 2, CLOSE = 3, MMAP = 9, MUNMAP = 11,
       PREAD = 17, PWRITE = 18, MSYNC = 26, FORK = 57, WAIT4 = 61, FSYNC = 74,
       FTRUNCATE = 77, UNLINK = 87, EXIT_GROUP = 231, SIZE = 0x10020 };
static const char path[] = "/tmp/nanami-shared-temporary";
static const char pass[] = "SHARED-TEMPORARY-PASS\n";

int test_main(void) {
    long fd = CALL(OPEN, path, 2 | 64 | 128, 0600);
    CHECK(fd >= 0 && CALL(FTRUNCATE, fd, SIZE, 0) == 0);
    long rd = CALL(OPEN, path, 0, 0);
    CHECK(rd >= 0);
    long named = linux_call(MMAP, 0, SIZE, 3, 1, fd, 0);
    CHECK(named > 0);
    *((volatile unsigned char *)named) = 21;
    CHECK(CALL(UNLINK, path, 0, 0) == 0);
    CHECK(linux_call(MMAP, 0, SIZE, 3, 1, rd, 0) == -13);
    long base = linux_call(MMAP, 0, SIZE, 3, 1, (5UL << 32) | (word)fd, 0);
    CHECK(base > 0);
    long other = linux_call(MMAP, 0, SIZE, 1, 1, rd, 0);
    CHECK(other > 0);
    volatile unsigned char *rw = (void *)base, *ro = (void *)other;
    unsigned char v = 0;
    CHECK(ro[0] == 21 && rw[0] == 21 && ro[SIZE - 1] == 0);
    CHECK(CALL(MUNMAP, named, SIZE, 0) == 0);
    rw[0] = 99;
    rw[SIZE - 1] = 17;
    CHECK(ro[0] == 99 && ro[SIZE - 1] == 17);
    CHECK(linux_call(PREAD, rd, (word)&v, 1, SIZE - 1, 0, 0) == 1 && v == 17);
    v = 23;
    CHECK(linux_call(PWRITE, fd, (word)&v, 1, 0, 0, 0) == 1);
    CHECK(rw[0] == 23 && ro[0] == 23);
    CHECK(CALL(FTRUNCATE, fd, 0, 0) == -16);
    CHECK(CALL(MSYNC, base, SIZE, 4) == 0);
    CHECK(CALL(CLOSE, fd, 0, 0) == 0);
    long child = CALL(FORK, 0, 0, 0);
    CHECK(child >= 0);
    if (!child) {
        rw[SIZE - 1] = 42;
        CALL(EXIT_GROUP, ro[SIZE - 1] != 42, 0, 0);
        return 1;
    }
    int status = -1;
    CHECK(CALL(WAIT4, child, &status, 0) == child && status == 0);
    CHECK(ro[SIZE - 1] == 42 && rw[SIZE - 1] == 42);
    CHECK(CALL(MUNMAP, other, SIZE, 0) == 0);
    rw[0] = 39;
    CHECK(CALL(MUNMAP, base, SIZE, 0) == 0);
    CHECK(linux_call(PREAD, rd, (word)&v, 1, 0, 0, 0) == 1 && v == 39);
    CHECK(linux_call(PREAD, rd, (word)&v, 1, SIZE - 1, 0, 0) == 1 && v == 42);
    CHECK(CALL(CLOSE, rd, 0, 0) == 0);
    CHECK(CALL(WRITE, 1, pass, sizeof(pass) - 1) == sizeof(pass) - 1);
    return 0;
}
