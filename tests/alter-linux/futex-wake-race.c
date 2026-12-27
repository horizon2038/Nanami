/* A run of unsuccessful private wakes must not lose the next real one. */
#define _GNU_SOURCE
#include <errno.h>
#include <limits.h>
#include <linux/futex.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "line %d: %s errno=%d\n", __LINE__, #expr, errno); exit(1); \
} } while (0)

enum { ROUNDS = 48, BURST = 128 };
static atomic_int word[2], start, entered, done;
static int slept[ROUNDS];

static long wake(void *p, int count) {
    return syscall(SYS_futex, p, FUTEX_WAKE_PRIVATE, count, NULL, NULL, 0);
}

static void warm(atomic_int *p) {
    for (int i = 0; i < BURST; ++i) CHECK(wake(p, i % 2 ? 1 : INT_MAX) == 0);
}

static void *waiter(void *unused) {
    (void)unused;
    for (int i = 0; i < ROUNDS; ++i) {
        while (atomic_load(&start) <= i) usleep(50);
        struct timespec end;
        CHECK(clock_gettime(CLOCK_MONOTONIC, &end) == 0);
        end.tv_sec += 2;
        atomic_store(&entered, i + 1);
        long result = syscall(SYS_futex, &word[i % 2], FUTEX_WAIT_BITSET_PRIVATE, 0, &end, NULL, 1);
        CHECK(result == 0 || (result == -1 && errno == EAGAIN && i % 4 >= 2));
        slept[i] = result == 0;
        atomic_store(&done, i + 1);
    }
    return NULL;
}

int main(void) {
    alarm(25);
    pthread_t peer;
    CHECK(pthread_create(&peer, NULL, waiter, NULL) == 0);
    unsigned blocked = 0;
    for (int i = 0; i < ROUNDS; ++i) {
        atomic_int *p = &word[i % 2];
        atomic_store(p, 0);
        // Exercise both revocation for a new waiter on this word and
        // handback when the waker switches to a different address.
        warm(i % 8 < 4 ? p : &word[1 - i % 2]);
        atomic_store(&start, i + 1);
        // No other syscall on the waker between the burst and the race.
        while (atomic_load(&entered) <= i) { }
        long n;
        if (i % 4 >= 2) {
            atomic_store(p, 1);
            n = wake(p, 1);
            CHECK(n == 0 || n == 1);
        } else {
            do { n = wake(p, 1); } while (n == 0);
            CHECK(n == 1);
        }
        while (atomic_load(&done) <= i) usleep(50);
        CHECK(slept[i] == n);
        blocked += slept[i];
    }
    CHECK(pthread_join(peer, NULL) == 0);
    CHECK(blocked >= ROUNDS / 2);
    warm(word);
    CHECK(syscall(SYS_futex, word, FUTEX_WAKE_BITSET_PRIVATE, 1, NULL, NULL, 0) == -1
          && errno == EINVAL);
    warm(word);
    CHECK(wake((char *)word + 1, 1) == -1 && errno == EINVAL);
    alarm(0);
    printf("FUTEX-WAKE-RACE-PASS blocked=%u raced=%u\n", blocked, ROUNDS - blocked);
    return 0;
}
