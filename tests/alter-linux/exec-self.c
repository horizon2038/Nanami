// Exercise a helper restart through procfs, including a second generation.
#define _GNU_SOURCE
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/auxv.h>
#include <sys/wait.h>
#include <unistd.h>

static const char link_path[] = "/proc/self/exe";

static void restart(const char *stage, const char *path) {
    execl(link_path, "worker", stage, path, (char *)NULL);
    perror("exec /proc/self/exe");
    _exit(1);
}

int main(int argc, char **argv) {
    char path[4096];
    ssize_t n = readlink(link_path, path, sizeof(path));
    if (n <= 0 || (size_t)n >= sizeof(path)) return 2;
    path[n] = 0;
    if (argc == 3) {
        const char *execfn = (const char *)getauxval(AT_EXECFN);
        if (!execfn || strcmp(execfn, link_path) || strcmp(argv[0], "worker")) return 3;
        if (strcmp(path, argv[2]) || !strcmp(path, link_path)) return 4;
        if (!strcmp(argv[1], "first")) restart("second", path);
        return strcmp(argv[1], "second") ? 5 : 0;
    }
    if (argc != 1) return 6;
    pid_t child = fork();
    if (child < 0) return 7;
    if (!child) restart("first", path);
    int status;
    if (waitpid(child, &status, 0) != child || !WIFEXITED(status)) return 8;
    if (WEXITSTATUS(status)) return WEXITSTATUS(status);
    puts("EXEC-SELF-PASS");
    return 0;
}
