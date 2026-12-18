// Compare the libc path used by applications with the Linux syscall ABI.
// A process clock would charge both threads for the worker's busy loop.
#define _GNU_SOURCE
#include <errno.h>
#include <inttypes.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

static int64_t ns(struct timespec ts) {
    if (ts.tv_sec < 0 || ts.tv_nsec < 0 || ts.tv_nsec >= 1000000000) exit(2);
    return (int64_t)ts.tv_sec * 1000000000 + ts.tv_nsec;
}

static int64_t stamp(clockid_t id) {
    struct timespec ts;
    if (clock_gettime(id, &ts)) { perror("clock_gettime"); exit(3); }
    return ns(ts);
}

struct sample {
    int64_t busy_ns;
    int64_t elapsed_ns;
};

static void *worker(void *data) {
    struct sample *sample = data;
    int64_t begin = stamp(CLOCK_MONOTONIC);
    int64_t start = stamp(CLOCK_THREAD_CPUTIME_ID);
    do {
        for (unsigned i = 0; i < 4096; ++i) atomic_signal_fence(memory_order_seq_cst);
    } while (stamp(CLOCK_MONOTONIC) - begin < 200000000);
    sample->busy_ns = stamp(CLOCK_THREAD_CPUTIME_ID) - start;
    sample->elapsed_ns = stamp(CLOCK_MONOTONIC) - begin;
    return NULL;
}

int main(void) {
    alarm(15);
    struct timespec a, b, c;
    const clockid_t id = CLOCK_THREAD_CPUTIME_ID;
    int libc_error = clock_gettime(id, &a) ? errno : 0;
    int raw_error = syscall(SYS_clock_gettime, id, &b) ? errno : 0;
    int res_error = clock_getres(id, &c) ? errno : 0;
    printf("thread-clock id=%d libc_errno=%d syscall_errno=%d getres_errno=%d\n",
           (int)id, libc_error, raw_error, res_error);
    if (libc_error || raw_error || res_error) {
        if (raw_error == EINVAL && libc_error == EINVAL && res_error == EINVAL) return 77;
        return 4;
    }
    if (ns(a) > ns(b) || ns(b) > stamp(id) || ns(c) <= 0) return 5;
    printf("thread-clock resolution_ns=%" PRId64 "\n", ns(c));
    if (syscall(SYS_clock_getres, id, NULL) != 0) return 8;

    struct sample sample = {0};
    pthread_t thread;
    int64_t start = stamp(id);
    if (pthread_create(&thread, NULL, worker, &sample) || pthread_join(thread, NULL)) return 6;
    int64_t waiting_ns = stamp(id) - start;
    printf("worker_ns=%" PRId64 " joining_thread_ns=%" PRId64 " elapsed_ns=%" PRId64 "\n",
           sample.busy_ns, waiting_ns, sample.elapsed_ns);
    if (waiting_ns < 0 || sample.busy_ns <= waiting_ns) return 7;
    puts("THREAD-CLOCK-PASS");
    return 0;
}
