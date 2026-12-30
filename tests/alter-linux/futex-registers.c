/* Check x86-64 syscall argument registers after direct and deferred replies. */
#define _GNU_SOURCE
#include <errno.h>
#include <linux/futex.h>
#include <poll.h>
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
    fprintf(stderr, "line %d: %s\n", __LINE__, #expr); _Exit(1); \
} } while (0)

enum { ROUNDS = 256 };
static _Atomic unsigned ready;
static uint32_t word;

static void *waker(void *unused) {
    (void)unused;
    for (unsigned i = 1; i <= ROUNDS; i++) {
        while (atomic_load(&ready) < i)
            sched_yield();
        long count;
        do {
            count = syscall(SYS_futex, &word, FUTEX_WAKE_PRIVATE, 1, NULL, NULL, 0);
            if (!count)
                sched_yield();
        } while (!count);
        CHECK(count == 1);
    }
    return NULL;
}

/* Check the raw return before libc can reuse any argument registers.
 * RBX is in the prefix between the result and the first two arguments.
 * Vary it on each call to catch a previous wait's saved value. */
static long checked_call(long nr, uintptr_t a0, uintptr_t a1, uintptr_t a2, uintptr_t a3) {
    static uintptr_t seed = 0x6d728491da738b21UL;
    const uintptr_t saved = ++seed;
    uintptr_t bx = saved, di = a0, si = a1, dx = a2;
    register uintptr_t r10 __asm__("r10") = a3;
    register uintptr_t r8 __asm__("r8") = 0x290123456789abcdUL;
    register uintptr_t r9 __asm__("r9") = 0x76abf183UL;
    long result = nr;
    __asm__ volatile ("syscall"
        : "+a"(result), "+b"(bx), "+D"(di), "+S"(si), "+d"(dx),
          "+r"(r10), "+r"(r8), "+r"(r9)
        : : "rcx", "r11", "memory", "cc");
    CHECK(bx == saved);
    CHECK(di == a0 && si == a1 && dx == a2);
    CHECK(r10 == a3 && r8 == 0x290123456789abcdUL && r9 == 0x76abf183UL);
    return result;
}

static long wait_for_wake(unsigned op, const struct timespec *ts, unsigned int expected) {
    return checked_call(SYS_futex, (uintptr_t)&word, op, expected, (uintptr_t)ts);
}

int main(void) {
    alarm(30);
    word = 0x1234abcd;
    struct timespec deadline;
    CHECK(clock_gettime(CLOCK_MONOTONIC, &deadline) == 0);
    deadline.tv_sec += 25;
    pthread_t thread;
    CHECK(pthread_create(&thread, NULL, waker, NULL) == 0);
    for (unsigned i = 1; i <= ROUNDS; i++) {
        atomic_store(&ready, i);
        if (i & 1)
            CHECK(wait_for_wake(FUTEX_WAIT_BITSET_PRIVATE, &deadline, word) == 0);
        else
            CHECK(wait_for_wake(FUTEX_WAIT_PRIVATE, NULL, word) == 0);
    }
    CHECK(pthread_join(thread, NULL) == 0);
    const struct timespec timeout = {0, 2000000};
    CHECK(wait_for_wake(FUTEX_WAIT_PRIVATE, &timeout, word) == -ETIMEDOUT);
    CHECK(wait_for_wake(FUTEX_WAIT_PRIVATE, NULL, word + 1) == -EAGAIN);
    struct timespec left = {0};
    struct pollfd ignored = {.fd = -1, .events = POLLIN};
    for (int i = 0; i < 8; i++) {
        CHECK(checked_call(SYS_nanosleep, (uintptr_t)&timeout, (uintptr_t)&left, 0x1234, 0xabcd) == 0);
        CHECK(checked_call(SYS_poll, (uintptr_t)&ignored, 1, 2, 0x4321) == 0);
        CHECK(ignored.revents == 0);
        CHECK(checked_call(SYS_clock_nanosleep, CLOCK_MONOTONIC, 0,
                           (uintptr_t)&timeout, (uintptr_t)&left) == 0);
    }
    puts("FUTEX-REGISTERS-PASS");
    return 0;
}
