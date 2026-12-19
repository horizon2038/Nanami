/* Trace guest residency outside timed measurements. The initial read,
 * contiguous reads, non-contiguous reads and writes are separate checks. */
#define _GNU_SOURCE
#include <stdint.h>
#include <stdio.h>
#include <sys/mman.h>
#include <unistd.h>

enum { PAGES = 512, BYTES = PAGES * 4096 };
static unsigned char vec[PAGES];
static int inspect(void *addr, unsigned count, unsigned step) {
    if (mincore(addr, BYTES, vec)) return -1;
    unsigned total = 0;
    for (unsigned i = 0; i < PAGES; ++i) total += vec[i] & 1;
    printf("READ-AHEAD step=%u reads=%u offset=%lu resident=%u\n",
           step, count, (unsigned long)((uintptr_t)addr / 4096 % PAGES), total);
    return 0;
}

static int run(unsigned step) {
    void *p = mmap(NULL, BYTES, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (p == MAP_FAILED || inspect(p, 0, step)) return 1;
    volatile unsigned char *v = p;
    for (unsigned i = 0; i < 4; ++i) {
        if (v[i * step * 4096] || inspect(p, i + 1, step)) return 2;
    }
    v[0] = 37;
    v[step * 4096] = 71;
    if (mprotect(p, 4096, PROT_READ)) return 3;
    for (unsigned i = 0; i < PAGES; ++i) {
        if (v[4096 * i] != (i == 0 ? 37 : i == step ? 71 : 0) || v[4096*i + 4095]) return 4;
    }
    if (munmap(p, BYTES)) return 5;
    return 0;
}

int main(void) {
    if (sysconf(_SC_PAGESIZE) != 4096) return 6;
    for (unsigned step = 1; step <= 64; step *= 64) {
        int rc = run(step);
        if (rc) return rc;
    }
    puts("READ-AHEAD-PASS");
}
