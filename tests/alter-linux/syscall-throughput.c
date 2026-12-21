/* Complement syscall-latency with concurrent batches. Run this as a separate
 * process on an ordinary guest boot with its normal task placement policy. */
#define _GNU_SOURCE
#include <cpuid.h>
#include <pthread.h>
#include <sched.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/syscall.h>
#include <sys/uio.h>
#include <time.h>
#include <unistd.h>

enum { MAX_WORKERS = 4, WARM = 2, SAMPLES = 7 };
#ifdef TEAM_LARGE_PAGE
enum { MAP_BYTES = 2 << 20 };
#else
enum { MAP_BYTES = 4096 };
#endif
enum operation { PID_CALL, UNIX_PAIR, MAP_EMPTY, MAP_WRITE, PARENT, GROUP, MIXED, OPERATIONS };
static const char *const names[] = {"getpid", "unix64", "map_release", "map_write_release",
                                    "getppid", "getpgrp", "family_mix"};
static const unsigned reps[] = {2048, 128, 128, 128, 2048, 2048, 2048};
static const enum operation standard[] = {PID_CALL, UNIX_PAIR, MAP_EMPTY, MAP_WRITE};
static const enum operation family[] = {PID_CALL, PARENT, GROUP, MIXED};
static const enum operation *cases = standard;
enum { CASES = sizeof(standard) / sizeof(*standard) };
_Static_assert(sizeof(standard) == sizeof(family), "suite size");
static unsigned workers;
static int linux_init;
static int track_placement;
static pthread_barrier_t barrier;
static long process, parent, group;

struct record {
    uint64_t start, end;
    unsigned before, after;
};
static struct record results[MAX_WORKERS][SAMPLES][OPERATIONS];

