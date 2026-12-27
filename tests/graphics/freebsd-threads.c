/* Exercise the libthr ABI used by Mesa's work queues, independently of a GPU. */
#include <sys/types.h>
#include <sys/mman.h>
#include <sys/thr.h>
#include <sys/umtx.h>
#include <errno.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
#include <unistd.h>

enum { WORKERS = 3, ITERATIONS = 128 };
static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t ready = PTHREAD_COND_INITIALIZER;
static pthread_cond_t work = PTHREAD_COND_INITIALIZER;
static _Thread_local long local = -1;
static long ids[WORKERS];
static int started, run, total;
static struct umutex latch;
static struct ucond condition = { .c_clockid = CLOCK_MONOTONIC };

static void check(int ok, const char *name)
{
    if (!ok) {
        fprintf(stderr, "FreeBSD libthr failed %s errno=%d\n", name, errno);
        exit(1);
    }
}

/* Exercise the kernel queue too. libthr can use a private wait-word
 * path for an ordinary pthread_cond_t, depending on scheduling policy. */
static void *signal_condition(void *arg)
{
    while (__atomic_load_n(&latch.m_owner, __ATOMIC_ACQUIRE) & ~UMUTEX_CONTESTED)
        check(!_umtx_op(&latch, UMTX_OP_MUTEX_WAIT, 0, NULL, NULL), "mutex wait");
    check(condition.c_has_waiters, "registered before unlock");
    check(!_umtx_op(&condition, (uintptr_t)arg, 0, NULL, NULL), "signal condition");
    return NULL;
}

static void check_condition_queue(long tid)
{
    struct timespec delay = { .tv_nsec = 2000000 };
    const unsigned long options = CVWAIT_CLOCKID;
    latch.m_owner = tid;
    int err = _umtx_op(&condition, UMTX_OP_CV_WAIT, options, &latch, &delay);
    check(err == -1 && errno == ETIMEDOUT, "condition timeout");
    check(!latch.m_owner && !condition.c_has_waiters, "timeout cleanup");
    err = _umtx_op(&condition, UMTX_OP_CV_WAIT, options, &latch, &delay);
    check(err == -1 && errno == EPERM && !condition.c_has_waiters, "unowned mutex");
    const uintptr_t ops[] = { UMTX_OP_CV_SIGNAL, UMTX_OP_CV_BROADCAST };
    for (size_t i = 0; i < sizeof(ops) / sizeof(ops[0]); ++i) {
        pthread_t other;
        latch.m_owner = tid;
        check(!pthread_create(&other, NULL, signal_condition, (void *)ops[i]), "signaler");
        check(!_umtx_op(&condition, UMTX_OP_CV_WAIT, options, &latch, NULL), "condition wait");
        check(!pthread_join(other, NULL), "signaler join");
        check(!latch.m_owner && !condition.c_has_waiters, "signal cleanup");
    }
    void *list[129] = {0};
    check(!_umtx_op(list, UMTX_OP_NWAKE_PRIVATE, 129, NULL, NULL), "deferred wake");
    check(!_umtx_op(NULL, UMTX_OP_NWAKE_PRIVATE, -1, NULL, NULL), "negative count");
}

static void check_timers_and_memory(void)
{
    struct timespec delay = { .tv_nsec = 2000000 }, start, end, res;
    check(!clock_getres(CLOCK_MONOTONIC, &res), "clock resolution");
    check(!clock_gettime(CLOCK_MONOTONIC, &start), "clock start");
    check(!nanosleep(&delay, NULL), "nanosleep");
    check(!clock_nanosleep(CLOCK_MONOTONIC, 0, &delay, NULL), "clock_nanosleep");
    check(!clock_gettime(CLOCK_MONOTONIC, &end), "clock end");
    check((end.tv_sec - start.tv_sec) * 1000000000L + end.tv_nsec - start.tv_nsec >=
          2 * delay.tv_nsec, "elapsed sleep");
    size_t length = getpagesize();
    volatile unsigned char *p = mmap(NULL, length, PROT_READ | PROT_WRITE,
                                     MAP_ANON | MAP_PRIVATE, -1, 0);
    check(p != MAP_FAILED, "mmap");
    *p = 42;
    check(!madvise((void *)p, length, MADV_DONTNEED) && *p == 42, "retain contents");
    check(!madvise((void *)p, length, MADV_FREE), "free hint");
    check(!munmap((void *)p, length), "munmap");
}

static void *worker(void *arg)
{
    uintptr_t index = (uintptr_t)arg;
    check(local == -1, "initial TLS");
    check(!thr_self(&local) && local > 1, "thr_self");
    check(!pthread_mutex_lock(&lock), "enter");
    ids[index] = local;
    started++;
    check(!pthread_cond_signal(&ready), "ready");
    while (!run)
        check(!pthread_cond_wait(&work, &lock), "wait");
    check(!pthread_mutex_unlock(&lock), "leave");
    for (int i = 0; i < ITERATIONS; ++i) {
        check(!pthread_mutex_lock(&lock), "lock");
        total++;
        check(!pthread_mutex_unlock(&lock), "unlock");
    }
    check(local == ids[index], "thread TLS");
    return (void *)(index + 1);
}

int main(void)
{
    pthread_t threads[WORKERS];
    uint32_t value = 1;
    struct timespec delay = { .tv_nsec = 2000000 };
    check(!_umtx_op(&value, UMTX_OP_WAIT_UINT_PRIVATE, 2, NULL, &delay), "compare");
    int status = _umtx_op(&value, UMTX_OP_WAIT_UINT_PRIVATE, 1, NULL, &delay);
    check(status == -1 && errno == ETIMEDOUT, "timed wait");
    check(!thr_self(&local), "main tid");
    check_timers_and_memory();
    check_condition_queue(local);
    long main_id = local;
    for (uintptr_t i = 0; i < WORKERS; ++i) {
        int result = pthread_create(&threads[i], NULL, worker, (void *)i);
        if (result) fprintf(stderr, "pthread_create returned %d\n", result);
        check(!result, "create");
    }
    check(!pthread_mutex_lock(&lock), "main lock");
    while (started != WORKERS)
        check(!pthread_cond_wait(&ready, &lock), "main wait");
    run = 1;
    check(!pthread_cond_broadcast(&work), "broadcast");
    check(!pthread_mutex_unlock(&lock), "main unlock");
    for (uintptr_t i = 0; i < WORKERS; ++i) {
        void *out;
        check(!pthread_join(threads[i], &out) && (uintptr_t)out == i + 1, "join");
        check(ids[i] != main_id, "unique worker");
        for (uintptr_t j = 0; j < i; ++j)
            check(ids[j] != ids[i], "distinct tids");
    }
    check(main_id == local && total == WORKERS * ITERATIONS, "mutex/TLS");
    check(!pthread_cond_destroy(&ready) && !pthread_cond_destroy(&work), "destroy");
    check(!pthread_mutex_destroy(&lock), "mutex destroy");
    printf("PASS FreeBSD libthr workers=%d total=%d\n", WORKERS, total);
    return 0;
}
