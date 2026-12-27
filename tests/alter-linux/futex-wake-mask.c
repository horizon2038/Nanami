/* A missed wake must not hide a new waiter, a different mask or a timeout. */
#define _GNU_SOURCE
#include <errno.h>
#include <linux/futex.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "line %d: %s errno=%d\n", __LINE__, #expr, errno); exit(1); \
} } while (0)

enum { ROUNDS = 32 };
static uint32_t *first, *alias;
static atomic_uint start, entered, done;

static void await(atomic_uint *counter, unsigned round) {
    while (atomic_load(counter) < round) usleep(100);
}

static int mode(unsigned round) {
    return round % 2 ? FUTEX_PRIVATE_FLAG : 0;
}

static uint32_t bit(unsigned round) {
    return UINT32_C(1) << ((round - 1) % 32);
}

static long wake(uint32_t *word, int flags, uint32_t mask) {
    return syscall(SYS_futex, word, FUTEX_WAKE_BITSET | flags, 1, NULL, NULL, mask);
}

static void *worker(void *unused) {
    (void)unused;
    for (unsigned i = 1; i <= ROUNDS + 1; ++i) {
        await(&start, i);
        struct timespec deadline, *timeout = NULL;
        if (i > ROUNDS) {
            CHECK(clock_gettime(CLOCK_MONOTONIC, &deadline) == 0);
            deadline.tv_nsec += 50000000;
            if (deadline.tv_nsec >= 1000000000) {
                ++deadline.tv_sec;
                deadline.tv_nsec -= 1000000000;
            }
            timeout = &deadline;
        }
        atomic_store(&entered, i);
        long rc = syscall(SYS_futex, first, FUTEX_WAIT_BITSET | mode(i), 0, timeout, NULL, bit(i));
        if (timeout) CHECK(rc == -1 && errno == ETIMEDOUT);
        else CHECK(rc == 0);
        atomic_store(&done, i);
    }
    return NULL;
}

int main(void) {
    alarm(20);
    int fd = memfd_create("wake", MFD_CLOEXEC);
    CHECK(fd >= 0 && ftruncate(fd, 4096) == 0);
    first = mmap(NULL, 4096, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    alias = mmap(NULL, 4096, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    CHECK(first != MAP_FAILED && alias != MAP_FAILED && first != alias);
    CHECK(close(fd) == 0);
    first[1] = 42;
    CHECK(alias[1] == 42 && first[0] == 0);
    pthread_t peer;
    CHECK(pthread_create(&peer, NULL, worker, NULL) == 0);
    for (unsigned i = 1; i <= ROUNDS + 1; ++i) {
        const int flags = mode(i);
        uint32_t *target = flags ? first : alias;
        CHECK(wake(target, flags, UINT32_MAX) == 0);
        CHECK(wake(target, flags, bit(i)) == 0);
        atomic_store(&start, i);
        await(&entered, i);
        CHECK(wake(first, flags ^ FUTEX_PRIVATE_FLAG, UINT32_MAX) == 0);
        CHECK(wake(target + 1, flags, UINT32_MAX) == 0);
        for (int n = 0; n < 8; ++n) CHECK(wake(target, flags, ~bit(i)) == 0);
        if (i <= ROUNDS) {
            // The first attempt can race registration. Retry the same wake.
            long selected;
            while ((selected = wake(target, flags, bit(i))) == 0) usleep(100);
            CHECK(selected == 1);
        } else {
            while (atomic_load(&done) < i) CHECK(wake(target, flags, ~bit(i)) == 0);
        }
        await(&done, i);
    }
    CHECK(pthread_join(peer, NULL) == 0);
    alarm(0);
    CHECK(munmap(first, 4096) == 0 && munmap(alias, 4096) == 0);
    puts("FUTEX-WAKE-MASK-PASS");
    return 0;
}
