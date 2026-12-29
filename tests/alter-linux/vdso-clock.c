/* A real glibc/dynamic-linker probe, not a replacement clock implementation.
 * Declared ABI keeps this optional fixture independent of host libc headers. */
typedef unsigned long word;
struct timespec { long sec, nsec; };
static word nanos(struct timespec value);
static word stamp(void);
extern int printf(const char *, ...);
extern int clock_gettime(int, struct timespec *);
extern int clock_getres(int, struct timespec *);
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

#if defined(__x86_64__)
/* Optional diagnostic for the same dynamic executable on Linux and Alter.
 * Keep the lazy linker, printing and percentile calculation outside the
 * timestamp brackets. TSC deltas include preemption and VM exits. */
extern void qsort(void *, word, word, int (*)(const void *, const void *));
static int compare_ticks(const void *a, const void *b) {
    word x = *(const word *)a, y = *(const word *)b;
    return (x > y) - (x < y);
}
static word tsc(void) {
    unsigned low, high;
    __asm__ volatile("lfence; rdtsc; lfence" : "=a"(low), "=d"(high) :: "memory");
    return ((word)high << 32) | low;
}
static unsigned apic_id(void) {
    unsigned a = 1, b;
    __asm__ volatile("cpuid" : "+a"(a), "=b"(b) : : "ecx", "edx", "memory");
    return b >> 24;
}
static int trap_clock(int id, struct timespec *value) {
    return (int)syscall(228, id, value);
}
static int trap_res(int id, struct timespec *value) {
    return (int)syscall(229, id, value);
}

static int check_resolution(void *handle, int require_symbol) {
    typedef int (*read_res)(int, struct timespec *);
    read_res direct = dlvsym(handle, "__vdso_clock_getres", "LINUX_2.6");
    if (require_symbol && !direct) return 45;
    const read_res paths[] = {trap_res, clock_getres, direct};
    const char *names[] = {"syscall", "glibc", "vdso"};
    int count = direct ? 3 : 2;
    for (int id = -1; id <= 11; ++id) {
        for (int empty = 0; empty < 2; ++empty) {
            struct timespec reference = {-1, -1};
            int rc = trap_res(id, empty ? 0 : &reference);
            int expected = rc ? -*__errno_location() : 0;
            for (int j = 1; j < count; ++j) {
                struct timespec value = {-1, -1};
                int status = paths[j](id, empty ? 0 : &value);
                if (j == 1 && status) status = -*__errno_location();
                if (status != expected || value.sec != reference.sec ||
                    value.nsec != reference.nsec) return 46;
            }
        }
    }
    enum { WARM = 48, N = 2048 };
    static word ticks[3][N];
    unsigned cpu = apic_id();
    struct timespec reference;
    if (trap_res(1, &reference)) return 47;
    word before = stamp(), first = tsc();
    for (int i = -WARM; i < N; ++i) {
        for (int p = 0; p < count; ++p) {
            int j = (i + WARM + p) % count;
            struct timespec value = {-1, -1};
            word start = tsc();
            int rc = paths[j](1, &value);
            word end = tsc();
            if (rc || value.sec != reference.sec || value.nsec != reference.nsec ||
                end <= start) return 48;
            if (i >= 0) ticks[j][i] = end - start;
        }
    }
    word last = tsc(), after = stamp();
    if (cpu != apic_id() || last <= first || after <= before) return 49;
    printf("RES-CAL ticks=%lu ns=%lu symbol=%d\n", last-first, after-before, !!direct);
    for (int j = 0; j < count; ++j) {
        word *v = ticks[j];
        qsort(v, N, sizeof(*v), compare_ticks);
        printf("RES-TSC path=%s apic=%u n=%d median=%lu p95=%lu p99=%lu\n",
               names[j], cpu, N, v[N/2-1] + (v[N/2]-v[N/2-1])/2,
               v[(N*95+99)/100-1], v[(N*99+99)/100-1]);
    }
    return 0;
}
static int clock_latency(int (*direct)(int, struct timespec *)) {
    enum { WARM = 48, COUNT = 2048 };
    static word ticks[3][COUNT];
    int (*const read_time[])(int, struct timespec *) = {direct, clock_gettime, trap_clock};
    const char *const path[] = {"vdso", "glibc", "syscall"};
    unsigned cpu = apic_id();
    struct timespec value;
    word last = 0;
    for (int i = -WARM; i < COUNT; ++i) {
        for (int j = 0; j < 3; ++j) {
            word start = tsc();
            int rc = read_time[j](1, &value);
            word end = tsc();
            if (rc || end <= start || value.nsec < 0 || value.nsec >= 1000000000
                || nanos(value) < last) { return 43; }
            last = nanos(value);
            if (i >= 0) { ticks[j][i] = end - start; }
        }
    }
    if (apic_id() != cpu) { return 44; }
    for (int j = 0; j < 3; ++j) {
        word *v = ticks[j];
        qsort(v, COUNT, sizeof(*v), compare_ticks);
        printf("CLOCK-TSC path=%s apic=%u n=%d median=%lu p95=%lu p99=%lu\n",
               path[j], cpu, COUNT, v[COUNT / 2 - 1] + (v[COUNT / 2] - v[COUNT / 2 - 1]) / 2,
               v[(COUNT * 95 + 99) / 100 - 1], v[(COUNT * 99 + 99) / 100 - 1]);
    }
    return 0;
}
#endif

