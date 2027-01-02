/* Force raw syscalls even on systems with a working vDSO. */
#define _GNU_SOURCE
#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/syscall.h>
#include <sys/time.h>
#include <time.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "utd-clock line %d errno %d\n", __LINE__, errno); \
    return 1; \
} } while (0)

static struct {
    struct timespec mono, real, res;
    struct timeval tv;
    time_t seconds;
} times __attribute__((aligned(4096)));

static int64_t ns(struct timespec t) {
    return (int64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

int main(void) {
    int64_t previous = 0;
    for (int trial = 0; trial != 5; ++trial) {
        CHECK(syscall(SYS_clock_gettime, CLOCK_MONOTONIC, &times.mono) == 0);
        int64_t start = ns(times.mono);
        CHECK(start >= previous);
        for (int i = 0; i < 4096; ++i) {
            CHECK(syscall(SYS_clock_gettime, CLOCK_MONOTONIC, &times.mono) == 0);
            CHECK((unsigned long)times.mono.tv_nsec < 1000000000);
            CHECK(ns(times.mono) >= previous);
            previous = ns(times.mono);
        }
        CHECK(previous > start);
        printf("CLOCK trial=%d calls=4096 ns=%lld\n", trial, (long long)(previous - start));
        CHECK(syscall(SYS_clock_gettime, CLOCK_REALTIME, &times.real) == 0);
        for (int i = 0; i < 128; ++i) {
            time_t first = syscall(SYS_time, NULL);
            CHECK(first > 0);
            CHECK(syscall(SYS_clock_gettime, CLOCK_REALTIME, &times.real) == 0);
            CHECK(times.real.tv_sec >= first && (unsigned long)times.real.tv_nsec < 1000000000);
            CHECK(syscall(SYS_gettimeofday, &times.tv, NULL) == 0);
            CHECK((unsigned long)times.tv.tv_usec < 1000000);
            CHECK(times.tv.tv_sec > times.real.tv_sec ||
                  (times.tv.tv_sec == times.real.tv_sec &&
                   times.tv.tv_usec >= times.real.tv_nsec / 1000));
            long last = syscall(SYS_time, &times.seconds);
            CHECK(times.seconds == last && last >= times.tv.tv_sec);
            CHECK(syscall(SYS_clock_getres, CLOCK_MONOTONIC, &times.res) == 0);
            CHECK(ns(times.res) > 0);
            CHECK(syscall(SYS_clock_getres, CLOCK_REALTIME, NULL) == 0);
        }
        CHECK(syscall(SYS_clock_gettime, CLOCK_THREAD_CPUTIME_ID, &times.mono) == 0);
        CHECK(syscall(SYS_clock_gettime, CLOCK_PROCESS_CPUTIME_ID, &times.mono) == 0);
        CHECK(syscall(SYS_clock_gettime, CLOCK_MONOTONIC, NULL) == -1 && errno == EFAULT);
        CHECK(syscall(SYS_clock_gettime, -1, &times.mono) == -1 && errno == EINVAL);
        CHECK(syscall(SYS_clock_getres, -1, NULL) == -1 && errno == EINVAL);
    }
    puts("UTD-CLOCK-PASS");
    return 0;
}
