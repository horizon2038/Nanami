/* Run this in the Debian console. A desktop session consumes more task
 * slots than the shell. Keep every thread alive until creation completes. */
#define _GNU_SOURCE
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

#ifndef THREAD_COUNT
#define THREAD_COUNT 272
#endif
enum { COUNT = THREAD_COUNT };
static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t cond = PTHREAD_COND_INITIALIZER;
static int released;
static pid_t group;

static void check(int error, const char *what) {
    if (error) {
        fprintf(stderr, "%s failed (%s)\n", what, strerror(error));
        exit(1);
    }
}

static void *worker(void *out) {
    *(pid_t *)out = (pid_t)syscall(SYS_gettid);
    check(pthread_mutex_lock(&lock), "lock");
    while (!released) check(pthread_cond_wait(&cond, &lock), "wait");
    check(pthread_mutex_unlock(&lock), "unlock");
    if (getpid() != group || *(pid_t *)out != syscall(SYS_gettid)) exit(2);
    return out;
}

int main(void) {
    pthread_attr_t attr;
    check(pthread_attr_init(&attr), "attr_init");
    check(pthread_attr_setstacksize(&attr, 256 * 1024), "setstacksize");
    group = getpid();
    for (int round = 0; round < 2; round++) {
        pthread_t threads[COUNT];
        pid_t ids[COUNT] = {0};
        released = 0;
        for (int i = 0; i < COUNT; ++i) {
            int error = pthread_create(&threads[i], &attr, worker, &ids[i]);
            if (error) {
                fprintf(stderr, "round %d after %d threads, ", round, i);
                check(error, "pthread_create");
            }
        }
        // Exercise a private VM through the same second-level PCB path.
        pid_t child = fork();
        if (child == -1) { perror("fork"); return 5; }
        if (!child) {
            execl("/bin/true", "true", (char *)NULL);
            _exit(127);
        }
        int status;
        if (waitpid(child, &status, 0) != child || !WIFEXITED(status) || WEXITSTATUS(status)) return 6;
        check(pthread_mutex_lock(&lock), "lock");
        released = 1;
        check(pthread_cond_broadcast(&cond), "broadcast");
        check(pthread_mutex_unlock(&lock), "unlock");
        for (int i = 0; i < COUNT; ++i) {
            void *out;
            check(pthread_join(threads[i], &out), "join");
            if (out != &ids[i] || ids[i] <= 0 || ids[i] == group) return 3;
            for (int j = 0; j < i; ++j) if (ids[j] == ids[i]) return 4;
        }
    }
    check(pthread_attr_destroy(&attr), "attr_destroy");
    puts("THREAD-BURST-PASS");
    return 0;
}
