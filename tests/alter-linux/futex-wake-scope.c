/* Linux distinguishes unflagged and private waits even on anonymous RAM. */
#define _GNU_SOURCE
#include <errno.h>
#include <linux/futex.h>
#include <pthread.h>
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

static atomic_int ready;
static int word;

static void *sleeper(void *arg) {
    const int flags = *(const int *)arg;
    const struct timespec limit = { .tv_sec = 3 };
    atomic_fetch_add(&ready, 1);
    CHECK(syscall(SYS_futex, &word, FUTEX_WAIT | flags, 0, &limit, NULL, 0) == 0);
    return NULL;
}

static long wake(int flags, long count, int op) {
    return syscall(SYS_futex, &word, op | flags, count, NULL, NULL, UINT32_MAX);
}

static void check_pair(int flags, long count, int op, long expected) {
    pthread_t workers[2];
    atomic_store(&ready, 0);
    for (int i = 0; i < 2; ++i) CHECK(pthread_create(&workers[i], NULL, sleeper, &flags) == 0);
    while (atomic_load(&ready) < 2) usleep(100);
    usleep(25000);
    CHECK(wake(flags ^ FUTEX_PRIVATE_FLAG, 2, op) == 0);
    CHECK(wake(flags, count, op) == expected);
    CHECK(wake(flags, 2, FUTEX_WAKE) == 2 - expected);
    for (int i = 0; i < 2; ++i) CHECK(pthread_join(workers[i], NULL) == 0);
    CHECK(wake(flags, count, op) == 0);
}

int main(void) {
    alarm(20);
    const int operations[] = { FUTEX_WAKE, FUTEX_WAKE_BITSET };
    for (int i = 0; i < 2; ++i) {
        for (int j = 0; j < 2; ++j) {
            int flags = j ? FUTEX_PRIVATE_FLAG : 0;
            check_pair(flags, -1, operations[i], 1);
            check_pair(flags, 0, operations[i], 1);
            check_pair(flags, (1L << 32) | 1, operations[i], 1);
            check_pair(flags, 2, operations[i], 2);
        }
    }
    alarm(0);
    puts("FUTEX-WAKE-SCOPE-PASS");
    return 0;
}
