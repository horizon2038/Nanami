/* Linux x86-64. Alternate automatic placement with and without NORESERVE.
 * Save timestamps for each operation. Check data outside the timed interval. */
#define _GNU_SOURCE
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <time.h>
#include <x86intrin.h>

enum { PAGE = 4096, ROUNDS = 12 };
enum mode { UNTOUCHED, READ, FIRST, WRITE, MODES };
static const char *names[MODES] = {"none", "read", "first", "dense"};
static const int sizes[] = {4, 16, 64, 256, 512, 1024, 2048};
enum { SIZES = sizeof(sizes) / sizeof(sizes[0]) };
struct sample { uint64_t map, access, release; unsigned long alignment; };
static struct sample rows[ROUNDS][SIZES][MODES][2];

static uint64_t stamp(void) {
    _mm_lfence();
    uint64_t n = __rdtsc();
    _mm_lfence();
    return n;
}

static int measure(struct sample *row, size_t size, enum mode mode, int demand) {
    int flags = MAP_ANONYMOUS | MAP_PRIVATE | (demand ? MAP_NORESERVE : 0);
    uint64_t a = stamp();
    void *p = mmap(NULL, size, PROT_READ | PROT_WRITE, flags, -1, 0);
    uint64_t b = stamp();
    if (p == MAP_FAILED) {
        perror("mmap");
        return 1;
    }
    volatile unsigned char *v = p;
    unsigned char read = 0;
    if (mode == READ) read = v[0];
    if (mode == FIRST) v[0] = 0xa5;
    if (mode == WRITE) {
        for (size_t i = 0; i < size; i += PAGE) v[i] = 0x75;
    }
    uint64_t c = stamp();
    if (read || (mode == FIRST && (v[0] != 0xa5 || v[PAGE-1]))) return 2;
    if (mode == WRITE) {
        for (size_t i = 0; i < size; i += PAGE) {
            if (v[i] != 0x75 || v[i+PAGE-1]) return 3;
        }
    }
    unsigned long alignment = (uintptr_t)p / PAGE % 512;
    uint64_t d = stamp();
    int rc = munmap(p, size);
    uint64_t e = stamp();
    if (rc) {
        perror("munmap");
        return 4;
    }
    *row = (struct sample){b-a, c-b, e-d, alignment};
    return 0;
}

int main(void) {
    struct timespec start, end;
    if (clock_gettime(CLOCK_MONOTONIC, &start)) return 1;
    uint64_t a = stamp();
    for (int r = 0; r < ROUNDS; ++r) {
        for (int j = 0; j < SIZES; ++j) {
            int s = (j+r) % SIZES;
            for (int k = 0; k < MODES; ++k) {
                int m = (k+r) % MODES;
                for (int t = 0; t < 2; ++t) {
                    int v = (r+s+m+t) % 2;
                    int rc = measure(&rows[r][s][m][v], (size_t)sizes[s]*1024, m, v);
                    if (rc) {
                        fprintf(stderr, "policy error %d round %d size %d case %d flag %d\n",
                                rc, r, sizes[s], m, v);
                        return rc;
                    }
                }
            }
        }
    }
    uint64_t b = stamp();
    if (clock_gettime(CLOCK_MONOTONIC, &end)) return 1;
    for (int r = 0; r < ROUNDS; ++r) {
        for (int s = 0; s < SIZES; ++s) {
            for (int m = 0; m < MODES; ++m) {
                for (int v = 0; v < 2; ++v) {
                    struct sample x = rows[r][s][m][v];
                    printf("POLICY %d %d %s %d %lu %lu %lu %lu\n", r, sizes[s], names[m],
                           v, x.alignment, x.map, x.access, x.release);
                }
            }
        }
    }
    printf("POLICY-CAL %lu %ld\n", b-a, (end.tv_sec-start.tv_sec)*1000000000L
           + end.tv_nsec - start.tv_nsec);
    puts("POLICY-PASS");
}
