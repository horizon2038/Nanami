/* Freestanding x86-64 guest. Link with signals-x86_64.S. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
#define CALL(n,a,b,c) linux_call(n,(word)(a),(word)(b),(word)(c),0,0,0)
#define CHECK(condition) do { if (!(condition)) return __LINE__; } while (0)
enum { READ = 0, WRITE = 1, CLOSE = 3, POLL = 7, MMAP = 9, MUNMAP = 11, SELECT = 23, DUP2 = 33,
       FORK = 57, WAIT4 = 61, FCNTL = 72, FTRUNCATE = 77, EXIT_GROUP = 231, PSELECT6 = 270,
       EVENTFD2 = 290, PIPE2 = 293, PRLIMIT64 = 302, MEMFD_CREATE = 319 };
static const char pass[] = "WIDE-FDS-PASS\n";
static struct pollfd { int fd; short events, revents; } entries[129];

int test_main(void) {
    word limit[2], value = 0, timeout[2] = {0, 0};
    CHECK(linux_call(PRLIMIT64, 0, 7, 0, (word)limit, 0, 0) == 0);
    CHECK(limit[0] == 256 && limit[1] == 256);
    /* The fd argument can arrive in the low half of a wider register. */
    long mem = CALL(MEMFD_CREATE, "shared-buffer", 2, 0);
    CHECK(mem >= 0 && CALL(FTRUNCATE, mem, 0x10020, 0) == 0);
    word packed = (5UL << 32) | (word)mem;
    long base = linux_call(MMAP, 0, 0x10020, 3, 1, packed, 0);
    CHECK(base > 0);
    ((volatile unsigned char *)base)[0] = 0xa5;
    unsigned char first = 0;
    CHECK(CALL(READ, mem, &first, 1) == 1 && first == 0xa5);
    CHECK(CALL(MUNMAP, base, 0x10020, 0) == 0 && CALL(CLOSE, mem, 0, 0) == 0);
    CHECK(linux_call(MMAP, 0, 4096, 3, 1, packed, 0) == -9);

    long fd = CALL(EVENTFD2, 1, 04000, 0);
    CHECK(fd >= 0 && fd < 63);
    CHECK(CALL(DUP2, fd, 63, 0) == 63);
    CHECK(CALL(FCNTL, fd, 0, 64) == 64);
    CHECK(CALL(DUP2, fd, 128, 0) == 128);
    CHECK(CALL(DUP2, fd, 255, 0) == 255);
    CHECK(CALL(DUP2, fd, 256, 0) == -9);
    CHECK(CALL(CLOSE, fd, 0, 0) == 0);

    const word high = 1UL << 63;
    word reads[5] = { high, 1, 1, high, 123 };
    word writes[5] = { 0, 1, 0, high, 456 };
    CHECK(linux_call(SELECT, 129, (word)reads, (word)writes, 0, (word)timeout, 0) == 4);
    CHECK(reads[0] == high && reads[1] == 1 && reads[2] == 1 && reads[3] == high);
    CHECK(writes[1] == 1 && writes[3] == high);
    CHECK(linux_call(PSELECT6, 256, (word)reads, (word)writes, 0, (word)timeout, 0) == 6);
    CHECK(reads[3] == high && reads[4] == 123 && writes[3] == high && writes[4] == 456);
    for (int i = 0; i < 129; i++) entries[i].fd = -1;
    entries[128].fd = 255;
    entries[128].events = 1;
    CHECK(CALL(POLL, entries, 129, 0) == 1 && entries[128].revents == 1);

    long child = CALL(FORK, 0, 0, 0);
    CHECK(child >= 0);
    if (!child) {
        int failed = CALL(READ, 255, &value, 8) != 8 || value != 1;
        CALL(EXIT_GROUP, failed, 0, 0);
        return 1;
    }
    int status = -1;
    CHECK(CALL(WAIT4, child, &status, 0) == child && status == 0);
    CHECK(CALL(POLL, entries, 129, 0) == 0 && entries[128].revents == 0);
    CHECK(linux_call(SELECT, 256, (word)reads, 0, 0, (word)timeout, 0) == 0);
    CHECK((reads[0] | reads[1] | reads[2] | reads[3]) == 0 && reads[4] == 123);

    /* Fill the table with aliases, then free two slots for a worker's pipe. */
    while (CALL(FCNTL, 255, 0, 0) >= 0) {}
    CHECK(CALL(EVENTFD2, 0, 0, 0) == -24);
    CHECK(CALL(CLOSE, 128, 0, 0) == 0 && CALL(CLOSE, 255, 0, 0) == 0);
    int ends[2];
    CHECK(CALL(PIPE2, ends, 0, 0) == 0 && ends[0] == 128 && ends[1] == 255);
    CHECK(CALL(WRITE, 1, pass, sizeof(pass)-1) == sizeof(pass)-1);
    return 0;
}
