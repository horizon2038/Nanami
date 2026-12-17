// Verify single-ID maps from both sides of an unprivileged user namespace.
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/sched.h>
#include <linux/nsfs.h>
#include <linux/magic.h>
#include <sched.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/auxv.h>
#include <sys/ioctl.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/statfs.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(condition) do { if (!(condition)) { \
    fprintf(stderr, "user-namespace line %d failed %s (errno %d)\n", __LINE__, #condition, errno); \
    _exit(1); \
} } while (0)

static char user_map[64], group_map[64], path[128];
static int file, channel[2];

static int namespace_handle(pid_t pid, struct stat *st) {
    char path[96], name[64], tag[64];
    if (pid) snprintf(path, sizeof(path), "/proc/%d/ns/user", pid);
    else strcpy(path, "/proc/self/ns/user");
    CHECK(access(path, F_OK) == 0);
    CHECK(lstat(path, st) == 0 && S_ISLNK(st->st_mode));
    CHECK(stat(path, st) == 0 && S_ISREG(st->st_mode));
    int n = snprintf(tag, sizeof(tag), "user:[%lu]", (unsigned long)st->st_ino);
    CHECK(readlink(path, name, sizeof(name)) == n && memcmp(name, tag, n) == 0);
    CHECK(readlink(path, name, 3) == 3 && memcmp(name, "use", 3) == 0);
    CHECK(open(path, O_NOFOLLOW | O_RDONLY) == -1 && errno == ELOOP);
    int fd = open(path, O_RDONLY | O_CLOEXEC);
    CHECK(fd >= 0);
    struct stat desc;
    CHECK(fstat(fd, &desc) == 0 && st->st_ino == desc.st_ino && st->st_dev == desc.st_dev);
    CHECK(ioctl(fd, NS_GET_NSTYPE) == CLONE_NEWUSER);
    struct statfs fs;
    CHECK(fstatfs(fd, &fs) == 0 && fs.f_type == NSFS_MAGIC);
    CHECK(read(fd, name, 1) == -1 && errno == EINVAL);
    return fd;
}

static void put(pid_t pid, const char *name, const char *data, int error) {
    char namebuf[80];
    snprintf(namebuf, sizeof(namebuf), "/proc/%d/%s", pid, name);
    int fd = open(namebuf, O_WRONLY | O_CLOEXEC);
    CHECK(fd >= 0 && (fcntl(fd, F_GETFL) & O_ACCMODE) == O_WRONLY);
    ssize_t result = write(fd, data, strlen(data));
    if (error) CHECK(result == -1 && errno == error);
    else CHECK(result == (ssize_t)strlen(data));
    CHECK(close(fd) == 0);
}

static void install(pid_t pid) {
    put(pid, "uid_map", "0 0 1\n", EPERM);
    put(pid, "uid_map", "4294967295 70001 1\n", EINVAL);
    put(pid, "gid_map", group_map, EPERM);
    put(pid, "uid_map", user_map, 0);
    put(pid, "uid_map", user_map, EPERM);
    put(pid, "setgroups", "deny\n", 0);
    put(pid, "setgroups", "allow\n", EPERM);
    put(pid, "gid_map", group_map, 0);
    put(pid, "gid_map", group_map, EPERM);
}

