/* Time first accesses to disjoint slices of one or several anonymous mappings. */
#define _GNU_SOURCE
#include <inttypes.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>

#ifdef READ_FIRST
enum { READS = 1 };
#else
enum { READS = 0 };
#endif
enum { PAGE = 4096, PAGES = 512, SLICE = PAGES * PAGE, MAX_WORKERS = 4, SAMPLES = 9 };
static pthread_barrier_t ready, done;
static volatile unsigned char *areas[MAX_WORKERS];
static int stride, alternate, separate;

static uint64_t now(void) {
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t)) _exit(10);
    return (uint64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

static void sync_workers(pthread_barrier_t *barrier) {
    int status = pthread_barrier_wait(barrier);
    if (status && status != PTHREAD_BARRIER_SERIAL_THREAD) _exit(11);
}

static void *touch(void *arg) {
    int id = (int)(intptr_t)arg;
    for (int pass = 0; pass <= SAMPLES; ++pass) {
        sync_workers(&ready);
        volatile unsigned char *base = areas[id];
        for (int p = 0; p < PAGES; p += stride) {
            int page = alternate && (id & 1) ? PAGES - 1 - p : p;
            if (READS) {
                if (base[page * PAGE]) _exit(12);
            } else {
                base[page * PAGE] = (unsigned char)(1 + pass * MAX_WORKERS + id);
            }
        }
        sync_workers(&done);
    }
    return NULL;
}

static int measure(int workers, int step, int reverse) {
    pthread_t threads[MAX_WORKERS];
    uint64_t samples[SAMPLES];
    stride = step;
    alternate = reverse;
    if (pthread_barrier_init(&ready, NULL, workers + 1) ||
        pthread_barrier_init(&done, NULL, workers + 1)) return 1;
    for (int i = 0; i < workers; ++i)
        if (pthread_create(&threads[i], NULL, touch, (void *)(intptr_t)i)) return 2;
    for (int pass = 0; pass <= SAMPLES; ++pass) {
        // Publish every base before timing. Adjacent reservations can coalesce
        // into one VMA even when the application makes separate mmap calls.
        int count = separate ? workers : 1;
        size_t size = (size_t)(separate ? 1 : workers) * SLICE;
        for (int i = 0; i < count; ++i) {
            areas[i] = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_ANONYMOUS | MAP_PRIVATE, -1, 0);
            if (areas[i] == MAP_FAILED) return 3;
        }
        for (int i = count; i < workers; ++i) areas[i] = areas[0] + i * SLICE;
        uint64_t start = now();
        sync_workers(&ready);
        sync_workers(&done);
        uint64_t elapsed = now() - start;
        for (int i = 0; i < workers; ++i) {
            for (int p = 0; p < PAGES; ++p) {
                int index = reverse && (i & 1) ? PAGES - 1 - p : p;
                int expected = !READS && p % step == 0 ? 1 + pass * MAX_WORKERS + i : 0;
                volatile unsigned char *at = areas[i] + index * PAGE;
                if (*at != expected || at[PAGE - 1] != 0) return 4;
                if (READS && (p == 16 || p == 127)) {
                    // A write after reading a shared zero page must be private.
                    *at = (unsigned char)(i + 1);
                    if (*at != i + 1) return 4;
                }
            }
        }
        // A later worker's write must not change an earlier worker's page.
        if (READS) {
            for (int i = 0; i < workers; ++i) {
                int first = reverse && (i & 1) ? PAGES - 1 - 16 : 16;
                int second = reverse && (i & 1) ? PAGES - 1 - 127 : 127;
                if (areas[i][first * PAGE] != i + 1 || areas[i][second * PAGE] != i + 1)
                    return 4;
            }
        }
        for (int i = 0; i < count; ++i)
            if (munmap((void *)areas[i], size)) return 5;
        if (pass) {
            int j = pass - 1;
            while (j && samples[j-1] > elapsed) {
                samples[j] = samples[j-1];
                --j;
            }
            samples[j] = elapsed;
        }
    }
    for (int i = 0; i < workers; ++i) if (pthread_join(threads[i], NULL)) return 6;
    if (pthread_barrier_destroy(&ready) || pthread_barrier_destroy(&done)) return 7;
    printf("workers=%d stride=%d alternate=%d median-ns=%" PRIu64 " range=%" PRIu64 "-%" PRIu64 "\n",
           workers, step, reverse, samples[SAMPLES/2], samples[0], samples[SAMPLES - 1]);
    return 0;
}

int main(int argc, char **argv) {
    if (sysconf(_SC_PAGESIZE) != PAGE) return 8;
    separate = argc == 2 && !strcmp(argv[1], "--separate");
    int mixed = argc == 2 && !strcmp(argv[1], "--sparse-alternate");
    if (argc > 2 || (argc == 2 && !separate && !mixed && strcmp(argv[1], "--sparse"))) return 9;
    if (separate) puts("one-mmap-per-worker");
    if (READS) puts("first-access=read");
    int status = 0;
    if (argc == 1 || separate) {
        status = measure(1, 1, 0);
        if (!status) status = measure(MAX_WORKERS, 1, 0);
        if (!status) status = measure(MAX_WORKERS, 1, 1);
    }
    if (!status) status = measure(MAX_WORKERS, 16, mixed);
    if (status) return status;
    puts("ANONYMOUS-PARALLEL-PASS");
    return 0;
}
