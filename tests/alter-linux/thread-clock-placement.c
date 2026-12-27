/* Two runnable workers on one CPU and a third on a separate CPU.
 * On a single-core system all three share one CPU. */
#define _GNU_SOURCE
#include <inttypes.h>
#include <pthread.h>
#include <sched.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
#include <unistd.h>

enum { WORKERS = 3 };
static pthread_barrier_t gate;
static struct worker {
    unsigned cpu;
    uint64_t elapsed;
} workers[WORKERS];

static uint64_t now(clockid_t clock) {
    struct timespec t;
    if (clock_gettime(clock, &t)) exit(10);
    return (uint64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

static void *run(void *arg) {
    struct worker *w = arg;
    cpu_set_t cpus;
    CPU_ZERO(&cpus);
    CPU_SET(w->cpu, &cpus);
    if (sched_setaffinity(0, sizeof cpus, &cpus)) exit(11);
    if (sched_getcpu() != (int)w->cpu) exit(12);
    int rc = pthread_barrier_wait(&gate);
    if (rc && rc != PTHREAD_BARRIER_SERIAL_THREAD) exit(13);
    uint64_t start = now(CLOCK_THREAD_CPUTIME_ID);
    uint64_t deadline = now(CLOCK_MONOTONIC) + 400000000;
    do {
        for (volatile int i = 0; i < 100000; ++i) {}
    } while (now(CLOCK_MONOTONIC) < deadline);
    w->elapsed = now(CLOCK_THREAD_CPUTIME_ID) - start;
    return NULL;
}

int main(void) {
    cpu_set_t cpus;
    if (sched_getaffinity(0, sizeof cpus, &cpus)) return 1;
    int first = -1, last = -1;
    for (int i = 0; i < CPU_SETSIZE; ++i) {
        if (CPU_ISSET(i, &cpus)) {
            if (first < 0) first = i;
            last = i;
        }
    }
    if (first < 0 || pthread_barrier_init(&gate, NULL, WORKERS)) return 2;
    struct timespec tick;
    if (clock_getres(CLOCK_PROCESS_CPUTIME_ID, &tick) || (!tick.tv_sec && !tick.tv_nsec)) return 9;
    uint64_t before = now(CLOCK_PROCESS_CPUTIME_ID);
    pthread_t threads[WORKERS];
    for (unsigned i = 0; i < WORKERS; ++i) {
        workers[i].cpu = i == 2 ? last : first;
        if (pthread_create(&threads[i], NULL, run, workers + i)) return 3;
    }
    for (unsigned i = 0; i < WORKERS; ++i)
        if (pthread_join(threads[i], NULL)) return 4;
    if (pthread_barrier_destroy(&gate)) return 5;
    uint64_t process = now(CLOCK_PROCESS_CPUTIME_ID) - before;
    uint64_t total = 0;
    for (unsigned i = 0; i < WORKERS; ++i) {
        printf("cpu=%u thread-ns=%" PRIu64 "\n", workers[i].cpu, workers[i].elapsed);
        total += workers[i].elapsed;
        if (workers[i].elapsed < 50000000 || workers[i].elapsed > 500000000) return 6;
    }
    printf("joined-ns=%" PRIu64 " process-ns=%" PRIu64 "\n", total, process);
    // The process keeps every joined worker's time, plus creation and
    // teardown. Allow a small discrepancy between successive samples.
    if (process + 10000000 < total || process > total + 100000000) return 14;
    if (first == last) {
        if (total < 300000000 || total > 550000000) return 7;
    } else {
        uint64_t shared = workers[0].elapsed + workers[1].elapsed;
        if (shared < 300000000 || shared > 550000000 || workers[2].elapsed < 300000000) return 8;
    }
    puts("THREAD-CLOCK-PLACEMENT-PASS");
    return 0;
}
