/* Compare timer latency with a compute-bound peer on the waiter's initial CPU. */
#define _GNU_SOURCE
#include <errno.h>
#include <inttypes.h>
#include <linux/futex.h>
#include <poll.h>
#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/syscall.h>
#include <sys/timerfd.h>
#include <time.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "timer-placement line %d: %s (errno %d)\n", __LINE__, #expr, errno); \
    _Exit(1); \
} } while (0)

enum { SAMPLES = 96, METHODS = 3 };
static const int64_t delay_ns = 1600000;

enum { NEW, BUSY, FINISHED };

struct trial {
    int fixed;
    int cpu;
    atomic_int state;
    atomic_int stop;
};

static int64_t now(void) {
    struct timespec ts;
    CHECK(clock_gettime(CLOCK_MONOTONIC, &ts) == 0);
    return (int64_t)ts.tv_sec * 1000000000 + ts.tv_nsec;
}

static void pin(int cpu) {
    cpu_set_t set;
    CPU_ZERO(&set);
    CPU_SET(cpu, &set);
    CHECK(sched_setaffinity(0, sizeof(set), &set) == 0);
    CHECK(sched_getcpu() == cpu);
}

static void *compute(void *arg) {
    struct trial *trial = arg;
    pin(trial->cpu);
    /* Bound starvation while avoiding repeated syscalls in the inner loop. */
    volatile uint32_t value = 0;
    int64_t deadline = now() + 850000000;
    atomic_store(&trial->state, BUSY);
    while (!atomic_load(&trial->stop) && now() < deadline) {
        for (unsigned i = 0; i < 1000000; ++i) value = value * 1664525u + 1013904223u;
    }
    atomic_store(&trial->state, FINISHED);
    CHECK(sched_getcpu() == trial->cpu);
    return NULL;
}

static int compare(const void *a, const void *b) {
    int64_t x = *(const int64_t *)a, y = *(const int64_t *)b;
    return (x > y) - (x < y);
}

static void *waiter(void *arg) {
    struct trial *trial = arg;
    const struct itimerspec timer = { .it_value = { .tv_nsec = delay_ns } };
    int fd = timerfd_create(CLOCK_MONOTONIC, TFD_NONBLOCK | TFD_CLOEXEC);
    CHECK(fd >= 0);
    struct pollfd wait = { .fd = fd, .events = POLLIN };
    int64_t late[METHODS][SAMPLES];
    unsigned samples[METHODS] = {0};
    int word = 1;

    trial->cpu = sched_getcpu();
    CHECK(trial->cpu >= 0 && trial->cpu < CPU_SETSIZE);
    if (trial->fixed) pin(trial->cpu);
    cpu_set_t before, after;
    CHECK(sched_getaffinity(0, sizeof(before), &before) == 0);
    CHECK(CPU_ISSET(trial->cpu, &before));
    if (trial->fixed) CHECK(CPU_COUNT(&before) == 1);
    pthread_t peer;
    CHECK(!pthread_create(&peer, NULL, compute, trial));
    while (atomic_load(&trial->state) == NEW) sched_yield();
    int previous = trial->cpu, moves = 0;
    for (int i = 0; i < SAMPLES && atomic_load(&trial->state) == BUSY; ++i) {
        for (int k = 0; k < METHODS; ++k) {
            if (atomic_load(&trial->state) != BUSY) break;
            int64_t begin = now();
            if (k == 0) {
                CHECK(clock_nanosleep(CLOCK_MONOTONIC, 0, &timer.it_value, NULL) == 0);
            } else if (k == 1) {
                uint64_t count;
                CHECK(timerfd_settime(fd, 0, &timer, NULL) == 0);
                CHECK(poll(&wait, 1, 5000) == 1 && wait.revents == POLLIN);
                CHECK(read(fd, &count, sizeof(count)) == sizeof(count) && count == 1);
            } else {
                CHECK(syscall(SYS_futex, &word, FUTEX_WAIT_PRIVATE, 1,
                              &timer.it_value, NULL, 0) == -1 && errno == ETIMEDOUT);
            }
            int64_t elapsed = now() - begin;
            CHECK(elapsed >= delay_ns);
            late[k][samples[k]++] = elapsed - delay_ns;
            int cpu = sched_getcpu();
            CHECK(cpu >= 0 && cpu < CPU_SETSIZE);
            CHECK(CPU_ISSET(cpu, &before));
            if (cpu != previous) ++moves;
            previous = cpu;
        }
    }
    atomic_store(&trial->stop, 1);
    CHECK(!pthread_join(peer, NULL));
    CHECK(close(fd) == 0);
    CHECK(sched_getaffinity(0, sizeof(after), &after) == 0);
    CHECK(CPU_EQUAL(&before, &after));
    printf("fixed=%d cpu=%d end=%d moves=%d", trial->fixed, trial->cpu, previous, moves);
    const char *names[] = {"sleep", "timerfd", "futex"};
    for (int k = 0; k < METHODS; ++k) {
        unsigned n = samples[k];
        CHECK(n);
        qsort(late[k], n, sizeof(int64_t), compare);
        printf(" %s n=%u late-us=%" PRId64 "/%" PRId64 "/%" PRId64, names[k], n,
               late[k][(n - 1) / 2] / 1000, late[k][(95 * n - 1) / 100] / 1000,
               late[k][n - 1] / 1000);
    }
    puts("");
    return NULL;
}

int main(void) {
    cpu_set_t allowed;
    CHECK(sched_getaffinity(0, sizeof(allowed), &allowed) == 0);
    int count = CPU_COUNT(&allowed);
    CHECK(count > 0);
    for (int fixed = 1; fixed >= 0; --fixed) {
        for (int i = 0; i < count; ++i) {
            struct trial trial = { .fixed = fixed };
            pthread_t thread;
            CHECK(!pthread_create(&thread, NULL, waiter, &trial));
            CHECK(!pthread_join(thread, NULL));
        }
    }
    puts("TIMER-PLACEMENT-PASS");
    return 0;
}
