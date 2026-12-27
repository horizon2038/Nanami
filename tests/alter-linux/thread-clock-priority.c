/* CPU time under contention between a normal and a low priority task. */
#define _GNU_SOURCE
#include <inttypes.h>
#include <pthread.h>
#include <sched.h>
#include <semaphore.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/resource.h>
#include <time.h>
#include <unistd.h>

static sem_t ready;
static atomic_int stop;
static _Atomic uint64_t work;

static uint64_t now(clockid_t id) {
    struct timespec t;
    if (clock_gettime(id, &t)) exit(10);
    return (uint64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

static void *background(void *unused) {
    (void)unused;
    if (setpriority(PRIO_PROCESS, 0, 19) || getpriority(PRIO_PROCESS, 0) != 19) exit(11);
    if (sem_post(&ready)) exit(12);
    while (!atomic_load_explicit(&stop, memory_order_relaxed)) {
        for (volatile unsigned i = 0; i < 1000; ++i) {}
        atomic_fetch_add_explicit(&work, 1, memory_order_relaxed);
    }
    return NULL;
}

int main(void) {
    cpu_set_t allowed, one;
    if (sched_getaffinity(0, sizeof allowed, &allowed)) return 1;
    int cpu = CPU_SETSIZE - 1;
    while (cpu >= 0 && !CPU_ISSET(cpu, &allowed)) --cpu;
    if (cpu < 0) return 2;
    CPU_ZERO(&one);
    CPU_SET(cpu, &one);
    if (sched_setaffinity(0, sizeof one, &one) || getpriority(PRIO_PROCESS, 0)) return 3;

    pthread_t sibling;
    clockid_t clock;
    if (sem_init(&ready, 0, 0) || pthread_create(&sibling, NULL, background, NULL)) return 4;
    if (sem_wait(&ready) || pthread_getcpuclockid(sibling, &clock)) return 5;
    uint64_t low = now(clock), high = now(CLOCK_THREAD_CPUTIME_ID);
    uint64_t from = atomic_load(&work);
    uint64_t deadline = now(CLOCK_MONOTONIC) + 300000000;
    do {
        for (volatile unsigned i = 0; i < 100000; ++i) {}
    } while (now(CLOCK_MONOTONIC) < deadline);
    uint64_t boundary = atomic_load(&work);
    high = now(CLOCK_THREAD_CPUTIME_ID) - high;
    uint64_t during = now(clock);
    struct timespec rest = { .tv_nsec = 150000000 };
    if (nanosleep(&rest, NULL)) return 6;
    uint64_t alone = now(clock) - during;
    uint64_t end = atomic_load(&work);
    atomic_store(&stop, 1);
    if (pthread_join(sibling, NULL) || sem_destroy(&ready)) return 7;
    printf("cpu=%d normal-ns=%" PRIu64 " low-ns=%" PRIu64 " low-alone-ns=%" PRIu64
           " work-busy=%" PRIu64 " work-alone=%" PRIu64 "\n",
           cpu, high, during - low, alone, boundary - from, end - boundary);
    if (high < 220000000 || during - low > 70000000 || alone < 90000000) return 8;
    if (end == boundary || boundary - from >= end - boundary) return 9;
    puts("THREAD-CLOCK-PRIORITY-PASS");
    return 0;
}
