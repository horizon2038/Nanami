/* Repeat private allocations across process exit. The child deliberately
 * exits with dirty memory. Its successor must see only zeroes. */
#define _GNU_SOURCE
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

enum { PAGE = 4096, LARGE = 2 << 20, BATCH = 64 };
static int child(unsigned index, size_t bytes) {
    static const unsigned char zero[PAGE];
    unsigned char *p = mmap(NULL, bytes, PROT_READ | PROT_WRITE,
                             MAP_PRIVATE | MAP_ANONYMOUS | MAP_POPULATE, -1, 0);
    if (p == MAP_FAILED) return 10;
    for (size_t off = 0; off < bytes; off += PAGE) {
        if (memcmp(p + off, zero, PAGE)) return 11;
        memset(p + off, 1 + (index + off / PAGE) % 255, PAGE);
    }
    if (bytes > PAGE && index % 8 == 7) {
        unsigned char *interior = p + LARGE + PAGE;
        if (mprotect(interior, PAGE, PROT_READ)) return 12;
        if (*interior != 1 + (index + LARGE / PAGE + 1) % 255) return 13;
        if (mprotect(interior, PAGE, PROT_READ | PROT_WRITE)) return 14;
        volatile unsigned char *check = interior;
        unsigned char old = *check;
        *check = old ^ 0xff;
        if (*check == old) return 16;
        *check = old;
    }
    for (size_t off = 0; off < bytes; off += PAGE) {
        unsigned char expected = 1 + (index + off / PAGE) % 255;
        if (p[off] != expected || p[off + PAGE - 1] != expected) return 15;
    }
    return 0;
}
static uint64_t now_ns(void) {
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t)) { perror("clock_gettime"); exit(1); }
    return (uint64_t)t.tv_sec * 1000000000 + (uint64_t)t.tv_nsec;
}
static unsigned long free_kib(void) {
    FILE *f = fopen("/proc/meminfo", "r");
    if (!f) { perror("meminfo"); exit(1); }
    char line[160];
    unsigned long kib;
    while (fgets(line, sizeof line, f)) {
        if (sscanf(line, "MemFree: %lu kB", &kib) == 1) {
            fclose(f);
            return kib;
        }
    }
    fputs("missing MemFree\n", stderr);
    exit(1);
}
int main(int argc, char **argv) {
    int large_bytes = 3 * LARGE;
    if (argc == 2 && !strcmp(argv[1], "--wide")) large_bytes = 10 * LARGE;
    else if (argc != 1) {
        fputs("usage: private-reuse [--wide]\n", stderr);
        return 2;
    }
    for (int batch = -1; batch < 4; ++batch) {
        int bytes = batch < 0 ? PAGE : large_bytes;
        unsigned long before = free_kib();
        uint64_t start = now_ns();
        for (unsigned i = 0; i < BATCH; ++i) {
            pid_t pid = fork();
            if (pid == -1) { perror("fork"); return 1; }
            if (!pid) _exit(child((unsigned)(batch + 1) * BATCH + i, bytes));
            int status;
            if (waitpid(pid, &status, 0) != pid) { perror("waitpid"); return 1; }
            if (!WIFEXITED(status) || WEXITSTATUS(status)) {
                fprintf(stderr, "batch %d child %u status=%d\n", batch, i, status);
                return 2;
            }
        }
        uint64_t elapsed = now_ns() - start;
        printf("PRIVATE-REUSE batch=%d count=%d bytes=%d ns=%" PRIu64 " before-kib=%lu after-kib=%lu\n",
               batch, BATCH, bytes, elapsed, before, free_kib());
    }
    puts("PRIVATE-REUSE-PASS");
    return 0;
}
