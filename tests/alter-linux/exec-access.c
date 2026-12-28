// Run as a non-root user from a writable directory on an executable mount.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "exec-access line %d failed %s (errno %d)\n", __LINE__, #expr, errno); \
    return 1; \
} } while (0)

static int launch(const char *path, int allowed) {
    pid_t child = fork();
    CHECK(child >= 0);
    if (!child) {
        execl(path, path, "child", (char *)NULL);
        if (errno == EACCES) _exit(13);
        perror(path);
        _exit(1);
    }
    int status;
    CHECK(waitpid(child, &status, 0) == child && WIFEXITED(status));
    CHECK(WEXITSTATUS(status) == (allowed ? 42 : 13));
    return 0;
}

int main(int argc, char **argv) {
    if (argc >= 2 && !strcmp(argv[1], "child")) return 42;
    CHECK(argc == 1 && geteuid() != 0);
    int orig = open(".", O_RDONLY | O_DIRECTORY | O_CLOEXEC);
    int src = open("/proc/self/exe", O_RDONLY | O_CLOEXEC);
    CHECK(orig >= 0 && src >= 0);
    char dir[] = "exec-access.XXXXXX";
    CHECK(mkdtemp(dir));
    int dest = open(dir, O_RDONLY | O_DIRECTORY | O_CLOEXEC);
    CHECK(dest >= 0);
    CHECK(fchmod(dest, 0611) == 0);
    CHECK(chdir(dir) == -1 && errno == EACCES);
    CHECK(fchdir(dest) == -1 && errno == EACCES);
    CHECK(fchmod(dest, 0700) == 0);
    CHECK(fchdir(dest) == 0);
    int fd = open("elf", O_WRONLY | O_CREAT | O_EXCL, 0600);
    CHECK(fd >= 0);
    char data[16384];
    ssize_t n;
    while ((n = read(src, data, sizeof(data))) > 0) {
        for (ssize_t off = 0; off < n;) {
            ssize_t wrote = write(fd, data + off, n - off);
            CHECK(wrote > 0);
            off += wrote;
        }
    }
    CHECK(n == 0 && close(src) == 0 && close(fd) == 0);
    CHECK(symlink("elf", "alias") == 0);
    char cwd[PATH_MAX];
    CHECK(getcwd(cwd, sizeof(cwd)));
    fd = open("script", O_WRONLY | O_CREAT | O_EXCL, 0700);
    CHECK(fd >= 0 && dprintf(fd, "#!%s/elf child\n", cwd) > 0 && close(fd) == 0);
    // Owner bits override both group and other. Execute-only access never
    // grants an ordinary read description, even after a successful exec.
    CHECK(chmod("elf", 0411) == 0);
    CHECK(launch("./alias", 0) == 0);
    CHECK(chmod("elf", 0100) == 0);
    CHECK(launch("./alias", 1) == 0);
    CHECK(launch("./script", 1) == 0);
    CHECK(open("elf", O_RDONLY) == -1 && errno == EACCES);
    CHECK(chmod("elf", 0411) == 0);
    CHECK(launch("./elf", 0) == 0);
    CHECK(launch("./script", 0) == 0);
    CHECK(unlink("script") == 0 && unlink("alias") == 0 && unlink("elf") == 0);
    CHECK(fchdir(orig) == 0 && close(orig) == 0 && close(dest) == 0);
    CHECK(rmdir(dir) == 0);
    puts("EXEC-ACCESS-PASS");
    return 0;
}
