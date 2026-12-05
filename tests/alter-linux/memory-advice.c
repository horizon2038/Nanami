/* Raw Linux ABI: anonymous discard, COW isolation, residency and data writeback. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
static long call(long n, word a, word b, word c, word d) {
    return linux_call(n, a, b, c, d, 0, 0);
}
enum { PAGE = 4096, PAGES = 8, DONTNEED = 4, WRITE = 2 };
#define CHECK(test) do { if (!(test)) { return __LINE__; } } while (0)
static int filled(unsigned char *bytes, word size, unsigned char value) {
    for (word i = 0; i < size; ++i) {
        if (bytes[i] != value) { return 0; }
    }
    return 1;
}
int test_main(void) {
    long address = linux_call(9, 0, PAGES * PAGE, 3, 0x22, (word)-1, 0);
    CHECK(address > 0);
    unsigned char *memory = (void *)address;
    for (word i = 0; i < PAGES * PAGE; ++i) { memory[i] = 0x5a; }
    unsigned char resident[PAGES];
    CHECK(call(27, address, PAGES * PAGE, (word)resident, 0) == 0);
    for (word i = 0; i < PAGES; ++i) { CHECK(resident[i] == 1); }
    CHECK(call(28, address + PAGE, PAGE + 1, DONTNEED, 0) == 0);
    CHECK(filled(memory, PAGE, 0x5a));
    CHECK(filled(memory + PAGE, 2 * PAGE, 0));
    CHECK(filled(memory + 3 * PAGE, 5 * PAGE, 0x5a));
    CHECK(call(10, address, PAGE, 0, 0) == 0);
    CHECK(call(28, address, PAGE, DONTNEED, 0) == 0);
    CHECK(call(10, address, PAGE, 3, 0) == 0 && filled(memory, PAGE, 0));
    for (word i = 0; i < PAGES * PAGE; ++i) { memory[i] = 0x7b; }
    long child = call(57, 0, 0, 0, 0);
    CHECK(child >= 0);
    if (child == 0) {
        CHECK(call(28, address, PAGES * PAGE, DONTNEED, 0) == 0);
        CHECK(filled(memory, PAGES * PAGE, 0));
        return 0;
    }
    unsigned int status = 99;
    CHECK(call(61, child, (word)&status, 0, 0) == child && status == 0);
    CHECK(filled(memory, PAGES * PAGE, 0x7b));
    long none = linux_call(9, 0, PAGE, 0, 0x22, (word)-1, 0);
    CHECK(none > 0 && call(27, none, PAGE, (word)resident, 0) == 0 && resident[0] == 0);
    CHECK(call(28, none, PAGE, DONTNEED, 0) == 0);
    CHECK(call(27, none, PAGE, (word)resident, 0) == 0 && resident[0] == 0);
    CHECK(call(10, none, PAGE, 3, 0) == 0 && filled((void *)none, PAGE, 0));
    long fd = call(2, (word)"/tmp/memory-advice-file", 0102, 0600, 0);
    CHECK(fd >= 0 && call(1, fd, address, PAGE, 0) == PAGE);
    CHECK(call(277, fd, 1, PAGE - 1, WRITE) == 0);
    CHECK(call(277, fd, 1, PAGE - 1, WRITE) == 0);
    CHECK(call(277, fd, 0, 0, 7) == 0);
    CHECK(call(277, fd, 0, 0, 8) == -22);
    CHECK(call(277, (word)-1, 0, 0, 0) == -9);
    long file = linux_call(9, 0, PAGE, 1, 2, fd, 0);
    CHECK(file > 0 && filled((void *)file, PAGE, 0x7b));
    CHECK(call(28, file, PAGE, DONTNEED, 0) == -95 && filled((void *)file, PAGE, 0x7b));
    CHECK(call(74, fd, 0, 0, 0) == 0);
    CHECK(call(3, fd, 0, 0, 0) == 0);
    static const char pass[] = "MEMORY-ADVICE-PASS\n";
    CHECK(call(1, 1, (word)pass, sizeof(pass) - 1, 0) == sizeof(pass) - 1);
    return 0;
}
