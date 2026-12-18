/* Large virtual reservations with only a handful of resident pages. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
extern long seal_clone_vm(void *);
enum { PAGE = 4096, PRIVATE_ANON = 0x22, NORESERVE = 0x4000, FIXED = 0x10 };
#define CHECK(test, code) do { if (!(test)) { return code; } } while (0)
static long call(long number, word a, word b, word c, word d) {
    return linux_call(number, a, b, c, d, 0, 0);
}
static int failed(long result) { return (word)result >= (word)-4095; }
static int residency(word address, unsigned char expected) {
    unsigned char value = 255;
    return call(27, address, PAGE, (word)&value, 0) == 0 && value == expected;
}
static unsigned char child_stack[65536] __attribute__((aligned(16)));
static volatile word shared_base;
int seal_shared_child(void) {
    for (word i = 0; i < 16; i++) {
        volatile unsigned char *page = (volatile unsigned char *)(shared_base + i * PAGE);
        if (*page != 0) { return 70; }
        *page = (unsigned char)(i + 1);
    }
    return 0;
}

int test_main(void) {
    /* An ordinary allocator request can exceed the Frame directory even
       without MAP_NORESERVE. Exercise both automatic and fixed placement. */
    const word large = 0x442c46000UL;
    long initial = linux_call(9, 0, large, 3, PRIVATE_ANON, (word)-1, 0);
    CHECK(!failed(initial), 90);
    word last = initial + large - PAGE;
    CHECK(residency(initial, 0) && residency(last, 0), 91);
    *(volatile unsigned char *)initial = 73;
    *(volatile unsigned char *)last = 94;
    CHECK(*(volatile unsigned char *)initial == 73 && *(volatile unsigned char *)last == 94, 92);
    CHECK(residency(initial + (1UL << 33), 0), 93);
    CHECK(linux_call(9, initial, large, 3, PRIVATE_ANON | FIXED, (word)-1, 0) == initial, 94);
    CHECK(residency(initial, 0) && residency(last, 0), 95);
    CHECK(*(volatile unsigned char *)initial == 0 && *(volatile unsigned char *)last == 0, 96);
    CHECK(call(11, initial, large, 0, 0) == 0, 97);

    const word size = 128UL << 30;
    long mapped = linux_call(9, 0, size, 3, PRIVATE_ANON | NORESERVE, (word)-1, 0);
    CHECK(!failed(mapped), 10);
    word base = mapped;
    word high = base + size - PAGE;
    CHECK(residency(base, 0) && residency(high, 0), 11);
    long ordinary = linux_call(9, 0, PAGE, 3, PRIVATE_ANON, (word)-1, 0);
    CHECK(!failed(ordinary) && ((word)ordinary < base || (word)ordinary >= base + size), 14);
    CHECK(call(11, ordinary, PAGE, 0, 0) == 0, 15);
    CHECK(*(volatile unsigned char *)high == 0, 12);
    *(volatile unsigned char *)base = 57;
    *(volatile unsigned char *)high = 91;
    CHECK(residency(base, 1) && residency(high, 1) && residency(base + PAGE, 0), 13);

    /* A checked copy must populate untouched buffers without replaying I/O. */
    int pipefd[2];
    CHECK(call(22, (word)pipefd, 0, 0, 0) == 0, 20);
    unsigned char data[16];
    for (word i = 0; i < sizeof(data); i++) { data[i] = (unsigned char)(i + 5); }
    CHECK(call(1, pipefd[1], (word)data, sizeof(data), 0) == sizeof(data), 21);
    CHECK(call(0, pipefd[0], base + 8 * PAGE, sizeof(data), 0) == sizeof(data), 22);
    for (word i = 0; i < sizeof(data); i++) {
        CHECK(*(volatile unsigned char *)(base + 8 * PAGE + i) == data[i], 23);
    }
    CHECK(call(1, pipefd[1], base + 9 * PAGE, sizeof(data), 0) == sizeof(data), 24);
    CHECK(call(0, pipefd[0], (word)data, sizeof(data), 0) == sizeof(data), 25);
    for (word i = 0; i < sizeof(data); i++) { CHECK(data[i] == 0, 26); }

    shared_base = base + 64 * PAGE;
    long peer = seal_clone_vm(child_stack + sizeof(child_stack));
    CHECK(peer > 0, 27);
    for (word i = 0; i < 16; i++) {
        *(volatile unsigned char *)(base + (96 + i) * PAGE) = (unsigned char)i;
    }
    int peer_status = -1;
    CHECK(call(61, peer, (word)&peer_status, 0, 0) == peer && peer_status == 0, 28);
    for (word i = 0; i < 16; i++) {
        CHECK(*(volatile unsigned char *)(shared_base + i * PAGE) == (unsigned char)(i + 1), 29);
    }

    CHECK(call(10, base, size, 1, 0) == 0, 30);
    CHECK(*(volatile unsigned char *)base == 57 && *(volatile unsigned char *)high == 91, 31);
    CHECK(residency(base + 10 * PAGE, 0), 32);
    long child = call(57, 0, 0, 0, 0);
    if (child == 0) {
        *(volatile unsigned char *)(base + 10 * PAGE) = 1;
        return 33;
    }
    int status = -1;
    CHECK(child > 0 && call(61, child, (word)&status, 0, 0) == child && (status & 127) == 11, 34);
    CHECK(call(10, base, size, 3, 0) == 0, 35);
    child = call(57, 0, 0, 0, 0);
    if (child == 0) {
        CHECK(*(volatile unsigned char *)base == 57 && *(volatile unsigned char *)high == 91, 36);
        *(volatile unsigned char *)base = 99;
        *(volatile unsigned char *)(base + 10 * PAGE) = 88;
        CHECK(call(28, base, size, 4, 0) == 0, 37);
        CHECK(*(volatile unsigned char *)base == 0 && *(volatile unsigned char *)high == 0, 38);
        return 0;
    }
    CHECK(child > 0 && call(61, child, (word)&status, 0, 0) == child && status == 0, 39);
    CHECK(*(volatile unsigned char *)base == 57 && *(volatile unsigned char *)high == 91, 40);
    CHECK(*(volatile unsigned char *)(base + 10 * PAGE) == 0, 41);

    /* File-backed pages interspersed with huge anonymous holes keep their
       contents, without forcing anonymous holes resident during mprotect. */
    const char path[] = "/tmp/nanami-noreserve.data";
    long fd = call(2, (word)path, 0x242, 0600, 0);
    unsigned char file_byte = 123;
    CHECK(fd >= 0 && call(1, fd, (word)&file_byte, 1, 0) == 1, 71);
    CHECK(linux_call(9, base + 16 * PAGE, PAGE, 3, 0x12, fd, 0) == (long)(base + 16 * PAGE), 72);
    CHECK(call(28, base, size, 4, 0) == -95, 73);
    CHECK(call(10, base, size, 1, 0) == 0, 74);
    CHECK(*(volatile unsigned char *)(base + 16 * PAGE) == 123 && residency(base + 17 * PAGE, 0), 75);
    CHECK(call(10, base, size, 3, 0) == 0, 76);
    CHECK(linux_call(9, base + 16 * PAGE, PAGE, 3, PRIVATE_ANON | NORESERVE | FIXED,
        (word)-1, 0) == (long)(base + 16 * PAGE), 77);
    CHECK(call(3, fd, 0, 0, 0) == 0 && call(87, (word)path, 0, 0, 0) == 0, 78);

    CHECK(linux_call(9, base, PAGE, 3, PRIVATE_ANON | NORESERVE | FIXED, (word)-1, 0) == mapped, 42);
    CHECK(residency(base, 0) && *(volatile unsigned char *)base == 0, 43);
    CHECK(call(10, high, PAGE, 0, 0) == 0, 44);
    CHECK(call(1, pipefd[1], high, 1, 0) == -14, 45);
    CHECK(call(10, high, PAGE, 3, 0) == 0, 46);
    CHECK(call(28, base, size, 4, 0) == 0, 47);
    CHECK(residency(base, 0) && residency(high, 0), 48);
    CHECK(*(volatile unsigned char *)base == 0 && *(volatile unsigned char *)high == 0, 49);
    CHECK(call(11, base, size, 0, 0) == 0, 50);
    CHECK(call(27, base, PAGE, (word)data, 0) == -12, 51);

    /* PROT_NONE reservations also remain sparse after a whole-range upgrade. */
    mapped = linux_call(9, 0, size, 0, PRIVATE_ANON, (word)-1, 0);
    CHECK(!failed(mapped) && call(10, mapped, size, 3, 0) == 0, 60);
    CHECK(residency(mapped, 0), 61);
    *(volatile unsigned char *)(mapped + size - PAGE) = 19;
    CHECK(call(11, mapped, size, 0, 0) == 0, 62);

    /* POPULATE keeps its existing eager path even alongside NORESERVE. */
    mapped = linux_call(9, 0, PAGE, 3, PRIVATE_ANON | NORESERVE | 0x8000, (word)-1, 0);
    CHECK(!failed(mapped) && residency(mapped, 1), 63);
    CHECK(call(11, mapped, PAGE, 0, 0) == 0, 64);

    /* Reuse an untouched initial-stack zero-plan. A checked copy must not
       resurrect its old/default RWX rights after a readonly sparse mapping. */
    const word stack_page = 0x03850000;
    CHECK(linux_call(9, stack_page, PAGE, 1, PRIVATE_ANON | NORESERVE | FIXED,
        (word)-1, 0) == (long)stack_page, 80);
    CHECK(call(1, pipefd[1], stack_page, 8, 0) == 8, 81);
    child = call(57, 0, 0, 0, 0);
    if (child == 0) { *(volatile unsigned char *)stack_page = 1; return 82; }
    CHECK(child > 0 && call(61, child, (word)&status, 0, 0) == child && (status & 127) == 11, 83);
    CHECK(call(11, stack_page, PAGE, 0, 0) == 0, 84);
    CHECK(call(3, pipefd[0], 0, 0, 0) == 0 && call(3, pipefd[1], 0, 0, 0) == 0, 65);
    const char pass[] = "NORESERVE-128G-PASS\n";
    call(1, 1, (word)pass, sizeof(pass) - 1, 0);
    return 0;
}
