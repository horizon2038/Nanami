/* Broadcast a generation to pthread workers and wait for one reply from each.
 * Use a fixed number of completed replies per sample across worker counts. */
#define _POSIX_C_SOURCE 200809L
#include <inttypes.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

enum { REPLIES = 512, MAX_WORKERS = 16, WARMUP = 2, TRIALS = 7 };
static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t ready = PTHREAD_COND_INITIALIZER;
static pthread_cond_t done = PTHREAD_COND_INITIALIZER;
static int generation, remaining, stop;

#define CHECK(call) do { int rc = (call); if (rc != 0) { \
    fprintf(stderr, "%s: %s\n", #call, strerror(rc)); exit(1); \
} } while (0)

static uint64_t now(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts)) { perror("clock_gettime"); exit(1); }
    return (uint64_t)ts.tv_sec * 1000000000 + ts.tv_nsec;
}

static void *worker(void *arg) {
    int *sequence = arg;
    CHECK(pthread_mutex_lock(&lock));
    for (;;) {
        while (*sequence == generation && !stop) CHECK(pthread_cond_wait(&ready, &lock));
        if (stop) break;
        if (++*sequence != generation || remaining <= 0) exit(2);
        if (--remaining == 0) CHECK(pthread_cond_signal(&done));
    }
    CHECK(pthread_mutex_unlock(&lock));
    return NULL;
}

static void run(int count) {
    int completed[MAX_WORKERS] = {0};
    pthread_t threads[MAX_WORKERS];
    uint64_t samples[TRIALS];
    generation = remaining = stop = 0;
    for (int i = 0; i < count; ++i)
        CHECK(pthread_create(&threads[i], NULL, worker, &completed[i]));
    CHECK(pthread_mutex_lock(&lock));
    for (int trial = -WARMUP; trial < TRIALS; ++trial) {
        uint64_t start = now();
        for (int r = 0; r < REPLIES / count; ++r) {
            ++generation;
            remaining = count;
            CHECK(pthread_cond_broadcast(&ready));
            while (remaining != 0) CHECK(pthread_cond_wait(&done, &lock));
        }
        if (trial >= 0) samples[trial] = now() - start;
    }
    stop = 1;
    CHECK(pthread_cond_broadcast(&ready));
    CHECK(pthread_mutex_unlock(&lock));
    for (int i = 0; i < count; ++i) {
        CHECK(pthread_join(threads[i], NULL));
        if (completed[i] != (TRIALS + WARMUP) * (REPLIES / count)) exit(3);
    }
    for (int trial = 0; trial < TRIALS; ++trial)
        printf("workers=%d rounds=%d replies=%d ns=%" PRIu64 "\n",
               count, REPLIES / count, REPLIES, samples[trial]);
}

int main(void) {
    alarm(60);
    for (int count = 1; count <= MAX_WORKERS; count *= 4) run(count);
    CHECK(pthread_cond_destroy(&done));
    CHECK(pthread_cond_destroy(&ready));
    CHECK(pthread_mutex_destroy(&lock));
    puts("COND-HANDOFF-PASS");
    return 0;
}
