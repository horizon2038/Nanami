/* A real glibc/dynamic-linker probe, not a replacement clock implementation.
 * Declared ABI keeps this optional fixture independent of host libc headers. */
typedef unsigned long word;
struct timespec { long sec, nsec; };
struct timeval { long sec, usec; };
static word nanos(struct timespec value);
static word stamp(void);
extern int printf(const char *, ...);
extern int clock_gettime(int, struct timespec *);
extern long syscall(long, ...);
extern word getauxval(word);
extern void *dlopen(const char *, int);
extern void *dlvsym(void *, const char *, const char *);
extern int fork(void);
extern int waitpid(int, int *, int);
extern void _exit(int);
extern int execl(const char *, const char *, ...);
extern int *__errno_location(void);
extern int fflush(void *);
struct symbol { unsigned name; unsigned char info, other; unsigned short section; word value, size; };
static word *clock_info(unsigned char *elf, void *function) {
    word phoff = *(word *)(elf + 32);
    unsigned short phnum = *(unsigned short *)(elf + 56);
    word *dynamic = 0;
    for (unsigned i = 0; i < phnum; ++i) {
        unsigned char *header = elf + phoff + i * 56;
        if (*(unsigned *)header == 2) { dynamic = (void *)(elf + *(word *)(header + 16)); }
    }
    if (!dynamic) { return 0; }
    for (; dynamic[0]; dynamic += 2) {
        if (dynamic[0] == 6) {
            struct symbol *symbols = (void *)(elf + dynamic[1]);
            if (elf + symbols[1].value != (unsigned char *)function
                || symbols[1].value + symbols[1].size + 32 > 4096) { return 0; }
            return (void *)(elf + symbols[1].value + symbols[1].size);
        }
    }
    return 0;
}
static word scope_packet[1034];
static int scope_clocks(void) {
    struct timespec time;
    for (int raw = 0; raw < 2; ++raw) {
        if (syscall(157, 15, "nscope.count", 0UL, 0UL, 0UL)) { return 20; }
        for (int i = 0; i < 4096; ++i) {
            int status;
            if (raw) { status = (int)syscall(228, 1, &time); }
            else { status = clock_gettime(1, &time); }
            if (status) { return 21; }
        }
        if (syscall(157, 15, "nscope.stop", 0UL, 0UL, 0UL)
            || syscall(157, 0x4e530001UL, scope_packet, sizeof(scope_packet), 0UL, 0UL) != sizeof(scope_packet)
            || scope_packet[0] != 0x00315043534e414eUL || scope_packet[5] != 1) { return 22; }
        word traps = scope_packet[8 + 228 * 2];
        printf("VDSO-SCOPE-CLOCK-TRAPS raw=%d count=%lu\n", raw, traps);
        if (traps != (word)(raw ? 4096 : 0)) { return 23; }
    }
    return 0;
}
static int fallback_cases(unsigned char *elf, void *function, word *original_info, void *get_tv, void *get_sec) {
    word memory = (word)syscall(9, 0UL, 8192UL, 3UL, 0x22UL, -1L, 0UL);
    if (memory == (word)-1) { return 30; }
    for (word i = 0; i < 4096; ++i) { ((unsigned char *)memory)[i] = elf[i]; }
    word *info = (void *)(memory + ((word)original_info - (word)elf));
    word *registers = (void *)(memory + 4096);
    int (*copy)(int, struct timespec *) = (void *)(memory + (word)function - (word)elf);
    for (int variant = 0; variant < 6; ++variant) {
        if (syscall(10, memory, 4096UL, 3UL)) { return 31; }
        info[0] = (word)registers;
        info[1] = 10000000;
        registers[0] = (info[1] << 32) | 0x2000;
        registers[2] = 1;
        registers[0xf0 / 8] = 1234;
        if (variant == 1) { registers[2] = 0; }
        if (variant == 2) { registers[0] &= ~0x2000UL; }
        if (variant == 3) { registers[0] += 1UL << 32; }
        if (variant == 4) {
            info[1] = 100000000;
            registers[0] = (info[1] << 32) | 0x2000;
            registers[0xf0 / 8] = (word)-1;
        }
        if (variant == 5) { info[0] = 0; }
        if (syscall(10, memory, 4096UL, 5UL)) { return 32; }
        struct timespec value;
        word before = stamp();
        if (copy(1, &value)) { return 33; }
        word after = stamp();
        if (variant == 0) {
            if (nanos(value) != 12340) { return 34; }
        } else if (nanos(value) < before || nanos(value) > after) { return 35; }
    }
    // A missing anchor or counter regression still has a healthy HPET.
    // None of the wall-clock entry points may publish that uptime as UTC.
    int (*tv)(struct timeval *, void *) = (void *)(memory + (word)get_tv - (word)elf);
    long (*sec)(long *) = (void *)(memory + (word)get_sec - (word)elf);
    for (int variant = 0; variant < 2; ++variant) {
        if (syscall(10, memory, 4096UL, 3UL)) { return 45; }
        info[0] = (word)registers;
        info[2] = 1;
        info[3] = variant ? 12341 : (word)-1;
        if (syscall(10, memory, 4096UL, 5UL)) { return 46; }
        struct timespec a, b, c;
        struct timeval d;
        long stored = -1;
        if (syscall(228, 0, &a) || copy(0, &b) || tv(&d, 0)) { return 47; }
        long seconds = sec(&stored);
        if (seconds != stored || syscall(228, 0, &c)
            || nanos(a) > nanos(b) || nanos(b) > nanos(c)
            || b.sec > d.sec || d.sec > stored || stored > c.sec) { return 47; }
    }
    if (syscall(11, memory, 8192UL)) { return 36; }
    printf("VDSO-FALLBACK-PASS disabled/narrow/period/overflow/null-source\n");
    return 0;
}
static word nanos(struct timespec value) { return (word)value.sec * 1000000000 + (word)value.nsec; }
static word stamp(void) {
    struct timespec value;
    if (syscall(228, 1, &value) != 0) { return 0; }
    return nanos(value);
}
int test_main(int argc, char **argv) {
    (void)argv;
    word base = getauxval(33);
    printf("VDSO-AUX=%lx\n", base);
    if (base == 0) {
        if (argc > 1 && argv[1][0] == 'l') {
            struct timespec value;
            word before = stamp();
            if (clock_gettime(1, &value)) { return 37; }
            word after = stamp();
            if (nanos(value) < before || nanos(value) > after) { return 38; }
            printf("VDSO-LEGACY-PASS no-aux/source-query-unsupported\n");
            return 0;
        }
        return 2;
    }
    unsigned char *elf = (void *)base;
    if (elf[0] != 0x7f || elf[1] != 'E' || elf[4] != 2) { return 3; }
    void *handle = dlopen("linux-vdso.so.1", 2);
    if (!handle) { return 4; }
    int (*direct)(int, struct timespec *) = dlvsym(handle, "__vdso_clock_gettime", "LINUX_2.6");
    if (!direct) { return 5; }
    word *info = clock_info(elf, (void *)direct);
    if (!info || !info[0] || !info[1]) { return 17; }
    if (argc > 1 && argv[1][0] == 's') { return scope_clocks(); }
    int (*tv)(struct timeval *, void *) = dlvsym(handle, "__vdso_gettimeofday", "LINUX_2.6");
    long (*sec)(long *) = dlvsym(handle, "__vdso_time", "LINUX_2.6");
    if (!tv || !sec) { return 40; }
    for (int i = 0; i < 32; ++i) {
        struct timeval a, b, c;
        long stored = -1;
        if (syscall(96, &a, 0) || tv(&b, 0) || syscall(96, &c, 0)) { return 41; }
        if (b.usec < 0 || b.usec >= 1000000
            || a.sec * 1000000 + a.usec > b.sec * 1000000 + b.usec
            || b.sec * 1000000 + b.usec > c.sec * 1000000 + c.usec) { return 42; }
        long seconds = sec(&stored);
        long next = sec(0);
        if (seconds != stored || seconds < c.sec || seconds > next
            || next > syscall(201, 0)) { return 43; }
    }
    for (int i = 0; i < 32; ++i) {
        struct timespec a, b, c;
        if (syscall(228, 0, &a) || direct(0, &b) || syscall(228, 0, &c)
            || nanos(a) > nanos(b) || nanos(b) > nanos(c)) { return 44; }
    }
    printf("VDSO-WALL-PASS clock_gettime/gettimeofday/time\n");
    int fallback = fallback_cases(elf, (void *)direct, info, (void *)tv, (void *)sec);
    if (fallback) { return fallback; }
    for (int i = 0; i < 64; ++i) {
        struct timespec a, b, c;
        if (syscall(228, 1, &a) || clock_gettime(1, &b) || syscall(228, 1, &c)) { return 6; }
        if (nanos(a) > nanos(b) || nanos(b) > nanos(c)) { return 7; }
        if (direct(1, &b) || b.nsec < 0 || b.nsec >= 1000000000) { return 8; }
    }
    /* The actual syscall fallback must work, not just return ENOSYS to libc. */
    struct timespec wall;
    if (direct(0, &wall) || wall.sec < 1000000000) { return 9; }
    long expected = syscall(228, 12345, &wall);
    int expected_errno = *__errno_location();
    if (expected != -1 || direct(12345, &wall) != -expected_errno) { return 10; }
    for (int sample = 0; sample < 3; ++sample) {
        word begin = stamp();
        for (int i = 0; i < 4096; ++i) {
            if (clock_gettime(1, &wall)) { return 11; }
        }
        printf("VDSO-GLIBC-4096-NS=%lu\n", stamp() - begin);
        begin = stamp();
        for (int i = 0; i < 4096; ++i) {
            if (syscall(228, 1, &wall)) { return 12; }
        }
        printf("VDSO-SYSCALL-4096-NS=%lu\n", stamp() - begin);
    }
    if (argc == 1) {
        if (fflush((void *)0)) { return 18; }
        int channel[2];
        if (syscall(22, channel)) { return 19; }
        int child = fork();
        if (child < 0) { return 13; }
        if (child == 0) {
            char token;
            syscall(3, channel[1]);
            if (syscall(0, channel[0], &token, 1) != 1) { _exit(24); }
            syscall(3, channel[0]);
            if (clock_gettime(1, &wall)) { _exit(14); }
            execl("/usr/bin/nanami-vdso-clock", "nanami-vdso-clock", "exec-child", (void *)0);
            _exit(15);
        }
        syscall(3, channel[0]);
        /* Removing the parent's alias/cap must not revoke the child's view.
         * This parent makes no more clock calls after deliberately unmapping. */
        if (syscall(11, info[0] & ~4095UL, 4096)) { _exit(25); }
        if (syscall(1, channel[1], "x", 1) != 1) { _exit(26); }
        syscall(3, channel[1]);
        int status = -1;
        if (waitpid(child, &status, 0) != child || status != 0) { _exit(16); }
        static const char pass[] = "VDSO-CLOCK-PASS initial/fork/parent-unmap/exec\n";
        syscall(1, 1, pass, sizeof(pass) - 1);
        _exit(0);
    }
    printf("VDSO-CLOCK-PASS %s\n", argc == 1 ? "initial/fork/exec" : "exec-child");
    return 0;
}
