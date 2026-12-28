/* Measure a CPU-bound section immediately after a burst of system calls.
 * An extra barrier or clock read at the transition can move the workers. */
#define _GNU_SOURCE
#include <cpuid.h>
#include <inttypes.h>
#include <pthread.h>
#include <sched.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

enum { WORKERS = 4, TRIALS = 6, REQUESTS = 48 };
enum operation { COMPUTE, SOCKET, MAP, TID, CASES };
static const char *const names[CASES] = {"compute", "socket", "map", "tid"};
static pthread_barrier_t gate;
static struct sample {
    unsigned start, busy, end;
    uint64_t before, after, value;
} samples[CASES][TRIALS][WORKERS];

static uint64_t now(void) {
    struct timespec t;
    if (syscall(SYS_clock_gettime, CLOCK_MONOTONIC, &t)) _exit(20);
    return (uint64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

static unsigned apic(void) {
    unsigned a, b, c, d;
    __cpuid(1, a, b, c, d);
    return b >> 24;
}

static void burst(unsigned op, int pair[2], unsigned id) {
    for (unsigned i = 0; i < REQUESTS; ++i) {
        if (op == SOCKET) {
            unsigned char value = i + id, reply;
            if (write(pair[1], &value, 1) != 1 || read(pair[0], &reply, 1) != 1 ||
                reply != value) _exit(13);
        } else if (op == MAP) {
            void *p = mmap(NULL, 4096, PROT_READ | PROT_WRITE,
                           MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
            if (p == MAP_FAILED || munmap(p, 4096)) _exit(14);
        } else if (op == TID) {
            if (syscall(SYS_gettid) <= 0) _exit(15);
        }
    }
}

static void *work(void *arg) {
    unsigned id = (uintptr_t)arg;
    int pair[2];
    if (socketpair(AF_UNIX, SOCK_STREAM, 0, pair)) _exit(12);
    for (unsigned trial = 0; trial < TRIALS; ++trial) {
        for (unsigned j = 0; j < CASES; ++j) {
            unsigned op = (j + trial) % CASES;
            struct sample *s = &samples[op][trial][id];
            int rc = pthread_barrier_wait(&gate);
            if (rc && rc != PTHREAD_BARRIER_SERIAL_THREAD) _exit(11);
            s->before = now();
            s->start = apic();
            burst(op, pair, id);
            s->busy = apic();
            uint64_t x = s->before | 1;
            for (unsigned i = 0; i < 12000000; ++i)
                x = (x ^ (x >> 13)) * UINT64_C(6364136223846793005) + 1;
            s->value = x;
            s->end = apic();
            s->after = now();
        }
    }
    if (close(pair[0]) || close(pair[1])) _exit(16);
    return NULL;
}

static void *idle(void *arg) {
    return arg;
}

int main(int argc, char **argv) {
    int pool = argc == 2 && !strcmp(argv[1], "--pool");
    if (argc != 1 && !pool) return 7;
    pthread_t threads[WORKERS];
    cpu_set_t mask;
    if (sched_getaffinity(0, sizeof mask, &mask)) return 1;
    printf("AFFINITY cpus=%d sysconf=%ld\n", CPU_COUNT(&mask), sysconf(_SC_NPROCESSORS_ONLN));
    if (pthread_barrier_init(&gate, NULL, WORKERS)) return 2;
    if (pool) {
        // The first peer can take the CPU vacated by a fork-local parent.
        // Exercise later workers, with the creating thread waiting in join.
        if (pthread_create(&threads[0], NULL, idle, NULL)) return 8;
        if (pthread_join(threads[0], NULL)) return 9;
    }
    const unsigned first = pool ? 0 : 1;
    for (unsigned i = first; i < WORKERS; ++i)
        if (pthread_create(&threads[i], NULL, work, (void *)(uintptr_t)i)) return 3;
    if (!pool) work(NULL);
    for (unsigned i = first; i < WORKERS; ++i)
        if (pthread_join(threads[i], NULL)) return 4;
    if (pthread_barrier_destroy(&gate)) return 5;

    uint64_t checksum = 0;
    for (unsigned op = 0; op < CASES; ++op) {
        for (unsigned trial = 0; trial < TRIALS; ++trial) {
            uint64_t start = UINT64_MAX, end = 0;
            printf("RUN %s %u", names[op], trial);
            for (unsigned id = 0; id < WORKERS; ++id) {
                const struct sample *s = &samples[op][trial][id];
                if (s->after <= s->before) return 6;
                if (start > s->before) start = s->before;
                if (end < s->after) end = s->after;
                checksum ^= s->value;
                printf(" %u/%u/%u", s->start, s->busy, s->end);
            }
            printf(" ns=%" PRIu64 "\n", end - start);
        }
    }
    printf("TRANSITION-PASS %" PRIx64 "\n", checksum);
    return 0;
}
