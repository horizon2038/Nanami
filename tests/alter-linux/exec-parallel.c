/* Time a fixed number of dynamic re-execs on one or several processes.
 * Both the guest program and PT_INTERP should be warm after the first run. */
#define _GNU_SOURCE
#include <errno.h>
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/auxv.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

enum { EXECS = 64, PROCESSES = 4, SAMPLES = 5 };

static uint64_t now(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts)) {
        perror("clock_gettime");
        exit(1);
    }
    return (uint64_t)ts.tv_sec * 1000000000 + ts.tv_nsec;
}

static _Noreturn void restart(const char *path, int remaining) {
    char count[16];
    if (!remaining) _exit(0);
    snprintf(count, sizeof(count), "%d", remaining - 1);
    execl(path, path, "--remaining", count, (char *)NULL);
    perror("exec");
    _exit(2);
}

static int sample(const char *path, int workers, uint64_t *duration) {
    pid_t pids[PROCESSES];
    uint64_t start = now();
    int count = 0;
    for (; count < workers; count++) {
        pid_t pid = fork();
        if (pid < 0) { perror("fork"); break; }
        if (!pid) restart(path, EXECS / workers);
        pids[count] = pid;
    }
    int failed = count != workers;
    for (int i = 0; i < count; i++) {
        int status;
        pid_t rc;
        do rc = waitpid(pids[i], &status, 0); while (rc == -1 && errno == EINTR);
        if (rc != pids[i] || !WIFEXITED(status) || WEXITSTATUS(status)) failed = 1;
    }
    *duration = now() - start;
    return failed;
}

int main(int argc, char **argv) {
    if (argc == 3 && !strcmp(argv[1], "--remaining")) {
        char *end;
        long n = strtol(argv[2], &end, 10);
        if (*end || end == argv[2] || n < 0 || n >= EXECS) return 3;
        const char *path = (const char *)getauxval(AT_EXECFN);
        if (!path || path[0] != '/') return 3;
        restart(path, (int)n);
    }
    if (argc != 1) return 4;
    char file[4096];
    ssize_t len = readlink("/proc/self/exe", file, sizeof(file));
    if (len <= 0 || (size_t)len == sizeof(file) || file[0] != '/') return 4;
    file[len] = 0;
    for (int i = 0; i <= SAMPLES; i++) {
        for (int j = 0; j < 4; j++) {
            int which = (j + i) % 4;
            int workers = which & 1 ? PROCESSES : 1;
            const char *path = which & 2 ? "/proc/self/exe" : file;
            uint64_t duration;
            if (sample(path, workers, &duration)) return 5;
            if (i) printf("EXEC-PERF path=%s processes=%d execs=%d ns=%" PRIu64 "\n",
                          which & 2 ? "proc" : "file", workers, EXECS, duration);
        }
    }
    puts("EXEC-PERF-PASS");
    return 0;
}
