// Libraries can reorder or shorten argv while an observer reads cmdline.
// Only writes to the original argument strings should change those bytes.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>

static const char self[] = "/proc/self/cmdline";
static const char expected[] = "window\0--mode\0\0normal\0tail";

static int check(const char *path, const char *stage, const char *wanted, size_t n, size_t chunk) {
    char bytes[sizeof(expected) + 1];
    int fd = open(path, O_RDONLY | O_CLOEXEC);
    if (fd < 0) { perror("cmdline"); return 1; }
    size_t done = 0;
    while (done < sizeof(bytes)) {
        size_t left = sizeof(bytes) - done;
        ssize_t got = read(fd, bytes + done, left < chunk ? left : chunk);
        if (got < 0 && errno == EINTR) continue;
        if (got < 0) { perror(stage); close(fd); return 2; }
        if (!got) break;
        done += (size_t)got;
    }
    close(fd);
    if (done != n || memcmp(bytes, wanted, n)) {
        fprintf(stderr, "%s: cmdline mismatch, read %zu of %zu bytes\n", stage, done, n);
        return 3;
    }
    return 0;
}

int main(int argc, char **argv) {
    if (argc == 1) {
        execl("/proc/self/exe", "window", "--mode", "", "normal", "tail", (char *)NULL);
        perror("exec");
        return 1;
    }
    if (argc != 5 || check(self, "initial", expected, sizeof(expected), 3)) return 2;
    char *mode = argv[3];
    // Simulate an option parser removing its flags and terminating argv.
    argv[1] = argv[4];
    argv[2] = NULL;
    if (check(self, "shortened argv", expected, sizeof(expected), 64)) return 3;
    char changed[sizeof(expected)];
    memcpy(changed, expected, sizeof(changed));
    char *old = memmem(changed, sizeof(changed), "normal", 6);
    if (!old) return 4;
    memcpy(old, "test\0X", 6);
    memcpy(mode, old, 6);
    if (check(self, "edited string", changed, sizeof(changed), 1)) return 5;
    pid_t child = fork();
    if (child < 0) return 6;
    if (!child) {
        char parent[64];
        snprintf(parent, sizeof(parent), "/proc/%ld/cmdline", (long)getppid());
        if (check(parent, "parent from child", changed, sizeof(changed), 5)) _exit(1);
        *mode = *old = 'b';
        _exit(check(self, "child", changed, sizeof(changed), 7));
    }
    int status;
    if (waitpid(child, &status, 0) != child || !WIFEXITED(status) || WEXITSTATUS(status)) return 7;
    if (check(self, "parent", changed, sizeof(changed), 7)) return 8;
    // Overwriting the last terminator selects the single-title convention.
    argv[4][4] = '!';
    if (check(self, "title", "window", sizeof("window"), 3)) return 9;
    puts("PROC-CMDLINE-PASS");
    return 0;
}