static uint64_t now(void) {
    struct timespec t;
    if (syscall(SYS_clock_gettime, CLOCK_MONOTONIC, &t)) _exit(20);
    return (uint64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

static uint64_t ticks(void) {
    unsigned lo, hi;
    __asm__ volatile("lfence; rdtsc; lfence" : "=a"(lo), "=d"(hi) :: "memory");
    return ((uint64_t)hi << 32) | lo;
}

static unsigned apic(void) {
    unsigned a, b, c, d;
    __cpuid(1, a, b, c, d);
    return b >> 24;
}

static void sync_workers(void) {
    if (workers == 1) return;
    int status = pthread_barrier_wait(&barrier);
    if (status && status != PTHREAD_BARRIER_SERIAL_THREAD) _exit(21);
}

static void *run(void *arg) {
    unsigned id = (uintptr_t)arg;
    if (linux_init) {
        cpu_set_t set;
        CPU_ZERO(&set);
        CPU_SET(id, &set);
        if (sched_setaffinity(0, sizeof(set), &set)) _exit(22);
    }
    int fds[2];
    if (socketpair(AF_UNIX, SOCK_STREAM, 0, fds)) _exit(23);
    unsigned char input[64] = {0}, output[64] = {0};
    struct iovec send = {input, sizeof(input)}, receive = {output, sizeof(output)};
    struct msghdr message = {.msg_iov = &receive, .msg_iovlen = 1};
    for (unsigned round = 0; round < WARM + SAMPLES; ++round) {
        for (unsigned j = 0; j < CASES; ++j) {
            unsigned op = cases[(j + round) % CASES];
            struct record *r = &results[id][round < WARM ? 0 : round-WARM][op];
            sync_workers();
            r->before = apic();
            r->start = ticks();
            for (unsigned i = 0; i < reps[op]; ++i) {
                if (op == PID_CALL) {
                    if (syscall(SYS_getpid) != process) _exit(24);
                } else if (op == PARENT) {
                    if (syscall(SYS_getppid) != parent) _exit(30);
                } else if (op == GROUP) {
                    if (syscall(SYS_getpgrp) != group) _exit(31);
                } else if (op == MIXED) {
                    if ((i & 1) ? syscall(SYS_getppid) != parent : syscall(SYS_getpgrp) != group)
                        _exit(32);
                } else if (op == UNIX_PAIR) {
                    input[63] = (unsigned char)(i + id);
                    if (writev(fds[0], &send, 1) != 64 ||
                        recvmsg(fds[1], &message, MSG_DONTWAIT) != 64 ||
                        output[63] != input[63]) _exit(25);
                } else {
                    void *p = mmap(NULL, MAP_BYTES, PROT_READ | PROT_WRITE,
                                   MAP_ANONYMOUS | MAP_PRIVATE, -1, 0);
                    if (p == MAP_FAILED) _exit(26);
                    if (op == MAP_WRITE) {
                        volatile unsigned char *v = p;
                        v[0] = 42;
                        if (v[0] != 42 || v[MAP_BYTES - 1]) _exit(27);
                    }
                    if (munmap(p, MAP_BYTES)) _exit(28);
                }
            }
            r->end = ticks();
            r->after = apic();
            if (r->end <= r->start || (!track_placement && r->before != r->after)) _exit(29);
        }
    }
    sync_workers();
    close(fds[0]);
    close(fds[1]);
    return NULL;
}

int main(int argc, char **argv) {
    process = syscall(SYS_getpid);
    linux_init = process == 1 && argc == 1;
    if (argc >= 3 && !strcmp(argv[argc-1], "--family")) {
        cases = family;
        parent = syscall(SYS_getppid);
        group = syscall(SYS_getpgrp);
        if (parent <= 0 || group <= 0) return 8;
        --argc;
    }
    if (argc == 3 && !strcmp(argv[2], "--track-placement")) {
        track_placement = 1;
        --argc;
    }
    if (linux_init) {
        cpu_set_t set;
        if (sched_getaffinity(0, sizeof(set), &set)) return 2;
        workers = CPU_COUNT(&set);
    } else if (argc == 2 && !strcmp(argv[1], "auto")) {
        /* The test machines use one socket and one thread per core. */
        unsigned a, b, c, d;
        __cpuid(1, a, b, c, d);
        workers = (b >> 16) & 255;
        if (!workers) workers = 1;
    } else if (argc == 2 && (!strcmp(argv[1], "1") || !strcmp(argv[1], "4"))) {
        workers = argv[1][0] - '0';
    }
    if (workers != 1 && workers != MAX_WORKERS) return 3;
    if (pthread_barrier_init(&barrier, NULL, workers)) return 4;
    pthread_t threads[MAX_WORKERS];
    uint64_t a = now(), first = ticks();
    for (unsigned i = 1; i < workers; ++i)
        if (pthread_create(&threads[i], NULL, run, (void *)(uintptr_t)i)) return 5;
    run(NULL);
    for (unsigned i = 1; i < workers; ++i)
        if (pthread_join(threads[i], NULL)) return 6;
    uint64_t last = ticks(), b = now();
    if (pthread_barrier_destroy(&barrier) || last <= first || b <= a) return 7;
    printf("%s %u %lu %lu\n", track_placement ? "TEAM-TRACK-CAL" : "TEAM-CAL",
           workers, last-first, b-a);
    for (unsigned round = 0; round < SAMPLES; ++round) {
        for (unsigned j = 0; j < CASES; ++j) {
            unsigned op = cases[j];
            for (unsigned i = 0; i < workers; ++i) {
                const struct record *r = &results[i][round][op];
                if (track_placement)
                    printf("TEAM-TRACK %s %u %u %u %u %u %lu %lu\n", names[op], round, i,
                           r->before, r->after, reps[op], r->start-first, r->end-first);
                else
                    printf("TEAM %s %u %u %u %u %lu %lu\n", names[op], round, i,
                           r->before, reps[op], r->start-first, r->end-first);
            }
        }
    }
    puts("TEAM-PASS");
    fflush(stdout);
    if (linux_init) for (;;) pause();
    return 0;
}
