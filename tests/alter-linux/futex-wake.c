/* Measure private wakes and two-way handoff with unrelated futex sleepers.
 * CHECK_BLOCKING tests failed waits and forces both peers to sleep each round. */
#define _GNU_SOURCE
#include <errno.h>
#include <inttypes.h>
#include <limits.h>
#include <linux/futex.h>
#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

#ifndef CHECK_PLACEMENT
#define CHECK_PLACEMENT 0
#endif

#ifndef CHECK_BLOCKING
#define CHECK_BLOCKING 0
#endif

enum {
    SLEEPERS = 256, CALLERS = 4, WARMUP = 2, TRIALS = 7,
    CALLS = CHECK_BLOCKING ? 512 : 1024, PAIRS = CHECK_BLOCKING ? 64 : 256,
    REPORT = CHECK_PLACEMENT || CHECK_BLOCKING,
};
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
            if (CHECK_BLOCKING) {
                CHECK(syscall(SYS_futex, &independent, FUTEX_WAIT_PRIVATE, 1, NULL, NULL, 0) == -1
                      && errno == EAGAIN);
            } else {
                CHECK(syscall(SYS_futex, &independent, FUTEX_WAKE_PRIVATE, 1, NULL, NULL, 0) == 0);
            }
        }
        sync_at(&done);
    }
    return NULL;
}

/* Sample placement outside the timed loop. Each thread owns its own row
 * until the end barrier. A turn can change before the wait reaches Alter. */
struct sample { unsigned blocked, raced, woken; };
struct lane {
    int tid, first_cpu, last_cpu;
    struct sample trials[TRIALS];
} __attribute__((aligned(64)));
static struct lane lanes[2];
static int target[2] = {-1, -1};

static void place(int mine) {
    if (target[mine] >= 0) {
        cpu_set_t set;
        CPU_ZERO(&set);
        CPU_SET(target[mine], &set);
        CHECK(sched_setaffinity(0, sizeof(set), &set) == 0);
    }
    lanes[mine].tid = (int)syscall(SYS_gettid);
    lanes[mine].first_cpu = sched_getcpu();
    CHECK(lanes[mine].first_cpu >= 0);
    CHECK(target[mine] < 0 || lanes[mine].first_cpu == target[mine]);
}

static void report_pair(int trial) {
    struct sample a = lanes[0].trials[trial], b = lanes[1].trials[trial];
    CHECK(a.blocked == b.woken && b.blocked == a.woken);
    if (CHECK_BLOCKING) CHECK(a.blocked == PAIRS && b.blocked == PAIRS);
    printf("cpu=%d,%d tid=%d,%d blocked=%u %s=%u ",
           lanes[0].first_cpu, lanes[1].first_cpu, lanes[0].tid, lanes[1].tid,
           a.blocked + b.blocked, CHECK_BLOCKING ? "retried" : "raced", a.raced + b.raced);
}

/* Each word stays zero. The first lane wakes then sleeps, the second
 * sleeps then wakes. Retry until the peer actually joined its queue. */
static void blocking_round(int mine, struct sample *stats) {
    static int word[2];
    if (mine) {
        CHECK(syscall(SYS_futex, &word[mine], FUTEX_WAIT_PRIVATE, 0, NULL, NULL, 0) == 0);
        ++stats->blocked;
    }
    long count;
    while ((count = syscall(SYS_futex, &word[1 - mine], FUTEX_WAKE_PRIVATE, 1, NULL, NULL, 0)) == 0) {
        ++stats->raced;
        CHECK(sched_yield() == 0);
    }
    CHECK(count == 1);
    ++stats->woken;
    if (!mine) {
        CHECK(syscall(SYS_futex, &word[mine], FUTEX_WAIT_PRIVATE, 0, NULL, NULL, 0) == 0);
        ++stats->blocked;
    }
}

static void *handoff(void *arg) {
    int mine = *(const int *)arg;
    if (REPORT) place(mine);
    for (int trial = -WARMUP; trial < TRIALS; ++trial) {
        struct sample stats = {0};
        sync_at(&start);
        for (int n = 0; n < PAIRS; ++n) {
            if (CHECK_BLOCKING) {
                blocking_round(mine, &stats);
                continue;
            }
            while (atomic_load(&turn) != mine) {
                long rc = syscall(SYS_futex, &turn, FUTEX_WAIT_PRIVATE, 1 - mine, NULL, NULL, 0);
                CHECK(rc == 0 || (rc == -1 && errno == EAGAIN));
                if (CHECK_PLACEMENT) {
                    if (rc == 0) ++stats.blocked;
                    else ++stats.raced;
                }
            }
            atomic_store(&turn, 1 - mine);
            long count = syscall(SYS_futex, &turn, FUTEX_WAKE_PRIVATE, 1, NULL, NULL, 0);
            CHECK(count == 0 || count == 1);
            if (CHECK_PLACEMENT) stats.woken += count;
        }
        if (REPORT && trial >= 0) lanes[mine].trials[trial] = stats;
        sync_at(&done);
    }
    if (CHECK_PLACEMENT) lanes[mine].last_cpu = sched_getcpu();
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
            if (REPORT && paired) report_pair(trial);
            printf("sleepers=%d callers=%d %s=%d ns=%" PRIu64 "\n",
                   sleepers, callers, paired ? "pairs" : "calls",
                   paired ? PAIRS : callers * CALLS, elapsed);
        }
    }
    for (int i = 0; i < callers; ++i) CHECK(pthread_join(threads[i], NULL) == 0);
    if (CHECK_PLACEMENT && paired) {
        for (int i = 0; i < 2; ++i) {
            CHECK(lanes[i].last_cpu >= 0);
            CHECK(target[i] < 0 || lanes[i].last_cpu == target[i]);
        }
        printf("last-cpu=%d,%d\n", lanes[0].last_cpu, lanes[1].last_cpu);
    }
    CHECK(pthread_barrier_destroy(&start) == 0);
    CHECK(pthread_barrier_destroy(&done) == 0);
}

int main(void) {
    pthread_t threads[SLEEPERS];
    pthread_attr_t attributes;
    CHECK(pthread_attr_init(&attributes) == 0);
    CHECK(pthread_attr_setstacksize(&attributes, 128 * 1024) == 0);
    if (CHECK_BLOCKING) alarm(60);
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
        if (CHECK_PLACEMENT && live == 64) {
            /* The four same-CPU cases and all six distinct pairs. */
            static const int pairs[][2] = {
                {0, 0}, {1, 1}, {2, 2}, {3, 3}, {0, 1}, {1, 2}, {2, 3}, {3, 0}, {0, 2}, {1, 3},
            };
            for (size_t n = 0; n < sizeof(pairs) / sizeof(pairs[0]); ++n) {
                target[0] = pairs[n][0];
                target[1] = pairs[n][1];
                measure(live, 2, 1);
            }
            target[0] = target[1] = -1;
        }
    }
    atomic_store(&gate, 1);
    CHECK(syscall(SYS_futex, &gate, FUTEX_WAKE_PRIVATE, INT_MAX, NULL, NULL, 0) == live);
    for (int i = 0; i < live; ++i) CHECK(pthread_join(threads[i], NULL) == 0);
    CHECK(pthread_attr_destroy(&attributes) == 0);
    puts(CHECK_BLOCKING ? "FUTEX-SLEEP-PASS" : "FUTEX-WAKE-PASS");
    return 0;
}
