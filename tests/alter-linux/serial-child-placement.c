/* Run with the stock @fork-local 4 policy, four single-threaded x86 cores,
 * and the supervisor on CPU 0. Pass the absolute executable path as argv[0]. */
#define _GNU_SOURCE
#include <cpuid.h>
#include <pthread.h>
#include <spawn.h>
#include <stdio.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>

static unsigned core(void) {
    unsigned a, b, c, d;
    __cpuid(1, a, b, c, d);
    return b >> 24;
}

static int completed(pid_t child) {
    int status;
    return child > 0 && waitpid(child, &status, 0) == child &&
           WIFEXITED(status) && WEXITSTATUS(status) == 0;
}

static void *worker(void *arg) {
    *(unsigned *)arg = core();
    return NULL;
}

static int check_children(char *path) {
    if (core() != 0) return 1;
    pid_t child = vfork();
    if (!child) _exit(0);
    if (!completed(child) || core() != 0) return 2;

    char *args[] = {path, "exec", NULL};
    child = vfork();
    if (!child) {
        execve(path, args, environ);
        _exit(127);
    }
    if (!completed(child) || core() != 0) return 3;
    if (posix_spawn(&child, path, NULL, NULL, args, environ) ||
        !completed(child) || core() != 0) return 4;

    /* Only a concurrent VM peer should consume the parent's reservation. */
    unsigned peer = ~0u;
    pthread_t thread;
    if (pthread_create(&thread, NULL, worker, &peer) || pthread_join(thread, NULL)) return 5;
    if (peer == 0 || peer == ~0u || core() != 0) return 6;
    return 0;
}

int main(int argc, char **argv) {
    if (argc == 2 && !strcmp(argv[1], "exec")) return core() == 0 ? 0 : 7;
    pid_t child = fork();
    if (!child) _exit(check_children(argv[0]));
    int status;
    if (child < 0 || waitpid(child, &status, 0) != child || !WIFEXITED(status)) return 8;
    if (WEXITSTATUS(status)) return WEXITSTATUS(status);
    puts("SERIAL-CHILD-PLACEMENT-PASS");
    return 0;
}
