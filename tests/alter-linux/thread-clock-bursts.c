/* Only one thread has work at a time. Read each CPU clock just twice,
 * leaving the repeated semaphore waits between the two observations. */
#define _GNU_SOURCE
#include <errno.h>
#include <inttypes.h>
#include <pthread.h>
#include <semaphore.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>

enum { WORKERS = 4, ROUNDS = 64 };
static sem_t turn[WORKERS];
static pthread_barrier_t ready;
static struct worker {
    unsigned id;
    uint64_t cpu_ns, busy_ns;
} workers[WORKERS];

static uint64_t now(clockid_t id) {
    struct timespec t;
    if (clock_gettime(id, &t)) exit(10);
    return (uint64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

static void wait_ready(void) {
    int rc = pthread_barrier_wait(&ready);
    if (rc && rc != PTHREAD_BARRIER_SERIAL_THREAD) exit(11);
}

static void *run(void *arg) {
    struct worker *w = arg;
    const uint64_t work = 200000u << w->id;
    wait_ready();
    uint64_t start = now(CLOCK_THREAD_CPUTIME_ID);
    for (unsigned round = 0; round < ROUNDS; ++round) {
        while (sem_wait(&turn[w->id])) {
            if (errno != EINTR) exit(12);
        }
        uint64_t before = now(CLOCK_MONOTONIC), elapsed;
        do {
            for (volatile unsigned i = 0; i < 1000; ++i) {}
            elapsed = now(CLOCK_MONOTONIC) - before;
        } while (elapsed < work);
        w->busy_ns += elapsed;
        if (sem_post(&turn[(w->id + 1) % WORKERS])) exit(13);
    }
    w->cpu_ns = now(CLOCK_THREAD_CPUTIME_ID) - start;
    return NULL;
}

int main(void) {
    pthread_t threads[WORKERS];
    if (pthread_barrier_init(&ready, NULL, WORKERS + 1)) return 1;
    for (unsigned i = 0; i < WORKERS; ++i) {
        workers[i].id = i;
        if (sem_init(&turn[i], 0, i == 0)) return 2;
        if (pthread_create(&threads[i], NULL, run, &workers[i])) return 3;
    }
    uint64_t start = now(CLOCK_PROCESS_CPUTIME_ID);
    uint64_t wall = now(CLOCK_MONOTONIC);
    wait_ready();
    for (unsigned i = 0; i < WORKERS; ++i) {
        if (pthread_join(threads[i], NULL)) return 4;
    }
    wall = now(CLOCK_MONOTONIC) - wall;
    uint64_t group = now(CLOCK_PROCESS_CPUTIME_ID) - start;
    uint64_t sum = 0;
    int failed = 0;
    for (unsigned i = 0; i < WORKERS; ++i) {
        const struct worker *w = &workers[i];
        printf("worker=%u busy=%" PRIu64 " cpu=%" PRIu64 " ns\n", i, w->busy_ns, w->cpu_ns);
        // Allow for wake overhead and host preemption. Counting time
        // spent waiting for the other three workers exceeds this margin.
        if (w->cpu_ns < (100000u << i) * ROUNDS || w->cpu_ns > w->busy_ns + wall / 4)
            failed = 1;
        sum += w->cpu_ns;
        if (sem_destroy(&turn[i])) return 5;
    }
    if (pthread_barrier_destroy(&ready)) return 6;
    printf("worker-sum=%" PRIu64 " group=%" PRIu64 " wall=%" PRIu64 " ns\n", sum, group, wall);
    if (failed || group < sum || group > 2 * wall) return 7;
    puts("THREAD-CLOCK-BURSTS-PASS");
    return 0;
}
