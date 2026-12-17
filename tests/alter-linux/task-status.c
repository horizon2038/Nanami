/* Run in a fresh Alter/Linux bundle with the requested UID and GID. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <linux/filter.h>
#include <linux/seccomp.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/prctl.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(test) do { if (!(test)) { \
    fprintf(stderr, "task-status line %d failed %s (errno %d)\n", __LINE__, #test, errno); \
    return 1; \
} } while (0)

static int check_status(unsigned uid, unsigned gid, int locked, int filters) {
    char buf[4096], line[128];
    int fd = open("/proc/self/status", O_RDONLY | O_CLOEXEC);
    CHECK(fd >= 0);
    size_t total = 0;
    for (;;) {
        CHECK(total + 31 < sizeof(buf));
        ssize_t n = read(fd, buf + total, 31);
        CHECK(n >= 0);
        if (!n) break;
        total += n;
    }
    buf[total] = 0;
    CHECK(close(fd) == 0);
    CHECK(getuid() == uid && geteuid() == uid && getgid() == gid && getegid() == gid);
    snprintf(line, sizeof(line), "\nUid:\t%u\t%u\t%u\t%u\n", uid, uid, uid, uid);
    CHECK(strstr(buf, line));
    snprintf(line, sizeof(line), "\nGid:\t%u\t%u\t%u\t%u\n", gid, gid, gid, gid);
    CHECK(strstr(buf, line));
    CHECK(getgroups(0, NULL) == 0 && strstr(buf, "\nGroups:\t\n"));
    CHECK(strstr(buf, "\nCapEff:\t0000000000000000\n"));
    CHECK(strstr(buf, "\nCapBnd:\t0000000000000000\n"));
    CHECK(prctl(PR_GET_NO_NEW_PRIVS, 0L, 0L, 0L, 0L) == locked);
    int mode = filters ? SECCOMP_MODE_FILTER : SECCOMP_MODE_DISABLED;
    CHECK(prctl(PR_GET_SECCOMP, 0L, 0L, 0L, 0L) == mode);
    snprintf(line, sizeof(line), "\nNoNewPrivs:\t%d\nSeccomp:\t%d\nSeccomp_filters:\t%d\n",
             locked, mode, filters);
    CHECK(strstr(buf, line));
    return 0;
}

int main(int argc, char **argv) {
    CHECK(argc == 3);
    unsigned uid = strtoul(argv[1], NULL, 10), gid = strtoul(argv[2], NULL, 10);
    CHECK(check_status(uid, gid, 0, 0) == 0);
    CHECK(prctl(PR_SET_NO_NEW_PRIVS, 1L, 0L, 0L, 0L) == 0);
    CHECK(check_status(uid, gid, 1, 0) == 0);
    struct sock_filter filter[] = {
        BPF_STMT(BPF_LD | BPF_W | BPF_ABS, offsetof(struct seccomp_data, nr)),
        BPF_JUMP(BPF_JMP | BPF_JEQ | BPF_K, SYS_getpgid, 0, 1),
        BPF_STMT(BPF_RET | BPF_K, SECCOMP_RET_ERRNO | EACCES),
        BPF_STMT(BPF_RET | BPF_K, SECCOMP_RET_ALLOW),
    };
    struct sock_fprog program = { .len = sizeof(filter) / sizeof(filter[0]), .filter = filter };
    CHECK(syscall(SYS_getpgid, 0) >= 0);
    CHECK(syscall(SYS_seccomp, SECCOMP_SET_MODE_FILTER, 0, &program) == 0);
    CHECK(check_status(uid, gid, 1, 1) == 0);
    CHECK(syscall(SYS_getpgid, 0) == -1 && errno == EACCES);
    pid_t child = fork();
    CHECK(child >= 0);
    if (child == 0) {
        CHECK(check_status(uid, gid, 1, 1) == 0);
        CHECK(syscall(SYS_seccomp, SECCOMP_SET_MODE_FILTER, 0, &program) == 0);
        CHECK(check_status(uid, gid, 1, 2) == 0);
        CHECK(syscall(SYS_getpgid, 0) == -1 && errno == EACCES);
        _exit(0);
    }
    int status;
    CHECK(waitpid(child, &status, 0) == child && WIFEXITED(status) && WEXITSTATUS(status) == 0);
    CHECK(check_status(uid, gid, 1, 1) == 0);
    printf("TASK-STATUS-PASS uid=%u gid=%u\n", uid, gid);
    return 0;
}
