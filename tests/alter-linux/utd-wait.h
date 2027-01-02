#ifndef NANAMI_UTD_WAIT_H
#define NANAMI_UTD_WAIT_H

#include <errno.h>
#include <stdatomic.h>
#include <time.h>

/* Only use in the coordinating task. A loop of sched_yield calls can
 * itself activate the receiver being tested and has no fixed duration.
 * A zero target waits for any nonzero publication (e.g. a child PID). */
static int utd_wait_for(const atomic_int *flag, int target, const atomic_int *failed) {
    struct timespec now, deadline;
    const struct timespec tick = { .tv_nsec = 1000000 };
    if (clock_gettime(CLOCK_MONOTONIC, &deadline)) return errno;
    deadline.tv_sec += 5;
    for (;;) {
        if (failed && atomic_load(failed)) return ECANCELED;
        int value = atomic_load(flag);
        if (target ? value == target : value != 0) return 0;
        if (clock_gettime(CLOCK_MONOTONIC, &now)) return errno;
        if (now.tv_sec > deadline.tv_sec ||
            (now.tv_sec == deadline.tv_sec && now.tv_nsec >= deadline.tv_nsec)) return ETIMEDOUT;
        if (nanosleep(&tick, NULL) && errno != EINTR) return errno;
    }
}

#endif
