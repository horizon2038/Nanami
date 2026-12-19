/* Time writes to the holes between dirty pages. Seed the pages before timing
 * and check their contents after each pass. Both directions use the same
 * number of missing pages and the same address space size. */
#define _GNU_SOURCE
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

enum { PAGE = 4096, PAGES = 1024, BYTES = PAGE * PAGES, ROUNDS = 6 };
static volatile unsigned char private_byte = 1;

static uint64_t now(void) {
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t)) {
        perror("clock_gettime");
        exit(1);
    }
    return (uint64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

static unsigned char pattern(unsigned i) {
    return (unsigned char)(1 + i % 251);
}

static int measure(unsigned stride, int reverse, uint64_t *elapsed) {
    unsigned char *p = mmap(NULL, BYTES, PROT_READ | PROT_WRITE,
                            MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE, -1, 0);
    if (p == MAP_FAILED) return 1;
    volatile unsigned char *v = p;
    unsigned mask = stride - 1;
    unsigned sentinel = reverse ? 0 : mask;
    for (unsigned i = sentinel; i < PAGES; i += stride) {
        v[i * PAGE] = 0xa7;
        v[i * PAGE + PAGE - 1] = 0xb2;
    }
    uint64_t start = now();
    for (unsigned j = 0; j < PAGES; ++j) {
        unsigned i = reverse ? PAGES - 1 - j : j;
        if ((i & mask) != sentinel) v[i * PAGE] = pattern(i);
    }
    uint64_t finish = now();
    if (finish <= start) return 2;
    *elapsed = finish - start;
    for (unsigned i = 0; i < PAGES; ++i) {
        int seeded = (i & mask) == sentinel;
        if (v[i * PAGE] != (seeded ? 0xa7 : pattern(i))
            || v[i * PAGE + 1] || v[i * PAGE + PAGE - 1] != (seeded ? 0xb2 : 0)) {
            fprintf(stderr, "bad page %u stride %u reverse %d\n", i, stride, reverse);
            return 3;
        }
    }
    return munmap(p, BYTES) != 0;
}

int main(void) {
    pid_t child = fork();
    if (child < 0) return 1;
    if (!child) {
        private_byte = 2;
        _exit(private_byte != 2);
    }
    int status;
    if (waitpid(child, &status, 0) != child || status || private_byte != 1) return 2;
    const unsigned strides[] = {8, 16, 32, 64};
    uint64_t times[ROUNDS][4][2];
    for (int r = 0; r < ROUNDS; ++r) {
        for (int s = 0; s < 4; ++s) {
            int k = (s + r) % 4;
            for (int j = 0; j < 2; ++j) {
                int reverse = (j + r) % 2;
                if (measure(strides[k], reverse, &times[r][k][reverse])) return 3;
            }
        }
    }
    for (int r = 0; r < ROUNDS; ++r) {
        for (int k = 0; k < 4; ++k)
            printf("FRAG %d %u %lu %lu\n", r, strides[k], times[r][k][0], times[r][k][1]);
    }
    puts("FRAGMENT-PASS");
}
