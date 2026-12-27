/* Linux dynamic executable regression. Run from a regular file in the bundle. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(test) do { if (!(test)) { fprintf(stderr, "line %d: %s\n", __LINE__, #test); return 1; } } while (0)

static int check_link(const char *link, const char *name) {
    char target[4096];
    struct stat binary, info;
    ssize_t n = readlink(link, target, sizeof(target));
    CHECK(n > 0 && n < (ssize_t)sizeof(target));
    target[n] = 0;
    CHECK(target[0] == '/' && !strcmp(target, name));
    CHECK(stat(name, &binary) == 0 && S_ISREG(binary.st_mode));
    CHECK(lstat(link, &info) == 0 && S_ISLNK(info.st_mode));
    CHECK(stat(link, &info) == 0 && info.st_ino == binary.st_ino && info.st_size == binary.st_size);
    CHECK(access(link, X_OK) == 0);
    CHECK(open(link, O_RDONLY | O_NOFOLLOW) == -1 && errno == ELOOP);
    int fd = open(link, O_RDONLY | O_CLOEXEC);
    CHECK(fd >= 0 && fstat(fd, &info) == 0 && info.st_ino == binary.st_ino);
    CHECK(read(fd, target, 4) == 4 && !memcmp(target, "\177ELF", 4));
    CHECK(close(fd) == 0);
    return 0;
}

int main(int argc, char **argv) {
    char name[4096], numeric[64];
    const char *link = "/proc/self/exe";
    ssize_t n = readlink(link, name, sizeof(name));
    CHECK(n > 0 && n < (ssize_t)sizeof(name));
    name[n] = 0;
    snprintf(numeric, sizeof(numeric), "/proc/%d/exe", getpid());
    CHECK(check_link(link, name) == 0 && check_link(numeric, name) == 0);
    int proc = open("/proc", O_RDONLY | O_DIRECTORY | O_CLOEXEC);
    struct stat tasks;
    CHECK(proc >= 0 && fstatat(proc, "self/task/", &tasks, 0) == 0);
    CHECK(S_ISDIR(tasks.st_mode) && tasks.st_nlink == 3);
    CHECK(close(proc) == 0);
    if (argc == 2) {
        CHECK(!strcmp(argv[0], "restarted") && !strcmp(name, argv[1]));
        return 0;
    }
    CHECK(argc == 1);
    pid_t child = fork();
    CHECK(child >= 0);
    if (child == 0) {
        execl(link, "restarted", name, (char *)NULL);
        _exit(127);
    }
    int status;
    CHECK(waitpid(child, &status, 0) == child && WIFEXITED(status) && WEXITSTATUS(status) == 0);
    puts("PROC-EXE-PASS");
    return 0;
}
