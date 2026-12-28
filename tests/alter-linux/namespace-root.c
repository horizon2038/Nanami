// Test the shared root of a short-lived CLONE_FS helper without any
// capabilities in the initial user namespace. Run in a disposable tree.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <linux/capability.h>
#include <sched.h>
#include <signal.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "namespace-root:%d %s (errno %d)\n", __LINE__, #expr, errno); \
    _exit(1); \
} } while (0)

static int enter_root(void *unused) {
    (void)unused;
    CHECK(chroot("/proc/self/fdinfo/") == 0);
    CHECK(chdir("/") == 0);
    CHECK(access("/proc", F_OK) == -1 && errno == ENOENT);
    return 0;
}

static void wait_ok(pid_t child) {
    int status;
    CHECK(child > 0 && waitpid(child, &status, 0) == child);
    CHECK(WIFEXITED(status) && WEXITSTATUS(status) == 0);
}

int main(void) {
    struct __user_cap_header_struct hdr = { .version = _LINUX_CAPABILITY_VERSION_3 };
    struct __user_cap_data_struct caps[2] = {0};
    alarm(45);
    CHECK(geteuid() != 0);
    CHECK(chroot("/proc/self/fdinfo") == -1 && errno == EPERM);
    int proc = open("/proc", O_RDONLY | O_DIRECTORY);
    int source = open("/etc/passwd", O_RDONLY);
    CHECK(proc >= 0 && source >= 0);
    CHECK(unshare(CLONE_NEWUSER) == 0);
    CHECK(syscall(SYS_capget, &hdr, caps) == 0);
    unsigned admin = 1u << CAP_SYS_ADMIN, root = 1u << CAP_SYS_CHROOT;
    CHECK((caps[0].effective & (admin | root)) == (admin | root));
    pid_t child = fork();
    CHECK(child >= 0);
    if (!child) {
        memset(caps, 0, sizeof(caps));
        CHECK(syscall(SYS_capset, &hdr, caps) == 0);
        CHECK(chroot("/proc/self/fdinfo") == -1 && errno == EPERM);
        caps[0].permitted = caps[0].effective = root;
        CHECK(syscall(SYS_capset, &hdr, caps) == -1 && errno == EPERM);
        _exit(0);
    }
    wait_ok(child);
    static unsigned char stack[65536] __attribute__((aligned(16)));
    child = clone(enter_root, stack + sizeof(stack), CLONE_VM | CLONE_VFORK | CLONE_FS | SIGCHLD, NULL);
    wait_ok(child);
    struct stat st;
    CHECK(stat("/", &st) == 0 && S_ISDIR(st.st_mode));
    char buf[64];
    CHECK(getcwd(buf, sizeof(buf)) && !strcmp(buf, "/"));
    CHECK(open("/etc/passwd", O_RDONLY) == -1 && errno == ENOENT);
    CHECK(open("../../../etc/passwd", O_RDONLY) == -1 && errno == ENOENT);
    CHECK(openat(proc, "/proc/self/status", O_RDONLY) == -1 && errno == ENOENT);
    CHECK(access("/dev/null", F_OK) == -1 && errno == ENOENT);
    CHECK(stat("/proc", &st) == -1 && errno == ENOENT);
    CHECK(unshare(CLONE_NEWUSER) == -1 && errno == EPERM);
    CHECK(read(source, buf, sizeof(buf)) > 0);
    int task = openat(proc, "self/task", O_DIRECTORY | O_RDONLY);
    CHECK(task >= 0 && fstat(task, &st) == 0 && st.st_nlink == 3);
    int table = openat(proc, "self/fd/", O_DIRECTORY | O_RDONLY);
    CHECK(table >= 0);
    char slot[32];
    snprintf(slot, sizeof(slot), "%d", task);
    CHECK(fstatat(table, slot, &st, 0) == 0 && S_ISDIR(st.st_mode));
    CHECK(fstatat(table, slot, &st, AT_SYMLINK_NOFOLLOW) == 0 && S_ISLNK(st.st_mode));
    CHECK(close(task) == 0);
    CHECK(fstatat(table, slot, &st, 0) == -1 && errno == ENOENT);
    CHECK(dup2(source, task) == task);
    CHECK(fstatat(table, slot, &st, 0) == 0 && S_ISREG(st.st_mode));
    CHECK(close(task) == 0 && close(table) == 0 && close(proc) == 0 && close(source) == 0);
    memset(caps, 0, sizeof(caps));
    caps[0].permitted = caps[0].effective = admin;
    CHECK(syscall(SYS_capset, &hdr, caps) == 0);
    struct __user_cap_data_struct actual[2];
    CHECK(syscall(SYS_capget, &hdr, actual) == 0 && !memcmp(caps, actual, sizeof(caps)));
    child = fork();
    CHECK(child >= 0);
    if (!child) {
        CHECK(access("/proc/self", F_OK) == -1 && errno == ENOENT);
        CHECK(chroot("/") == -1 && errno == EPERM);
        _exit(0);
    }
    wait_ok(child);
    puts("NAMESPACE-ROOT-PASS");
    return 0;
}
