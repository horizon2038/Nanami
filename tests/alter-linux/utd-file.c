// Exercise stable open-description queries and every transition to shared state.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <sched.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <stdlib.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
#define CHECK(condition) do { if (!(condition)) { \
    fprintf(stderr, "utd-file line %d (errno %d)\n", __LINE__, errno); \
    return 1; \
} } while (0)

static long long now(void) {
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t)) abort();
    return t.tv_sec * 1000000000LL + t.tv_nsec;
}

static int queries(int fd, int mask, int descriptor, int pos, int loops) {
    for (int i = 0; i < loops; ++i) {
        CHECK(syscall(SYS_fcntl, fd, F_GETFD, 0) == descriptor);
        CHECK((syscall(SYS_fcntl, fd, F_GETFL, 0) & (O_APPEND | O_NONBLOCK | O_ACCMODE)) == mask);
        CHECK(syscall(SYS_lseek, fd, 0, SEEK_CUR) == pos);
    }
    return 0;
}

static int change_cwd(void *arg) {
    int *sync = arg;
    char c;
    if (read(sync[0], &c, 1) != 1 || usleep(10000)) return 2;
    return chdir("/") != 0;
}

static int check_cwd(void) {
    static _Alignas(4096) char buf[8192];
    static _Alignas(16) char stack[65536];
    CHECK(!chdir("/tmp"));
    for (int i = 0; i < 5; ++i) {
        long long start = now();
        for (int j = 0; j < 4096; ++j) {
            char *dst = buf + (j & 1 ? 1 : 4091);
            CHECK(syscall(SYS_getcwd, dst, 5) == 5 && !memcmp(dst, "/tmp", 5));
        }
        printf("CWD trial=%d ns=%lld\n", i, now() - start);
    }
    buf[1] = '!';
    CHECK(syscall(SYS_getcwd, buf + 1, 4) == -1 && errno == ERANGE && buf[1] == '!');
    CHECK(syscall(SYS_getcwd, buf + 4094, 8) == 5 && !memcmp(buf + 4094, "/tmp", 5));

    // CLONE_FS can outlive its initial VM. Wait for the new path using
    // getcwd alone so an incorrectly installed receiver cannot be revoked
    // by an unrelated syscall in the loop.
    int sync[2], status;
    CHECK(!pipe(sync));
    pid_t child = clone(change_cwd, stack + sizeof stack, CLONE_FS | SIGCHLD, sync);
    CHECK(child >= 0 && write(sync[1], "!", 1) == 1);
    long n = 0;
    for (int i = 0; i < 100000 && n != 2; ++i) {
        n = syscall(SYS_getcwd, buf, 8);
        CHECK(n == 2 || (n == 5 && !memcmp(buf, "/tmp", 5)));
    }
    CHECK(n == 2 && !memcmp(buf, "/", 2));
    CHECK(waitpid(child, &status, 0) == child && WIFEXITED(status) && !WEXITSTATUS(status));
    CHECK(!close(sync[0]) && !close(sync[1]));
    return 0;
}

int main(void) {
    char path[] = "utd-file-XXXXXX";
    int fd = mkstemp(path);
    CHECK(fd >= 0 && !unlink(path));
    CHECK(write(fd, "abcdefghij", 10) == 10);
    CHECK(fcntl(fd, F_SETFD, FD_CLOEXEC) == 0);
    for (int i = 0; i < 5; ++i) {
        CHECK(lseek(fd, i, SEEK_SET) == i);
        int flags = i & 1 ? O_APPEND : 0;
        CHECK(fcntl(fd, F_SETFL, flags) == 0);
        long long start = now();
        CHECK(!queries(fd, O_RDWR | flags, FD_CLOEXEC, i, 2048));
        printf("UTD-FILE trial=%d calls=6144 ns=%lld\n", i, now() - start);
    }
    int alias = dup(fd);
    CHECK(alias >= 0 && !queries(alias, O_RDWR, 0, 4, 64));
    CHECK(lseek(alias, 2, SEEK_CUR) == 6);
    CHECK(fcntl(alias, F_SETFL, O_NONBLOCK) == 0);
    CHECK(!queries(fd, O_RDWR | O_NONBLOCK, FD_CLOEXEC, 6, 64));
    CHECK(!close(alias));
    int sync[2];
    CHECK(!pipe(sync));
    pid_t child = fork();
    CHECK(child >= 0);
    if (!child) {
        char c;
        if (read(sync[0], &c, 1) != 1 || lseek(fd, 8, SEEK_SET) != 8 ||
            fcntl(fd, F_SETFL, O_APPEND)) _exit(2);
        _exit(0);
    }
    CHECK(!queries(fd, O_RDWR | O_NONBLOCK, FD_CLOEXEC, 6, 64));
    CHECK(write(sync[1], "!", 1) == 1);
    int status;
    CHECK(waitpid(child, &status, 0) == child && WIFEXITED(status) && !WEXITSTATUS(status));
    CHECK(!queries(fd, O_RDWR | O_APPEND, FD_CLOEXEC, 8, 128));
    CHECK(!close(sync[0]) && !close(sync[1]) && !close(fd));
    CHECK(fcntl(fd, F_GETFL) < 0 && errno == EBADF);
    CHECK(lseek(fd, 0, SEEK_CUR) < 0 && errno == EBADF);
    CHECK(!check_cwd());
    puts("UTD-FILE-PASS");
    return 0;
}
