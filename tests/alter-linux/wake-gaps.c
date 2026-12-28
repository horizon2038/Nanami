/* Observe one process's wake intervals while another runs a foreground
 * workload. The interval includes a child status check, a 3 ms sleep
 * and scheduling delays. It is independent of the workload's X connection. */
#define _POSIX_C_SOURCE 200809L
#include <errno.h>
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

static int compare(const void *left, const void *right) {
    uint64_t a = *(const uint64_t *)left, b = *(const uint64_t *)right;
    return (a > b) - (a < b);
}

static int measure(pid_t child, int *status) {
    const struct timespec period = { .tv_nsec = 3000000 };
    size_t count = 0, capacity = 0, slow = 0;
    uint64_t *samples = NULL, total = 0, long_intervals = 0;
    struct timespec last;
    if (clock_gettime(CLOCK_MONOTONIC, &last)) goto failed;
    for (;;) {
        if (count == capacity) {
            if (capacity > SIZE_MAX / sizeof(*samples) / 2) {
                errno = EOVERFLOW;
                break;
            }
            capacity = capacity ? capacity * 2 : 1024;
            uint64_t *grown = realloc(samples, capacity * sizeof(*samples));
            if (!grown) break;
            samples = grown;
        }
        struct timespec remaining = period, now;
        while (nanosleep(&remaining, &remaining)) {
            if (errno != EINTR) goto failed;
        }
        if (clock_gettime(CLOCK_MONOTONIC, &now)) break;
        int64_t delta = (int64_t)(now.tv_sec - last.tv_sec) * 1000000000
                      + now.tv_nsec - last.tv_nsec;
        if (delta < 0) {
            errno = ERANGE;
            break;
        }
        last = now;
        uint64_t ns = (uint64_t)delta;
        samples[count++] = ns;
        total += ns;
        if (ns > 50000000) {
            slow++;
            long_intervals += ns;
        }
        pid_t result = waitpid(child, status, WNOHANG);
        if (result < 0 && errno != EINTR) break;
        if (result != child) continue;
        qsort(samples, count, sizeof(*samples), compare);
        fprintf(stderr, "wake-gaps samples=%zu elapsed-ms=%.3f p50-us=%" PRIu64
                " p99-us=%" PRIu64 " max-us=%" PRIu64
                " over-50ms=%zu over-50ms-total-ms=%.3f\n",
                count, (double)total / 1e6, samples[(count - 1) / 2] / 1000,
                samples[count - 1 - count / 100] / 1000,
                samples[count - 1] / 1000, slow, (double)long_intervals / 1e6);
        free(samples);
        return 0;
    }
failed:
    perror("wake-gaps");
    free(samples);
    return -1;
}

int main(int argc, char **argv) {
    if (argc < 2) {
        fprintf(stderr, "usage: wake-gaps command [args...]\n");
        return 2;
    }
    pid_t child = fork();
    if (child < 0) {
        perror("fork");
        return 1;
    }
    if (!child) {
        execvp(argv[1], &argv[1]);
        perror(argv[1]);
        _exit(127);
    }
    int status;
    if (measure(child, &status)) {
        while (waitpid(child, NULL, 0) < 0 && errno == EINTR) {}
        return 1;
    }
    if (WIFSIGNALED(status)) return 128 + WTERMSIG(status);
    return WIFEXITED(status) ? WEXITSTATUS(status) : 1;
}