/* .text ends with TSC reference, reference ns, Hz, RTC epoch, origin,
 * HPET pointer and period. Return the last pair, also used by HPET-only
 * images. Several public entry points share this section. */
static word *clock_info(unsigned char *elf, void *function) {
    word sections = *(word *)(elf + 40);
    unsigned count = *(unsigned short *)(elf + 60);
    if (sections > 4096 || count > (4096 - sections) / 64) { return 0; }
    for (unsigned i = 1; i < count; ++i) {
        word *entry = (void *)(elf + sections + i * 64);
        if (!(entry[1] & 4)) { continue; }
        word offset = entry[3], size = entry[4];
        if (offset > 4096 || size < 56 || size > 4096 - offset
            || (word)function - (word)elf - offset >= size - 16) { return 0; }
        return (void *)(elf + offset + size - 16);
    }
    return 0;
}

static int check_wall_time(void *handle, int (*clock)(int, struct timespec *)) {
    struct timeval { long sec, usec; };
    long (*seconds)(long *) = dlvsym(handle, "__vdso_time", "LINUX_2.6");
    int (*tv)(struct timeval *, void *) = dlvsym(handle, "__vdso_gettimeofday", "LINUX_2.6");
    if (!seconds || !tv) { return 39; }
    for (int i = 0; i < 8; ++i) {
        struct timespec before, now, after;
        struct timeval value;
        long stored = -1;
        if (syscall(228, 0, &before) || clock(0, &now) || tv(&value, 0)) { return 40; }
        long a = seconds(&stored), b = seconds(0);
        if (syscall(228, 0, &after)) { return 41; }
        word us = (word)value.sec * 1000000 + value.usec;
        if (value.usec < 0 || value.usec >= 1000000 || nanos(before) > nanos(now)
            || nanos(now) / 1000 > us || us > nanos(after) / 1000
            || stored != a || value.sec > a || a > b || b > after.sec) { return 42; }
    }
    printf("VDSO-WALL-PASS clock_gettime/gettimeofday/time\n");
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
static int fallback_cases(unsigned char *elf, void *function, word *original_info) {
    word memory = (word)syscall(9, 0UL, 8192UL, 3UL, 0x22UL, -1L, 0UL);
    if (memory == (word)-1) { return 30; }
    for (word i = 0; i < 4096; ++i) { ((unsigned char *)memory)[i] = elf[i]; }
    word *info = (void *)(memory + ((word)original_info - (word)elf));
    word *registers = (void *)(memory + 4096);
    int (*copy)(int, struct timespec *) = (void *)(memory + (word)function - (word)elf);
    for (int variant = 0; variant < 8; ++variant) {
        if (syscall(10, memory, 4096UL, 3UL)) { return 31; }
        /* Exercise both readers in the private image even if the live
         * vDSO selected the other one. Never change its constants. */
        info[-3] = 0;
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
        if (variant >= 6) {
            info[-5] = variant == 6 ? (word)-1 : 0;
            info[-4] = (word)-1;
            info[-3] = 1000000000;
        }
        if (syscall(10, memory, 4096UL, 5UL)) { return 32; }
        struct timespec value;
        word before = stamp();
        if (copy(1, &value)) { return 33; }
        word after = stamp();
        if (variant == 0) {
            if (nanos(value) != 12340) { return 34; }
        } else if (nanos(value) < before || nanos(value) > after) { return 35; }
    }
    if (syscall(11, memory, 8192UL)) { return 36; }
    printf("VDSO-FALLBACK-PASS disabled/narrow/period/overflow/null-source\n");
    printf("VDSO-TSC-PASS underflow/overflow hz=%lu\n", original_info[-3]);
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
#if defined(__x86_64__)
    if (argc > 1 && argv[1][0] == 'b') { return clock_latency(direct); }
    if (argc > 1 && (argv[1][0] == 'r' || argv[1][0] == 'c')) {
        return check_resolution(handle, argv[1][0] == 'r');
    }
#endif
    word *info = clock_info(elf, (void *)direct);
    if (!info || !info[0] || !info[1]) { return 17; }
    if (argc > 1 && argv[1][0] == 's') { return scope_clocks(); }
    int wall_status = check_wall_time(handle, direct);
    if (wall_status) { return wall_status; }
    if (argc > 1 && argv[1][0] == 'w') {
        printf("VDSO-WALL-ANCHOR=%s\n", info[-2] == (word)-1 ? "unavailable" : "present");
        return 0;
    }
    int fallback = fallback_cases(elf, (void *)direct, info);
    if (fallback) { return fallback; }
    for (int i = 0; i < 64; ++i) {
        struct timespec a, b, c;
        if (syscall(228, 1, &a) || clock_gettime(1, &b) || syscall(228, 1, &c)) { return 6; }
        if (nanos(a) > nanos(b) || nanos(b) > nanos(c)) { return 7; }
        if (direct(1, &b) || b.nsec < 0 || b.nsec >= 1000000000) { return 8; }
    }
    struct timespec wall;
    if (direct(0, &wall) || wall.sec < 1000000000) { return 9; }
    /* An unsupported ID must still execute the original syscall. */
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
