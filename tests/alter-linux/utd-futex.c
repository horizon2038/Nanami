// Private futex shortcuts must hand back a matching wait and every shared queue.
#define _GNU_SOURCE
#include <errno.h>
#include <linux/futex.h>
#include <pthread.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/syscall.h>
#include <sys/time.h>
#include <time.h>
#include <unistd.h>

#define CHECK(condition) do { if (!(condition)) { \
    fprintf(stderr, "utd-futex line %d (errno %d)\n", __LINE__, errno); \
    return 1; \
} } while (0)

static _Alignas(4096) unsigned int words[1024];
static volatile sig_atomic_t interrupted;
static atomic_int started;

static long long now(void) {
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t)) abort();
    return t.tv_sec * 1000000000LL + t.tv_nsec;
}

static long futex(void *p, int op, unsigned int val, const struct timespec *timeout) {
    return syscall(SYS_futex, p, op, val, timeout, NULL, 0);
}

static void alarm_handler(int sig) { interrupted = sig; }

static void *waiter(void *p) {
    atomic_store(&started, 1);
    if (futex(p, FUTEX_WAIT_PRIVATE, 7, NULL) != 0) return p;
    return NULL;
}

int main(void) {
    unsigned int *p = &words[1023];
    *p = 8;
    for (int trial = 0; trial < 5; ++trial) {
        long long start = now();
        for (int i = 0; i < 2048; ++i) {
            CHECK(futex(p, FUTEX_WAKE_PRIVATE, 1, NULL) == 0);
            CHECK(futex(p, FUTEX_WAIT_PRIVATE, 7, NULL) == -1 && errno == EAGAIN);
        }
        printf("UTD-FUTEX trial=%d calls=4096 ns=%lld\n", trial, now() - start);
    }
    CHECK(futex((char *)p + 1, FUTEX_WAKE_PRIVATE, 1, NULL) == -1 && errno == EINVAL);
    struct timespec zero = {0};
    CHECK(futex(p, FUTEX_WAIT_PRIVATE, 8, &zero) == -1 && errno == ETIMEDOUT);

    struct sigaction action = { .sa_handler = alarm_handler };
    sigemptyset(&action.sa_mask);
    CHECK(!sigaction(SIGALRM, &action, NULL));
    struct itimerval timer = { .it_interval = {0, 100000}, .it_value = {0, 100000} };
    CHECK(!setitimer(ITIMER_REAL, &timer, NULL));
    for (int i = 0; i < 64; ++i)
        CHECK(futex(p, FUTEX_WAIT_PRIVATE, 7, NULL) == -1 && errno == EAGAIN);
    *p = 7;
    CHECK(futex(p, FUTEX_WAIT_PRIVATE, 7, NULL) == -1 && errno == EINTR);
    CHECK(interrupted == SIGALRM);
    CHECK(!setitimer(ITIMER_REAL, &(struct itimerval){0}, NULL));

    pthread_t thread;
    CHECK(!pthread_create(&thread, NULL, waiter, p));
    while (!atomic_load(&started)) sched_yield();
    long rc;
    do {
        CHECK(futex(p, FUTEX_WAKE, 1, NULL) == 0);
        rc = futex(p, FUTEX_WAKE_PRIVATE, 1, NULL);
        if (!rc) sched_yield();
    } while (!rc);
    CHECK(rc == 1);
    void *result;
    CHECK(!pthread_join(thread, &result) && !result);
    puts("UTD-FUTEX-PASS");
    return 0;
}
