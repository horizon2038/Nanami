/* Check x86-64 syscall argument registers after direct and deferred replies. */
#define _GNU_SOURCE
#include <errno.h>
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

/* libc's syscall wrapper can reuse these registers before the caller sees
 * them. Use read/write operands so the compiler checks their values after
 * syscall, including the unused fifth argument. */
static long wait_for_wake(unsigned op, const struct timespec *ts, unsigned int expected) {
    register uintptr_t timeout __asm__("r10") = (uintptr_t)ts;
    register uintptr_t sentinel __asm__("r8") = 0x290123456789abcdUL;
    register uintptr_t mask __asm__("r9") = 0x76abf183UL;
    uintptr_t p = (uintptr_t)&word, mode = op, value = expected;
    long result = SYS_futex;
    __asm__ volatile ("syscall"
        : "+a"(result), "+D"(p), "+S"(mode), "+d"(value),
          "+r"(timeout), "+r"(sentinel), "+r"(mask)
        : : "rcx", "r11", "memory", "cc");
    CHECK(p == (uintptr_t)&word && mode == op && value == expected);
    CHECK(timeout == (uintptr_t)ts && sentinel == 0x290123456789abcdUL && mask == 0x76abf183UL);
    return result;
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
    puts("FUTEX-REGISTERS-PASS");
    return 0;
}
