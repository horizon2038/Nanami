/* A blocked thread must not inherit a sibling's running time. */
#define _GNU_SOURCE
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
#include <unistd.h>

static pthread_barrier_t ready;
static uint64_t active;

static uint64_t nanoseconds(struct timespec time) {
    return (uint64_t)time.tv_sec * 1000000000u + time.tv_nsec;
}

static uint64_t read_clock(clockid_t clock) {
    struct timespec time;
    if (clock_gettime(clock, &time) != 0) {
        perror("clock_gettime");
        exit(2);
    }
    return nanoseconds(time);
}

static void *worker(void *unused) {
    (void)unused;
    pthread_barrier_wait(&ready);
    uint64_t start = read_clock(CLOCK_THREAD_CPUTIME_ID);
    uint64_t deadline = read_clock(CLOCK_MONOTONIC) + 300000000;
    do {
        for (volatile int i = 0; i < 50000; ++i) {}
    } while (read_clock(CLOCK_MONOTONIC) < deadline);
    active = read_clock(CLOCK_THREAD_CPUTIME_ID) - start;
    pthread_barrier_wait(&ready);
    // Stay alive while the other thread reads this thread's clock.
    pthread_barrier_wait(&ready);
    return NULL;
}

int main(void) {
    struct timespec resolution;
    if (clock_getres(CLOCK_THREAD_CPUTIME_ID, &resolution) != 0) {
        perror("clock_getres");
        return 1;
    }
    pthread_t thread;
    if (pthread_barrier_init(&ready, NULL, 2) || pthread_create(&thread, NULL, worker, NULL)) {
        return 3;
    }
    clockid_t peer, process, self;
    if (pthread_getcpuclockid(thread, &peer) ||
        clock_getcpuclockid(getpid(), &process) || clock_getcpuclockid(0, &self) ||
        clock_getres(peer, &resolution) || !nanoseconds(resolution)) return 6;
    uint64_t group_start = read_clock(self);
    uint64_t peer_start = read_clock(peer);
    pthread_barrier_wait(&ready);
    uint64_t before = read_clock(CLOCK_THREAD_CPUTIME_ID);
    pthread_barrier_wait(&ready);
    uint64_t blocked = read_clock(CLOCK_THREAD_CPUTIME_ID) - before;
    uint64_t observed = read_clock(peer) - peer_start;
    pthread_barrier_wait(&ready);
    if (pthread_join(thread, NULL) || pthread_barrier_destroy(&ready)) {
        return 4;
    }
    uint64_t group = read_clock(process) - group_start;
    printf("tick=%lu active=%lu blocked=%lu ns\n", nanoseconds(resolution), active, blocked);
    printf("peer=%lu group=%lu ns\n", observed, group);
    if (!nanoseconds(resolution) || active < 30000000 || active > 400000000 || blocked > active / 2) {
        return 5;
    }
    if (observed < active || observed > active + 100000000 || group < observed) return 7;
    puts("THREAD-CLOCK-PASS");
    return 0;
}
