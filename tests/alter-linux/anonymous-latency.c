/* x86-64 Linux/Alter mmap, first access, dirty reuse and private COW.
 * Optional file fixture is at least 64 MiB of 'N'. One sample per row.
 * The sequential workloads touch one byte per page, not all cache lines. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
#include <x86intrin.h>

enum { PAGE = 4096 };
static const int kib[] = {4, 64, 256, 508, 512, 1024, 2044, 2048, 2052, 8192, 16384, 32768, 65536};
enum work { MAP_ONLY, FIRST, WRITE, SPARSE, READ, REUSE, CONFLICT, COW, FILE_READ, COUNT };
static const char *names[] = {"map", "first", "write", "sparse", "read", "reuse", "stride16m", "cow", "file"};
struct result { uint64_t map, access, release; size_t touched; };

static uint64_t stamp(void) {
    _mm_lfence();
    uint64_t t = __rdtsc();
    _mm_lfence();
    return t;
}

static _Noreturn void fail(const char *why) {
    perror(why);
    exit(1);
}

static unsigned char *acquire(size_t bytes, int fd) {
    int flags = MAP_PRIVATE | (fd < 0 ? MAP_ANONYMOUS : 0);
    void *p = mmap(NULL, bytes, PROT_READ | (fd < 0 ? PROT_WRITE : 0), flags, fd, 0);
    if (p == MAP_FAILED) fail("mmap");
    return p;
}

static void release(unsigned char *p, size_t bytes) {
    if (munmap(p, bytes)) fail("munmap");
}

static struct result measure(enum work work, size_t bytes, int fd) {
    if (work == REUSE) {
        unsigned char *dirty = acquire(bytes, -1);
        memset(dirty, 0xa5, bytes);
        release(dirty, bytes);
    }
    uint64_t start = stamp();
    unsigned char *p = acquire(bytes, work == FILE_READ ? fd : -1);
    uint64_t mapped = stamp(), access_start = mapped;
    volatile unsigned char *v = p;
    size_t stride = work == SPARSE ? 64 * PAGE : work == CONFLICT ? 4096 * PAGE : PAGE;
    size_t touched = 0;
    unsigned char observed = 0;
    if (work == COW) {
        for (size_t i = 0; i < bytes; i += PAGE) v[i] = 37;
        access_start = stamp();
        pid_t pid = fork();
        if (pid < 0) fail("fork");
        if (!pid) {
            for (size_t i = 0; i < bytes; i += PAGE) {
                if (v[i] != 37) _exit(2);
                v[i] = 73;
            }
            for (size_t i = 0; i < bytes; i += PAGE) if (v[i] != 73) _exit(3);
            _exit(0);
        }
        int status;
        if (waitpid(pid, &status, 0) != pid) fail("waitpid");
        if (status) { fprintf(stderr, "COW child status %d\n", status); exit(1); }
        touched = bytes / PAGE;
    } else if (work == FIRST) {
        v[0] = 1;
        touched = 1;
    } else if (work != MAP_ONLY) {
        for (size_t i = 0; i < bytes; i += stride) {
            if (work == WRITE || work == SPARSE || work == CONFLICT) v[i] = 1;
            else observed |= v[i] ^ (work == FILE_READ ? 'N' : 0);
            touched++;
        }
    }
    uint64_t accessed = stamp();
    if (work == COW) {
        for (size_t i = 0; i < bytes; i += PAGE) observed |= v[i] ^ 37;
    } else if (work == REUSE) {
        for (size_t i = 0; i < bytes; ++i) observed |= p[i];
    } else if (work == FIRST || work == WRITE || work == SPARSE || work == CONFLICT) {
        for (size_t i = 0; i < bytes; i += stride) {
            observed |= v[i] ^ 1;
            if (work == FIRST) break;
        }
    }
    if (observed) { errno = EIO; fail("incorrect memory contents"); }
    uint64_t freeing = stamp();
    release(p, bytes);
    return (struct result){mapped - start, accessed - access_start, stamp() - freeing, touched};
}

/* Keep previous mappings live. The single-map workloads release them too
 * early to exercise placement and write history across adjacent allocations. */
