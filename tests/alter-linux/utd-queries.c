/* Compare raw self queries with a different task and recheck after setpgid.
 * Build once with gcc -O2 -static -no-pie. Use the same binary in both modes. */
#define _GNU_SOURCE
#include <errno.h>
#include <grp.h>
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

static int credentials(void) {
    /* Only change credentials in a throwaway child started as guest root. */
    static struct {
        uid_t user[3];
        gid_t group[3], extra[4];
    } __attribute__((aligned(4096))) result;
    const gid_t extra[] = { 42, 101, 2048 };
    if (geteuid() != 0) return 0;
    CHECK(!setgroups(3, extra));
    CHECK(!setresgid(203, 204, 205));
    CHECK(!setresuid(301, 302, 303));
    for (int i = 0; i < 256; i++) {
        result.extra[3] = 9000;
        CHECK(syscall(SYS_getuid) == 301 && syscall(SYS_geteuid) == 302);
        CHECK(syscall(SYS_getgid) == 203 && syscall(SYS_getegid) == 204);
        CHECK(syscall(SYS_getgroups, 0, NULL) == 3);
        CHECK(syscall(SYS_getgroups, 4, result.extra) == 3);
        CHECK(!getresuid(result.user, result.user + 1, result.user + 2));
        CHECK(!getresgid(result.group, result.group + 1, result.group + 2));
        for (int n = 0; n < 3; n++) {
            CHECK(result.extra[n] == extra[n]);
            CHECK(result.user[n] == (uid_t)(301 + n));
            CHECK(result.group[n] == (gid_t)(203 + n));
        }
        CHECK(result.extra[3] == 9000);
    }
    CHECK(syscall(SYS_getgroups, 2, result.extra) == -1 && errno == EINVAL);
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
        _exit(credentials());
    }
    int status;
    CHECK(waitpid(child, &status, 0) == child && status == 0);
    for (int r = 0; r < 5; ++r)
        printf("UTD-QUERIES trial=%d calls=4096 ns=%lld\n", r, (long long)times[r]);
    puts("UTD-QUERIES-PASS");
    return 0;
}
