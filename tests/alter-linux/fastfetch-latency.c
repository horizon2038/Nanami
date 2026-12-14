/* Run from a guest terminal, with a fresh directory for each trial.
 * Time the unmodified Debian command from fork until waitpid. The JSON
 * module profile is a separate invocation, outside the normal samples. */
#define _POSIX_C_SOURCE 200809L
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
#ifdef NANAMI_LATENCY_SCOPE
#include "latency-scope.h"
#endif

static long long now_ns(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) return -1;
    return (long long)ts.tv_sec * 1000000000LL + ts.tv_nsec;
}

static int create(const char *name) {
    return open(name, O_WRONLY | O_CREAT | O_EXCL | O_CLOEXEC, 0600);
}

static int launch(int log_fd, int trial, const char *output, int diagnostic) {
    int fd = -1;
    if (output != NULL) {
        fd = create(output);
        if (fd < 0) return 1;
    }
#ifdef NANAMI_LATENCY_SCOPE
    if (trial == 1 && !latency_scope_start()) return 1;
#endif
    long long begin = now_ns();
    if (begin < 0) return 1;
    pid_t child = fork();
    if (child == 0) {
        if (fd >= 0 && dup2(fd, STDOUT_FILENO) < 0) _exit(126);
        if (diagnostic) {
            execl("/usr/bin/fastfetch", "fastfetch", "--stat", "--format", "json", (char *)0);
        } else {
            execl("/usr/bin/fastfetch", "fastfetch", (char *)0);
        }
        _exit(127);
    }
    if (child < 0) return 1;
    int status;
    pid_t result;
    do {
        result = waitpid(child, &status, 0);
    } while (result < 0 && errno == EINTR);
    long long end = now_ns();
#ifdef NANAMI_LATENCY_SCOPE
    if (trial == 1) {
        unsigned long epoch = latency_scope_stop();
        if (!epoch || dprintf(log_fd, "FF-SCOPE epoch=%lu\n", epoch) < 0) return 1;
    }
#endif
    if (result != child || end < begin) return 1;
    if (dprintf(log_fd, "trial=%d target=%s elapsed_ns=%lld status=%d\n",
                trial, output ? output : "tty", end - begin, status) < 0) return 1;
    if (fd >= 0) {
        struct stat st;
        if (fstat(fd, &st) != 0 || !st.st_size || fsync(fd) || close(fd)) return 1;
    }
    return !WIFEXITED(status) || WEXITSTATUS(status) != 0;
}

int main(int argc, char **argv) {
    if (argc != 2 || !isatty(STDOUT_FILENO)) {
        fprintf(stderr, "Run fastfetch-latency NEW-RESULT-DIR in a terminal.\n");
        return 2;
    }
    if (mkdir(argv[1], 0700) != 0 || chdir(argv[1]) != 0) return 3;
    int log_fd = create("ff.log");
    if (log_fd < 0) return 4;
    for (int i = 0; i < 6; ++i) {
        if (launch(log_fd, i, NULL, 0)) return 5;
    }
    if (launch(log_fd, 6, "redirect", 0) || launch(log_fd, 7, "json", 1)) return 6;
    if (dprintf(log_fd, "FF-PASS\n") < 0 || fsync(log_fd) || close(log_fd)) return 7;
    return 0;
}
