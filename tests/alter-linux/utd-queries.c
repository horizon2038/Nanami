/* Compare raw self queries with a different task and recheck after setpgid.
 * Build once with gcc -O2 -static -no-pie. Use the same binary in both modes. */
#define _GNU_SOURCE
#include <errno.h>
#include <stdint.h>
#include <signal.h>
#include <stdio.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "utd-queries line %d (errno %d)\n", __LINE__, errno); \
    return 1; \
} } while (0)

static int64_t now(void) {
    struct timespec t;
    if (syscall(SYS_clock_gettime, CLOCK_MONOTONIC, &t)) return -1;
    return (int64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

static int check(long pid, long group, long session) {
    for (int i = 0; i < 1024; ++i) {
        long target = i & 1 ? pid : 0;
        CHECK(syscall(SYS_getpgid, target) == group);
        CHECK(syscall(SYS_getsid, target) == session);
        CHECK(syscall(SYS_sched_yield) == 0);
        CHECK(syscall(SYS_getpgrp) == group);
    }
    return 0;
}

static volatile sig_atomic_t caught;

static void handler(int signal) {
    caught = signal;
}

int main(void) {
    long pid = getpid(), group = getpgrp(), session = getsid(0);
    CHECK(pid > 0 && group > 0 && session > 0);
    int64_t times[5];
    for (int r = 0; r < 5; ++r) {
        int64_t start = now();
        CHECK(!check(pid, group, session));
        times[r] = now() - start;
        CHECK(start > 0 && times[r] > 0);
    }
    CHECK(syscall(SYS_getpgid, -1L) == -1 && errno == ESRCH);
    CHECK(!check(pid, group, session));
    CHECK(syscall(SYS_getsid, -1L) == -1 && errno == ESRCH);

    /* A masked record must survive local replies. Unblocking is a handback
     * and must deliver before the next guest instruction. */
    sigset_t mask;
    sigemptyset(&mask);
    sigaddset(&mask, SIGUSR1);
    CHECK(signal(SIGUSR1, handler) != SIG_ERR);
    CHECK(!sigprocmask(SIG_BLOCK, &mask, NULL));
    CHECK(!kill(pid, SIGUSR1));
    CHECK(!check(pid, group, session));
    CHECK(!caught);
    CHECK(!sigprocmask(SIG_UNBLOCK, &mask, NULL));
    CHECK(caught == SIGUSR1);

    pid_t child = fork();
    CHECK(child >= 0);
    if (!child) {
        long self = getpid();
        CHECK(!check(self, group, session));
        CHECK(!setpgid(0, 0));
        CHECK(!check(self, self, session));
        CHECK(syscall(SYS_getpgid, pid) == group);
        CHECK(!check(self, self, session));
        CHECK(syscall(SYS_getsid, pid) == session);
        _exit(0);
    }
    int status;
    CHECK(waitpid(child, &status, 0) == child && status == 0);
    for (int r = 0; r < 5; ++r)
        printf("UTD-QUERIES trial=%d calls=4096 ns=%lld\n", r, (long long)times[r]);
    puts("UTD-QUERIES-PASS");
    return 0;
}
