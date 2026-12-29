/* A timer and a bounded syscall workload on the same Linux personality. */
#define _GNU_SOURCE
#include <errno.h>
#include <inttypes.h>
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
    fprintf(stderr, "line %d: %s (errno %d)\n", __LINE__, #expr, errno); _Exit(1); \
} } while (0)
enum { PEERS = 8, SAMPLES = 100 };
static const int64_t delay = 800000; /* ns */
static atomic_uint active, start, stop;
static int64_t deadline;
static long calls[PEERS];

static int64_t now(void) {
    struct timespec ts;
    CHECK(clock_gettime(CLOCK_MONOTONIC, &ts) == 0);
    return (int64_t)ts.tv_sec * 1000000000 + ts.tv_nsec;
}

static void *worker(void *slot) {
    long me = getpid();
    CHECK(me > 0);
    atomic_fetch_add(&active, 1);
    while (!atomic_load(&start)) sched_yield();
    long count = 0;
    do {
        for (unsigned i = 0; i < 32; ++i) {
            CHECK(syscall(SYS_getpid) == me);
            ++count;
        }
    } while (!atomic_load(&stop) && now() < deadline);
    atomic_fetch_sub(&active, 1);
    *(long *)slot = count;
    return NULL;
}

static int compare(const void *a, const void *b) {
    int64_t x = *(const int64_t *)a, y = *(const int64_t *)b;
    return (x > y) - (x < y);
}

int main(void) {
    pthread_t threads[PEERS];
    const struct itimerspec timer = { .it_value = { .tv_nsec = delay } };
    int fd = timerfd_create(CLOCK_MONOTONIC, TFD_NONBLOCK | TFD_CLOEXEC);
    CHECK(fd >= 0);
    struct pollfd pfd = { .fd = fd, .events = POLLIN };
    int64_t late[2][SAMPLES] = {0};
    unsigned loaded[2] = {0};
    for (unsigned i = 0; i < PEERS; i++)
        CHECK(!pthread_create(&threads[i], NULL, worker, &calls[i]));
    while (atomic_load(&active) < PEERS) sched_yield();
    const int64_t initial = now();
    /* Let a delayed timer eventually make progress even if dispatch is starved. */
    deadline = initial + 1500000000;
    atomic_store(&start, 1);
    for (unsigned i = 0; i < SAMPLES; ++i) {
        for (unsigned k = 0; k < 2; ++k) {
            int64_t begin = now();
            if (k == 0) {
                CHECK(clock_nanosleep(CLOCK_MONOTONIC, 0, &timer.it_value, NULL) == 0);
            } else {
                uint64_t count;
                CHECK(timerfd_settime(fd, 0, &timer, NULL) == 0);
                CHECK(poll(&pfd, 1, 5000) == 1 && pfd.revents == POLLIN);
                CHECK(read(fd, &count, sizeof(count)) == sizeof(count) && count == 1);
            }
            late[k][i] = now() - begin - delay;
            CHECK(late[k][i] >= 0);
            loaded[k] += atomic_load(&active) == PEERS;
        }
    }
    atomic_store(&stop, 1);
    int64_t total = now() - initial;
    long sum = 0;
    for (unsigned i = 0; i < PEERS; i++) {
        CHECK(!pthread_join(threads[i], NULL));
        sum += calls[i];
    }
    CHECK(close(fd) == 0);
    for (unsigned k = 0; k < 2; k++) {
        qsort(late[k], SAMPLES, sizeof(int64_t), compare);
        printf("%s loaded=%u late-us p50=%" PRId64 " p95=%" PRId64 " max=%" PRId64 "\n",
               k == 0 ? "sleep" : "timerfd", loaded[k],
               late[k][SAMPLES / 2 - 1] / 1000, late[k][SAMPLES * 95 / 100 - 1] / 1000,
               late[k][SAMPLES - 1] / 1000);
        CHECK(loaded[k] > 0);
    }
    printf("TIMER-LOAD-PASS calls=%ld elapsed-us=%" PRId64 "\n", sum, total / 1000);
    return 0;
}