static void mapped(void) {
    CHECK(getuid() == 0 && geteuid() == 0 && getgid() == 42 && getegid() == 42);
    uid_t r, e, s;
    CHECK(getresuid(&r, &e, &s) == 0 && r == 0 && e == 0 && s == 0);
    CHECK(setuid(1) == -1 && errno == EINVAL);
    CHECK(setgid(70002) == -1 && errno == EINVAL);
    CHECK(setresuid(-1, 0, -1) == 0 && setresgid(42, -1, 42) == 0);
    CHECK(setresuid(0, -1, 70001) == -1 && errno == EINVAL);
    CHECK(setresgid(42, 0, -1) == -1 && errno == EINVAL);
    CHECK(syscall(SYS_setgroups, 0, NULL) == -1 && errno == EPERM);
    int fd = open("/proc/self/uid_map", O_RDONLY);
    char buf[96] = {0};
    CHECK(fd >= 0 && read(fd, buf, 80) > 0 && close(fd) == 0);
    unsigned a, b, c;
    CHECK(sscanf(buf, "%u %u %u", &a, &b, &c) == 3 && !a && b == 70001 && c == 1);
    struct stat st;
    CHECK(fstat(file, &st) == 0 && st.st_uid == 0 && st.st_gid == 42);
    CHECK(stat("/etc/passwd", &st) == 0 && st.st_uid == 65534 && st.st_gid == 65534);
    // UID 0 here has no authority over this parent-owned filesystem.
    CHECK(access(path, R_OK) == -1 && errno == EACCES);
    CHECK(open(path, O_RDONLY) == -1 && errno == EACCES);
    struct ucred peer;
    socklen_t bytes = sizeof(peer);
    CHECK(getsockopt(channel[1], SOL_SOCKET, SO_PEERCRED, &peer, &bytes) == 0);
    CHECK(peer.uid == 0 && peer.gid == 42);
}

static int child(void *unused) {
    (void)unused;
    CHECK(close(channel[0]) == 0);
    CHECK(getuid() == 65534 && getgid() == 65534);
    CHECK(setuid(65534) == -1 && errno == EINVAL);
    int fd = open("/proc/self/uid_map", O_RDONLY);
    char byte;
    CHECK(fd >= 0 && read(fd, &byte, 1) == 0 && close(fd) == 0);
    CHECK(write(channel[1], "A", 1) == 1);
    CHECK(read(channel[1], &byte, 1) == 1 && byte == 'B');
    mapped();
    return 0;
}

static void nested(void) {
    CHECK(unshare(CLONE_NEWUSER) == 0);
    CHECK(unshare(CLONE_NEWUSER) == -1 && errno == EPERM);
    put(getpid(), "uid_map", "123 70001 1", 0);
    put(getpid(), "setgroups", "deny", 0);
    put(getpid(), "gid_map", "456 70002 1", 0);
    CHECK(getuid() == 123 && getgid() == 456);
    CHECK(unshare(CLONE_NEWUSER) == 0);
    CHECK(getuid() == 65534 && getgid() == 65534);
    put(getpid(), "uid_map", "99 70001 1", EPERM);
    put(getpid(), "setgroups", "allow", EPERM);
    put(getpid(), "uid_map", "99 123 1", 0);
    put(getpid(), "gid_map", "77 456 1", 0);
    CHECK(getuid() == 99 && getgid() == 77);
    struct stat st;
    CHECK(fstat(file, &st) == 0 && st.st_uid == 99 && st.st_gid == 77);
    int fd = open("/proc/self/uid_map", O_RDONLY);
    char buf[80] = {0};
    unsigned a, b, c;
    CHECK(fd >= 0 && read(fd, buf, sizeof(buf) - 1) > 0 && close(fd) == 0);
    CHECK(sscanf(buf, "%u %u %u", &a, &b, &c) == 3 && a == 99 && b == 123 && c == 1);
    CHECK(open(path, O_RDONLY) == -1 && errno == EACCES);
    CHECK(write(channel[1], "N", 1) == 1);
    CHECK(read(channel[1], buf, 1) == 1 && buf[0] == 'P');
}

