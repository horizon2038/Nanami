// Build with gcc -O2 -static. Measure a populated run beyond the eager
// fork prefix. Child and parent both check bytes on either side of the fault.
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
    const size_t size = 128 * 4096;
    volatile unsigned char *p = mmap(NULL, size, PROT_READ | PROT_WRITE,
                                     MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (p == MAP_FAILED) return 1;
    for (size_t i = 0; i < 128; ++i) p[i * 4096] = i;
    int channel[2];
    if (pipe(channel)) return 2;
    for (unsigned n = 0; n < 24; ++n) {
        size_t page = 64 + n, i = page * 4096;
        uint64_t child;
        uint64_t start = ticks();
        pid_t pid = syscall(SYS_fork);
        if (!pid) {
            start = ticks();
            p[i] = 255;
            child = ticks() - start;
            if (p[i] != 255 || p[i - 4096] != page - 1 || p[i + 4096] != page + 1)
                _exit(3);
            _exit(write(channel[1], &child, sizeof child) != sizeof child);
        }
        uint64_t fork_ticks = ticks() - start;
        int status;
        if (pid < 0 || waitpid(pid, &status, 0) != pid || status ||
            read(channel[0], &child, sizeof child) != sizeof child) return 4;
        if (p[i] != page || p[i - 4096] != page - 1 || p[i + 4096] != page + 1) return 5;
        start = ticks();
        p[i] = 254;
        uint64_t parent = ticks() - start;
        if (p[i] != 254) return 6;
        p[i] = page;
        printf("COW %u %lu %lu %lu\n", n, fork_ticks, child, parent);
    }
    if (munmap((void *)p, size)) return 7;
    puts("ALPHA-PROCESS-COW-PASS");
    return 0;
}
