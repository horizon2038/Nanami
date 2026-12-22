// gcc -static -O2. Repeated identity calls install the private UtD receiver.
// Measure the final complete 64-page interval of a populated anonymous VMA.
#define _GNU_SOURCE
#include <stdint.h>
#include <stdio.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

static inline uint64_t ticks(void) {
    unsigned lo, hi;
    __asm__ volatile("lfence; rdtsc; lfence" : "=a"(lo), "=d"(hi) :: "memory");
    return ((uint64_t)hi << 32) | lo;
}

int main(void) {
    const size_t cluster = 64 * 4096, bytes = cluster * 3;
    volatile unsigned char *base = mmap(NULL, bytes, PROT_READ | PROT_WRITE,
                                        MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (base == MAP_FAILED) return 1;
    for (size_t i = 0; i < bytes; i += 4096) base[i] = 123;
    volatile unsigned char *p = (void *)(((uintptr_t)base + bytes - cluster) & ~(cluster - 1));
    pid_t child = syscall(SYS_fork);
    if (!child) {
        for (int i = 0; i < 512; ++i) if (syscall(SYS_getpid) <= 0) _exit(2);
        uint64_t start = ticks();
        for (int i = 0; i < 64; ++i) p[i * 4096] = i;
        uint64_t elapsed = ticks() - start;
        for (int i = 0; i < 64; ++i) if (p[i * 4096] != i) _exit(3);
        if (p[-4096] != 123) _exit(4);
        p[-4096] = 42; // Outside the interval. Must hand back to Alter.
        if (p[-4096] != 42) _exit(5);
        printf("UTD-COW 64 %lu\n", elapsed);
        fflush(stdout);
        _exit(0);
    }
    int status;
    if (child < 0 || waitpid(child, &status, 0) != child || status) return 6;
    for (size_t i = 0; i < bytes; i += 4096) if (base[i] != 123) return 7;
    if (munmap((void *)base, bytes)) return 8;
    puts("ALPHA-UTD-COW-PASS");
    return 0;
}