int main(int argc, char **argv) {
    if (argc == 2 && !strcmp(argv[1], "exec")) {
        CHECK(getuid() == 0 && getgid() == 42);
        CHECK(getauxval(AT_UID) == 0 && getauxval(AT_EUID) == 0);
        CHECK(getauxval(AT_GID) == 42 && getauxval(AT_EGID) == 42);
        puts("USER-NAMESPACE-PASS");
        return 0;
    }
    CHECK(getuid() == 70001 && getgid() == 70002);
    alarm(60);
    struct stat initial, current, saved;
    int initial_fd = namespace_handle(0, &initial);
    DIR *dir = opendir("/proc/self/ns");
    CHECK(dir);
    int found = 0;
    for (struct dirent *ent; (ent = readdir(dir));) {
        if (!strcmp(ent->d_name, "user") && ent->d_type == DT_LNK) ++found;
    }
    CHECK(found == 1);
    CHECK(fstatat(dirfd(dir), "user", &current, 0) == 0 && current.st_ino == initial.st_ino);
    CHECK(closedir(dir) == 0);
    snprintf(user_map, sizeof(user_map), "0 %u 1\n", getuid());
    snprintf(group_map, sizeof(group_map), "42 %u 1\n", getgid());
    snprintf(path, sizeof(path), "/tmp/user-namespace-%d", getpid());
    file = open(path, O_CREAT | O_EXCL | O_RDWR, 0000);
    CHECK(file >= 0);
    CHECK(socketpair(AF_UNIX, SOCK_STREAM, 0, channel) == 0);
    static unsigned char stack[65536] __attribute__((aligned(16)));
    CHECK(clone(child, stack + sizeof(stack), CLONE_NEWUSER | CLONE_FS | SIGCHLD, NULL) == -1 && errno == EINVAL);
    int pid = clone(child, stack + sizeof(stack), CLONE_NEWUSER | SIGCHLD, NULL);
    CHECK(pid > 0);
    char byte;
    CHECK(read(channel[0], &byte, 1) == 1 && byte == 'A');
    int child_fd = namespace_handle(pid, &current);
    CHECK(current.st_ino != initial.st_ino);
    install(pid);
    CHECK(write(channel[0], "B", 1) == 1);
    int status;
    CHECK(waitpid(pid, &status, 0) == pid && WIFEXITED(status) && WEXITSTATUS(status) == 0);
    CHECK(fstat(child_fd, &saved) == 0 && saved.st_ino == current.st_ino);
    CHECK(close(child_fd) == 0);
    CHECK(getuid() == 70001 && getgid() == 70002);
    struct clone_args args = { .flags = CLONE_NEWUSER, .exit_signal = SIGCHLD };
    pid = syscall(SYS_clone3, &args, sizeof(args));
    CHECK(pid >= 0);
    if (pid == 0) {
        CHECK(getuid() == 65534 && getgid() == 65534);
        install(getpid());
        mapped();
        _exit(0);
    }
    CHECK(waitpid(pid, &status, 0) == pid && WIFEXITED(status) && WEXITSTATUS(status) == 0);
    struct stat st;
    CHECK(fstat(file, &st) == 0 && st.st_uid == 70001 && st.st_gid == 70002);
    pid = fork();
    CHECK(pid >= 0);
    if (pid == 0) {
        nested();
        _exit(0);
    }
    CHECK(read(channel[0], &byte, 1) == 1 && byte == 'N');
    char name[64], buf[80] = {0};
    unsigned a, b, c;
    snprintf(name, sizeof(name), "/proc/%d/uid_map", pid);
    int fd = open(name, O_RDONLY);
    CHECK(fd >= 0 && read(fd, buf, sizeof(buf) - 1) > 0 && close(fd) == 0);
    CHECK(sscanf(buf, "%u %u %u", &a, &b, &c) == 3 && a == 99 && b == 70001 && c == 1);
    CHECK(write(channel[0], "P", 1) == 1);
    CHECK(waitpid(pid, &status, 0) == pid && WIFEXITED(status) && WEXITSTATUS(status) == 0);
    int prior = open("/proc/self/uid_map", O_RDONLY);
    CHECK(prior >= 0 && unshare(CLONE_NEWUSER) == 0);
    int self_fd = namespace_handle(0, &current);
    CHECK(current.st_ino != initial.st_ino && current.st_ino != saved.st_ino);
    CHECK(fstat(initial_fd, &saved) == 0 && saved.st_ino == initial.st_ino);
    CHECK(close(initial_fd) == 0 && close(self_fd) == 0);
    CHECK(getuid() == 65534 && getgid() == 65534);
    char prior_map[64] = {0};
    CHECK(read(prior, prior_map, sizeof(prior_map)) > 0);
    CHECK(!strcmp(prior_map, "         0          0 4294967295\n"));
    CHECK(close(prior) == 0);
    install(getpid());
    mapped();
    CHECK(unlink(path) == 0);
    execl(argv[0], argv[0], "exec", NULL);
    CHECK(0);
}
