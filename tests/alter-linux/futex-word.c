/* Linux must sample a futex and publish an aligned u32 without torn bytes. */
#define _GNU_SOURCE
#include <errno.h>
#include <inttypes.h>
#include <linux/futex.h>
#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "line %d: %s errno=%d\n", __LINE__, #expr, errno); exit(1); \
} } while (0)

#ifndef TRIALS
#define TRIALS 8192
#endif
static _Alignas(64) _Atomic uint32_t words[2];
static _Alignas(64) atomic_int started, stop;
static int peer_cpu = -1;
static void pin(int cpu) {
    cpu_set_t set;
    CPU_ZERO(&set);
    CPU_SET(cpu, &set);
    CHECK(sched_setaffinity(0, sizeof(set), &set) == 0);
    CHECK(sched_getcpu() == cpu);
}

struct task {
    _Atomic uint32_t *word;
    int writer;
    uint64_t loops, bad;
    uint32_t first;
};

static void *other(void *arg) {
    struct task *t = arg;
    if (peer_cpu >= 0) pin(peer_cpu);
    atomic_store(&started, 1);
    uint64_t loops = 0;
    while (!atomic_load_explicit(&stop, memory_order_relaxed)) {
        if (t->writer) {
            // Whole-word stores. The two end bytes are never both zero.
            atomic_store(t->word, UINT32_C(0xff000000));
            atomic_store(t->word, UINT32_C(0x000000ff));
        } else {
            uint32_t v = atomic_load_explicit(t->word, memory_order_relaxed);
            if (v != 0 && v != UINT32_MAX) {
                if (!t->bad) t->first = v;
                ++t->bad;
            }
        }
        ++loops;
        // On a single CPU let the caller run between bursts of stores.
        if (peer_cpu < 0 && (loops & 255) == 0) CHECK(sched_yield() == 0);
    }
    t->loops = loops;
    return NULL;
}

static int check(int index, int writing) {
    struct task t = { .word = &words[index], .writer = !writing };
    const struct timespec expired = {0};
    atomic_store(&started, 0);
    atomic_store(&stop, 0);
    atomic_store(t.word, writing ? UINT32_MAX : UINT32_C(0x000000ff));
    pthread_t thread;
    CHECK(pthread_create(&thread, NULL, other, &t) == 0);
    while (!atomic_load(&started)) usleep(50);
    for (int i = 0; i < TRIALS; ++i) {
        if (writing) {
            atomic_store(t.word, UINT32_MAX);
            // The single-node guest reports node zero.
            CHECK(syscall(SYS_getcpu, NULL, t.word, NULL) == 0 && atomic_load(t.word) == 0);
        } else {
            long rc = syscall(SYS_futex, t.word, FUTEX_WAIT_PRIVATE, 0, &expired, NULL, 0);
            CHECK(rc == -1 && (errno == EAGAIN || errno == ETIMEDOUT));
            t.bad += errno == ETIMEDOUT;
        }
    }
    atomic_store(&stop, 1);
    CHECK(pthread_join(thread, NULL) == 0);
    printf("%s+%d loops=%" PRIu64 " trials=%d mismatch=%" PRIu64 " first=0x%08x\n",
           writing ? "write" : "read", 4 * index, t.loops, TRIALS, t.bad, t.first);
    CHECK(t.loops != 0);
    return t.bad != 0;
}

int main(void) {
    alarm(25);
    cpu_set_t allowed;
    CHECK(sched_getaffinity(0, sizeof(allowed), &allowed) == 0);
    int main_cpu = -1;
    for (int i = 0; i < CPU_SETSIZE; ++i) {
        if (CPU_ISSET(i, &allowed)) {
            main_cpu = peer_cpu;
            peer_cpu = i;
        }
    }
    CHECK(peer_cpu >= 0);
    if (main_cpu >= 0) pin(main_cpu);
    else peer_cpu = -1;
    printf("caller=%d peer=%d\n", sched_getcpu(), peer_cpu);
    int failed = 0;
    for (int i = 0; i < 2; ++i) {
        failed |= check(i, 0);
        failed |= check(i, 1);
    }
    if (failed) return 1;
    puts("FUTEX-WORD-PASS");
    return 0;
}
