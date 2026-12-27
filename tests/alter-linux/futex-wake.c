/* Measure private wakes and two-way handoff with unrelated futex sleepers. */
#define _GNU_SOURCE
#include <errno.h>
#include <inttypes.h>
#include <limits.h>
#include <linux/futex.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

enum { SLEEPERS = 256, CALLERS = 4, CALLS = 1024, PAIRS = 256, WARMUP = 2, TRIALS = 7 };
static atomic_int gate, ready, turn;
static pthread_barrier_t start, done;

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "line %d: %s\n", __LINE__, #expr); exit(1); \
} } while (0)

static uint64_t now(void) {
    struct timespec t;
    CHECK(clock_gettime(CLOCK_MONOTONIC, &t) == 0);
    return (uint64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

static void sync_at(pthread_barrier_t *barrier) {
    int rc = pthread_barrier_wait(barrier);
    CHECK(rc == 0 || rc == PTHREAD_BARRIER_SERIAL_THREAD);
}

static void *sleeper(void *unused) {
    (void)unused;
    atomic_fetch_add(&ready, 1);
    CHECK(syscall(SYS_futex, &gate, FUTEX_WAIT_PRIVATE, 0, NULL, NULL, 0) == 0);
    CHECK(atomic_load(&gate) == 1);
    return NULL;
}

static void *caller(void *unused) {
    (void)unused;
    int independent = 0;
    for (int trial = -WARMUP; trial < TRIALS; ++trial) {
        sync_at(&start);
        for (int n = 0; n < CALLS; ++n) {
            CHECK(syscall(SYS_futex, &independent, FUTEX_WAKE_PRIVATE, 1, NULL, NULL, 0) == 0);
        }
        sync_at(&done);
    }
    return NULL;
}

static void *handoff(void *arg) {
    int mine = *(const int *)arg;
    for (int trial = -WARMUP; trial < TRIALS; ++trial) {
        sync_at(&start);
        for (int n = 0; n < PAIRS; ++n) {
            while (atomic_load(&turn) != mine) {
                long rc = syscall(SYS_futex, &turn, FUTEX_WAIT_PRIVATE, 1 - mine, NULL, NULL, 0);
                CHECK(rc == 0 || (rc == -1 && errno == EAGAIN));
            }
            atomic_store(&turn, 1 - mine);
            long count = syscall(SYS_futex, &turn, FUTEX_WAKE_PRIVATE, 1, NULL, NULL, 0);
            CHECK(count == 0 || count == 1);
        }
        sync_at(&done);
    }
    return NULL;
}

static void measure(int sleepers, int callers, int paired) {
    pthread_t threads[CALLERS];
    int ids[CALLERS];
    CHECK(pthread_barrier_init(&start, NULL, callers + 1) == 0);
    CHECK(pthread_barrier_init(&done, NULL, callers + 1) == 0);
    for (int i = 0; i < callers; ++i) {
        ids[i] = i;
        CHECK(pthread_create(&threads[i], NULL, paired ? handoff : caller, &ids[i]) == 0);
    }
    for (int trial = -WARMUP; trial < TRIALS; ++trial) {
        uint64_t begin = now();
        sync_at(&start);
        sync_at(&done);
        uint64_t elapsed = now() - begin;
        CHECK(atomic_load(&turn) == 0);
        if (trial >= 0) {
            printf("sleepers=%d callers=%d %s=%d ns=%" PRIu64 "\n",
                   sleepers, callers, paired ? "pairs" : "calls",
                   paired ? PAIRS : callers * CALLS, elapsed);
        }
    }
    for (int i = 0; i < callers; ++i) CHECK(pthread_join(threads[i], NULL) == 0);
    CHECK(pthread_barrier_destroy(&start) == 0);
    CHECK(pthread_barrier_destroy(&done) == 0);
}

int main(void) {
    pthread_t threads[SLEEPERS];
    pthread_attr_t attributes;
    CHECK(pthread_attr_init(&attributes) == 0);
    CHECK(pthread_attr_setstacksize(&attributes, 128 * 1024) == 0);
    int live = 0;
    const int counts[] = {0, 64, SLEEPERS};
    for (size_t i = 0; i < sizeof(counts) / sizeof(counts[0]); ++i) {
        while (live < counts[i]) {
            CHECK(pthread_create(&threads[live], &attributes, sleeper, NULL) == 0);
            ++live;
        }
        while (atomic_load(&ready) != live) usleep(1000);
        usleep(50000);
        measure(live, 1, 0);
        measure(live, CALLERS, 0);
        measure(live, 2, 1);
    }
    atomic_store(&gate, 1);
    CHECK(syscall(SYS_futex, &gate, FUTEX_WAKE_PRIVATE, INT_MAX, NULL, NULL, 0) == live);
    for (int i = 0; i < live; ++i) CHECK(pthread_join(threads[i], NULL) == 0);
    CHECK(pthread_attr_destroy(&attributes) == 0);
    puts("FUTEX-WAKE-PASS");
    return 0;
}
