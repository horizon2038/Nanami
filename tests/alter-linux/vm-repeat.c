/* x86-64, dynamically linked. Measure bursts of short-lived one-page maps.
 * Include phase changes and sporadic first faults in the total, even when
 * the median operation in the burst needs no fault. */
#define _GNU_SOURCE
#include <cpuid.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

enum { PAGE = 4096, COUNT = 256, ROUNDS = 4 };
static const struct {
    const char *name;
    unsigned threshold;
    int write;
} patterns[] = {
    {"unused", 0, 0}, {"write", 8, 1}, {"sparse", 1, 1},
    {"half", 4, 1}, {"read", 8, 0}
};
enum { CASES = sizeof(patterns) / sizeof(*patterns), MODES = 2 };
struct sample { uint64_t map, touch, release, total; };
static struct sample samples[ROUNDS][CASES][MODES][COUNT];

static uint64_t ticks(void) {
    unsigned lo, hi;
    __asm__ volatile("lfence; rdtsc; lfence" : "=a"(lo), "=d"(hi) :: "memory");
    return ((uint64_t)hi << 32) | lo;
}

static uint64_t now(void) {
    struct timespec t;
    if (syscall(SYS_clock_gettime, CLOCK_MONOTONIC, &t)) exit(1);
    return (uint64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

static unsigned cpu(void) {
    unsigned a, b, c, d;
    __cpuid(1, a, b, c, d);
    return b >> 24;
}

static int compare(const void *a, const void *b) {
    uint64_t x = *(const uint64_t *)a, y = *(const uint64_t *)b;
    return (x > y) - (x < y);
}

static void burst(unsigned which, unsigned mode, struct sample *out) {
    int flags = MAP_PRIVATE | MAP_ANONYMOUS | (mode ? MAP_NORESERVE : 0);
    unsigned rng = 0x6911;
    for (unsigned i = 0; i < COUNT; i++) {
        /* Fixed sequence across versions and both policies. */
        rng = rng * 1664525u + 1013904223u;
        int touch = (rng >> 29) < patterns[which].threshold;
        uint64_t a = ticks();
        void *map = mmap(NULL, PAGE, PROT_READ | PROT_WRITE, flags, -1, 0);
        uint64_t b = ticks();
        if (map == MAP_FAILED) exit(2);
        volatile unsigned char *p = map;
        if (touch) {
            if (patterns[which].write) {
                p[0] = 97;
                if (p[0] != 97) exit(3);
            } else if (p[0]) exit(4);
            if (p[PAGE - 1]) exit(5);
        }
        uint64_t c = ticks();
        int rc = munmap(map, PAGE);
        uint64_t d = ticks();
        if (rc || b <= a || c <= b || d <= c) exit(6);
        out[i] = (struct sample){b-a, c-b, d-c, d-a};
    }
}

int main(void) {
    unsigned apic = cpu();
    burst(0, 0, samples[0][0][0]);
    burst(0, 1, samples[0][0][1]);
    uint64_t before = now(), first = ticks();
    for (unsigned r = 0; r < ROUNDS; ++r) {
        for (unsigned j = 0; j < CASES; ++j) {
            unsigned k = (j+r) % CASES;
            for (unsigned m = 0; m < MODES; ++m) {
                unsigned mode = (m+r+j) % MODES;
                burst(k, mode, samples[r][k][mode]);
            }
        }
    }
    uint64_t last = ticks(), after = now();
    if (cpu() != apic || after <= before || last <= first) return 7;
    printf("REPEAT-CAL %u %lu %lu\n", apic, last-first, after-before);
    for (unsigned r = 0; r < ROUNDS; ++r) {
        for (unsigned k = 0; k < CASES; ++k) {
            for (unsigned m = 0; m < MODES; ++m) {
                uint64_t map = 0, touch = 0, release = 0, total[COUNT];
                for (unsigned i = 0; i < COUNT; ++i) {
                    const struct sample *s = &samples[r][k][m][i];
                    map += s->map;
                    touch += s->touch;
                    release += s->release;
                    total[i] = s->total;
                }
                qsort(total, COUNT, sizeof(*total), compare);
                printf("REPEAT %u %s %s %u %lu %lu %lu %lu %lu\n", r,
                       patterns[k].name, m ? "noreserve" : "plain", COUNT,
                       map, touch, release, total[(COUNT*50+99)/100-1],
                       total[(COUNT*95+99)/100-1]);
            }
        }
    }
    puts("REPEAT-PASS");
    return 0;
}
