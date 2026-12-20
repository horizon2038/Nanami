/* x86-64 Linux ABI. Compare individual raw calls with a batch using one
 * pair of timestamps. No libc calls or output inside the timing loops.
 * Only enable UTD_TRACE_PAGE with a matching diagnostic receiver. */
#define _GNU_SOURCE
#include <cpuid.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

enum { N = 2048, BATCH = 128, WARM = 64, ROUNDS = 5 };
static const struct operation {
    const char *name;
    long nr;
} ops[] = {
    {"empty", -1}, {"getpid", SYS_getpid}, {"gettid", SYS_gettid},
    {"getuid", SYS_getuid}, {"getppid", SYS_getppid}, {"getpgrp", SYS_getpgrp},
    {"brk", SYS_brk}, {"getgroups", SYS_getgroups}
};
enum { CASES = sizeof(ops) / sizeof(*ops) };
struct sample { uint32_t whole, deliver, dispatch, reply; };
static struct sample samples[ROUNDS][CASES][N];
static uint64_t batches[ROUNDS][CASES][N / BATCH];
static long ref[CASES];
static uint32_t buf[N];

static inline uint64_t stamp(void) {
    unsigned lo, hi;
    __asm__ volatile("lfence; rdtsc; lfence" : "=a"(lo), "=d"(hi) :: "memory");
    return ((uint64_t)hi << 32) | lo;
}

static inline long invoke(long nr) {
    register long r10 __asm__("r10") = 0;
    register long r8 __asm__("r8") = 0;
    register long r9 __asm__("r9") = 0;
    if (nr >= 0) {
        __asm__ volatile("syscall" : "+a"(nr) : "D"(0L), "S"(0L), "d"(0L),
                         "r"(r10), "r"(r8), "r"(r9) : "rcx", "r11", "memory", "cc");
    } else {
        __asm__ volatile("" : "+a"(nr) : "D"(0L), "S"(0L), "d"(0L),
                         "r"(r10), "r"(r8), "r"(r9) : "rcx", "r11", "memory", "cc");
    }
    return nr;
}

static uint64_t now(void) {
    struct timespec ts;
    if (syscall(SYS_clock_gettime, CLOCK_MONOTONIC, &ts)) _exit(2);
    return (uint64_t)ts.tv_sec * 1000000000 + ts.tv_nsec;
}

static unsigned apic(void) {
    unsigned a, b, c, d;
    __cpuid(1, a, b, c, d);
    return b >> 24;
}

static int cmp(const void *a, const void *b) {
    uint32_t x = *(const uint32_t *)a, y = *(const uint32_t *)b;
    return (x > y) - (x < y);
}

int main(int argc, char **argv) {
#ifdef UTD_TRACE_PAGE
    int split = argc == 2 && !strcmp(argv[1], "split");
    volatile uint32_t *rx = (volatile uint32_t *)(uintptr_t)UTD_TRACE_PAGE;
#else
    (void)argv;
    int split = 0;
#endif
    if (argc != 1 && !split) return 1;
    unsigned cpu = apic();
    memset(samples, 0xa5, sizeof(samples));
    memset(batches, 0xa5, sizeof(batches));
    for (unsigned j = 0; j < CASES; ++j) {
        ref[j] = invoke(ops[j].nr);
        if (j && ref[j] < 0) return 3;
    }
    uint64_t ns0 = now(), start = stamp();
    for (unsigned r = 0; r < ROUNDS; ++r) {
        for (unsigned c = 0; c < CASES; ++c) {
            unsigned j = (r+c) % CASES;
            long nr = ops[j].nr;
            for (unsigned w = 0; w < WARM; ++w)
                if (invoke(nr) != ref[j]) return 4;
            for (unsigned i = 0; i < N; ++i) {
                uint32_t a = stamp();
                long result = invoke(nr);
                uint32_t b = stamp();
                if (result != ref[j]) return 5;
                struct sample v = {.whole = b-a};
#ifdef UTD_TRACE_PAGE
                if (split && j) {
                    /* The special receiver records two low TSC words.
                     * Unsigned differences tolerate a counter wrap. */
                    uint32_t x = rx[0], y = rx[1];
                    if (x-a >= b-a || y-a >= b-a || x-a >= y-a) return 6;
                    v.deliver = x-a;
                    v.dispatch = y-x;
                    v.reply = b-y;
                }
#endif
                samples[r][j][i] = v;
            }
            for (unsigned i = 0; i < N / BATCH; ++i) {
                long mismatch = 0;
                uint64_t a = stamp();
                for (unsigned k = 0; k < BATCH; ++k) mismatch |= invoke(nr) ^ ref[j];
                uint64_t b = stamp();
                if (mismatch || b <= a || b-a > UINT32_MAX) return 7;
                batches[r][j][i] = b-a;
            }
        }
    }
    uint64_t last = stamp(), ns1 = now();
    if (apic() != cpu || last <= start || ns1 <= ns0) return 8;
    printf("FLOOR-CAL %u %lu %lu %d\n", cpu, last-start, ns1-ns0, split);
    for (unsigned j = 0; j < CASES; ++j) {
        for (unsigned r = 0; r < ROUNDS; ++r) {
            printf("FLOOR %s %u", ops[j].name, r);
            for (int k = 0; k < 4; ++k) {
                for (unsigned i = 0; i < N; ++i) {
                    struct sample v = samples[r][j][i];
                    buf[i] = k == 0 ? v.whole : k == 1 ? v.deliver : k == 2 ? v.dispatch : v.reply;
                }
                qsort(buf, N, sizeof(*buf), cmp);
                printf(" %u %u %u", buf[N/10], buf[N/2], buf[N*95/100]);
            }
            for (unsigned i = 0; i < N / BATCH; ++i) buf[i] = batches[r][j][i];
            qsort(buf, N/BATCH, sizeof(*buf), cmp);
            printf(" %u %u\n", buf[N/BATCH/2], BATCH);
        }
    }
    puts("FLOOR-PASS");
    return 0;
}