static int sequence(void) {
    enum { ROUNDS = 3, COUNT_PER_ROUND = 32, BYTES = 1024 * 1024 };
    static const unsigned char zero[PAGE];
    struct sample {
        uintptr_t base;
        uint64_t map, write, release;
    } samples[ROUNDS][COUNT_PER_ROUND];
    struct timespec begin, end;
    if (clock_gettime(CLOCK_MONOTONIC, &begin)) fail("clock");
    uint64_t start = stamp();
    for (int r = 0; r < ROUNDS; ++r) {
        struct sample *row = samples[r];
        for (int i = 0; i < COUNT_PER_ROUND; ++i) {
            uint64_t a = stamp();
            unsigned char *p = acquire(BYTES, -1);
            uint64_t b = stamp();
            for (size_t j = 0; j < BYTES; j += PAGE)
                p[j] = (unsigned char)(i + 1);
            uint64_t c = stamp();
            row[i] = (struct sample){(uintptr_t)p, b - a, c - b, 0};
        }
        for (int i = COUNT_PER_ROUND - 1; i >= 0; --i) {
            unsigned char *p = (unsigned char *)row[i].base;
            for (size_t j = 0; j < BYTES; j += PAGE) {
                if (p[j] != i + 1 || memcmp(p + j + 1, zero, PAGE - 1)) {
                    fprintf(stderr, "sequence mismatch round %d mapping %d page %zu\n",
                            r, i, j / PAGE);
                    return 1;
                }
            }
            /* Dirty untouched bytes before release for the next round. */
            memset(p, 0xa5, BYTES);
            uint64_t a = stamp();
            release(p, BYTES);
            row[i].release = stamp() - a;
        }
    }
    uint64_t last = stamp();
    if (clock_gettime(CLOCK_MONOTONIC, &end)) fail("clock");
    for (int r = 0; r < ROUNDS; ++r) {
        for (int i = 0; i < COUNT_PER_ROUND; ++i) {
            struct sample s = samples[r][i];
            int adjacent = i && s.base == samples[r][i - 1].base + BYTES;
            printf("SEQ %d %d %d %lu %lu %lu %lu\n", r, i, adjacent,
                   s.base / PAGE % 64, s.map, s.write, s.release);
        }
    }
    printf("CAL %lu %ld\n", last - start, (end.tv_sec - begin.tv_sec) * 1000000000L
           + end.tv_nsec - begin.tv_nsec);
    puts("SEQUENCE-PASS");
    return 0;
}

int main(int argc, char **argv) {
    if (argc == 2 && !strcmp(argv[1], "--sequence")) return sequence();
    int rounds = argc > 1 ? atoi(argv[1]) : 1;
    if (rounds <= 0 || argc > 3) return 2;
    int fd = -1;
    if (argc == 3) {
        fd = open(argv[2], O_RDONLY);
        struct stat st;
        if (fd < 0 || fstat(fd, &st)) fail("fixture");
        if (st.st_size < 64 * 1024 * 1024) { errno = EINVAL; fail("fixture"); }
    }
    struct timespec begin, end_time;
    if (clock_gettime(CLOCK_MONOTONIC, &begin)) fail("clock");
    uint64_t first = stamp();
    for (int r = 0; r < rounds; ++r) {
        for (size_t i = 0; i < sizeof(kib) / sizeof(*kib); i++) {
            struct result rows[COUNT];
            enum work end = fd < 0 ? FILE_READ : COUNT;
            for (enum work j = MAP_ONLY; j < end; ++j) rows[j] = measure(j, kib[i] * 1024, fd);
            for (enum work j = MAP_ONLY; j < end; ++j) {
                struct result row = rows[j];
                printf("MEM %d %d %s %zu %lu %lu %lu\n", r, kib[i], names[j],
                       row.touched, row.map, row.access, row.release);
            }
            fflush(stdout);
        }
    }
    uint64_t last = stamp();
    if (clock_gettime(CLOCK_MONOTONIC, &end_time)) fail("clock");
    printf("CAL %lu %ld\n", last - first, (end_time.tv_sec - begin.tv_sec) * 1000000000L
           + end_time.tv_nsec - begin.tv_nsec);
    if (fd >= 0) close(fd);
    puts("MEMORY-LATENCY-PASS");
}
