/* Run in a fresh Alter/Linux bundle with the requested UID and GID. */
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/filter.h>
#include <linux/seccomp.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/prctl.h>
#include <sys/stat.h>
#include <sys/statfs.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(test) do { if (!(test)) { \
    fprintf(stderr, "task-status line %d failed %s (errno %d)\n", __LINE__, #test, errno); \
    return 1; \
} } while (0)

static int check_initial_maps(void) {
    const char *names[] = {"uid_map", "gid_map", "setgroups"};
    const char *identity = "         0          0 4294967295\n";
    DIR *dir = opendir("/proc/self");
    CHECK(dir);
    unsigned found = 0;
    for (struct dirent *ent; (ent = readdir(dir));) {
        for (unsigned i = 0; i < 3; ++i) {
            if (strcmp(ent->d_name, names[i]) == 0) found |= 1u << i;
        }
    }
    CHECK(found == 7);
    for (unsigned i = 0; i < 3; ++i) {
        int fd = openat(dirfd(dir), names[i], O_RDONLY | O_CLOEXEC);
        CHECK(fd >= 0);
        struct stat st;
        struct statfs fs;
        CHECK(fstat(fd, &st) == 0 && S_ISREG(st.st_mode));
        CHECK(fstatfs(fd, &fs) == 0 && fs.f_type == 0x9fa0);
        const char *expected = i == 2 ? "allow\n" : identity;
        char buf[64];
        size_t size = strlen(expected);
        CHECK(read(fd, buf, 3) == 3);
        char tail[3];
        CHECK(pread(fd, tail, sizeof(tail), size - 2) == 2);
        CHECK(memcmp(tail, expected + size - 2, 2) == 0);
        CHECK(read(fd, buf + 3, sizeof(buf) - 3) == (ssize_t)size - 3);
        CHECK(memcmp(buf, expected, size) == 0 && read(fd, buf, 1) == 0);
        CHECK(lseek(fd, 0, SEEK_SET) == 0);
        CHECK(read(fd, buf, sizeof(buf)) == (ssize_t)size && memcmp(buf, expected, size) == 0);
        CHECK(close(fd) == 0);
        CHECK(openat(dirfd(dir), names[i], O_WRONLY | O_CLOEXEC) == -1 && errno == EROFS);
    }
    CHECK(closedir(dir) == 0);
    return 0;
}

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
    CHECK(check_initial_maps() == 0);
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
        CHECK(check_initial_maps() == 0);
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
