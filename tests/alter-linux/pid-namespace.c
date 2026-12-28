// Build dynamically on x86-64 and run without capabilities in a prepared tree.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <linux/nsfs.h>
#include <linux/sched.h>
#include <sched.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define CHECK(test) do { if (!(test)) { \
    fprintf(stderr, "pid-namespace:%d %s (errno %d)\n", __LINE__, #test, errno); \
    _exit(1); \
} } while (0)

static void wait_ok(pid_t child) {
    int status = 0;
    CHECK(waitpid(child, &status, 0) == child);
    CHECK(WIFEXITED(status) && !WEXITSTATUS(status));
}

static void check_clocks(pid_t outer, pid_t parent) {
    struct timespec value;
    clockid_t process;
    CHECK(clock_getcpuclockid(1, &process) == 0);
    CHECK(clock_gettime(process, &value) == 0);
    const clockid_t thread = (clockid_t)((~1u << 3) | 6);
    CHECK(clock_getres(thread, &value) == 0);
    CHECK(clock_gettime(thread, &value) == 0);
    for (int i = 0; i < 2; i++) {
        unsigned int hidden = i ? (unsigned int)outer : (unsigned int)parent;
        const clockid_t clock = (clockid_t)((~hidden << 3) | 2);
        CHECK(clock_getres(clock, &value) == -1 && errno == EINVAL);
        CHECK(clock_gettime(clock, &value) == -1 && errno == EINVAL);
    }
}

static void verify_init(pid_t parent, int fd) {
    CHECK(getpid() == 1 && gettid() == 1 && getppid() == 0);
    CHECK(kill(1, 0) == 0 && syscall(SYS_tgkill, 1, 1, 0) == 0);
    CHECK(kill(parent, 0) == -1 && errno == ESRCH);
    CHECK(syscall(SYS_pidfd_open, parent, 0) == -1 && errno == ESRCH);
    CHECK(getpgid(parent) == -1 && errno == ESRCH);
    CHECK(sched_getscheduler(parent) == -1 && errno == ESRCH);
    pid_t outer;
    CHECK(read(fd, &outer, sizeof(outer)) == sizeof(outer));
    CHECK(outer > 1 && kill(outer, 0) == -1 && errno == ESRCH);
    check_clocks(outer, parent);
    struct ucred peer;
    socklen_t bytes = sizeof(peer);
    CHECK(getsockopt(fd, SOL_SOCKET, SO_PEERCRED, &peer, &bytes) == 0 && peer.pid == 0);
    char line[96], expected[96];
    snprintf(expected, sizeof(expected), "NSpid:\t%d\t1\n", outer);
    FILE *status_file = fopen("/proc/self/status", "r");
    CHECK(status_file);
    int found = 0;
    while (fgets(line, sizeof(line), status_file))
        if (!strcmp(line, expected)) ++found;
    CHECK(fclose(status_file) == 0 && found == 1);
    int self = syscall(SYS_pidfd_open, 1, 0);
    CHECK(self >= 0 && syscall(SYS_pidfd_send_signal, self, 0, NULL, 0) == 0);
    CHECK(close(self) == 0);
    int handle = open("/proc/self/ns/pid", O_RDONLY);
    CHECK(handle >= 0 && ioctl(handle, NS_GET_NSTYPE) == CLONE_NEWPID);
    struct stat st;
    CHECK(fstat(handle, &st) == 0 && close(handle) == 0);
    CHECK(write(fd, &st.st_ino, sizeof(st.st_ino)) == sizeof(st.st_ino));
    pid_t child = fork();
    CHECK(child >= 0);
    if (!child) {
        CHECK(getpid() > 1 && getpid() == gettid() && getppid() == 1);
        CHECK(kill(1, SIGKILL) == 0);
        CHECK(kill(parent, 0) == -1 && errno == ESRCH);
        CHECK(stat("/proc/self/ns/pid", &st) == 0);
        _exit(0);
    }
    wait_ok(child);
    // The parent exits first. Its child must be adopted by this namespace.
    child = fork();
    CHECK(child >= 0);
    if (!child) {
        int grandchild = fork();
        CHECK(grandchild >= 0);
        if (!grandchild) {
            for (int i = 0; i != 500 && getppid() != 1; ++i) usleep(1000);
            CHECK(getppid() == 1);
        }
        _exit(0);
    }
    wait_ok(child);
    int status;
    CHECK(waitpid(-1, &status, 0) > 1 && WIFEXITED(status) && !WEXITSTATUS(status));
    child = fork();
    CHECK(child >= 0);
    if (!child) {
        for (;;) pause();
    }
    CHECK(write(fd, &child, sizeof(child)) == sizeof(child));
}

int main(void) {
    alarm(45);
    int pair[2], parent_tid = -1, child_tid = -1;
    pid_t outer = getpid();
    CHECK(outer > 1 && geteuid() != 0);
    CHECK(socketpair(AF_UNIX, SOCK_STREAM, 0, pair) == 0);
    struct stat initial, nested, saved;
    CHECK(stat("/proc/self/ns/pid", &initial) == 0);
    struct clone_args args = {
        .flags = CLONE_NEWUSER | CLONE_NEWPID | CLONE_PARENT_SETTID | CLONE_CHILD_SETTID,
        .parent_tid = (uintptr_t)&parent_tid, .child_tid = (uintptr_t)&child_tid,
        .exit_signal = SIGCHLD,
    };
    pid_t child = syscall(SYS_clone3, &args, sizeof(args));
    CHECK(child >= 0);
    if (!child) {
        CHECK(close(pair[0]) == 0 && child_tid == 1);
        verify_init(outer, pair[1]);
        _exit(0);
    }
    CHECK(close(pair[1]) == 0 && child > 1 && parent_tid == child);
    char path[80], link[48], expected[48];
    snprintf(path, sizeof(path), "/proc/%d/ns/pid", child);
    int handle = open(path, O_RDONLY);
    CHECK(handle >= 0 && ioctl(handle, NS_GET_NSTYPE) == CLONE_NEWPID);
    CHECK(fstat(handle, &nested) == 0 && nested.st_ino != initial.st_ino);
    int n = snprintf(expected, sizeof(expected), "pid:[%lu]", (unsigned long)nested.st_ino);
    CHECK(readlink(path, link, sizeof(link)) == n && memcmp(link, expected, n) == 0);
    CHECK(kill(child, 0) == 0);
    CHECK(write(pair[0], &child, sizeof(child)) == sizeof(child));
    ino_t id;
    CHECK(read(pair[0], &id, sizeof(id)) == sizeof(id) && id == nested.st_ino);
    pid_t last;
    CHECK(read(pair[0], &last, sizeof(last)) == sizeof(last));
    wait_ok(child);
    CHECK(kill(last, 0) == -1 && errno == ESRCH);
    CHECK(fstat(handle, &saved) == 0 && saved.st_ino == nested.st_ino);
    CHECK(close(handle) == 0 && close(pair[0]) == 0);
    puts("PID-NAMESPACE-PASS");
    return 0;
}
