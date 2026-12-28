/* Run this in the Debian console. A desktop session consumes more task
 * slots than the shell. Keep every thread alive until creation completes. */
#define _GNU_SOURCE
#include <inttypes.h>
#include <pthread.h>
#include <sched.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#ifndef THREAD_COUNT
#define THREAD_COUNT 272
#endif
#ifndef THREAD_ROUNDS
#define THREAD_ROUNDS 2
#endif
_Static_assert(THREAD_ROUNDS > 0, "THREAD_ROUNDS must be positive");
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

// Start as a VM peer, then exec the same binary. The parent must see the
// peer's marker and the new image must have a fresh zero-initialized copy.
static _Atomic pid_t marker;
static int replace_peer(void *unused) {
    (void)unused;
    pid_t id = (pid_t)syscall(SYS_getpid);
    if (id <= 0 || id == group) return 31;
    for (int i = 0; i < 96; ++i)
        if (syscall(SYS_gettid) != id) return 32;
    atomic_store(&marker, id);
    char *args[] = {"thread-burst", "--replaced", NULL};
    char *env[] = {NULL};
    execve("/proc/self/exe", args, env);
    return 33;
}

static int check_peer(void) {
    _Alignas(16) static char stack[128 * 1024];
    atomic_store(&marker, 0);
    pid_t child = clone(replace_peer, stack + sizeof stack, CLONE_VM | SIGCHLD, NULL);
    if (child < 0) { perror("clone"); return 1; }
    int status;
    if (waitpid(child, &status, 0) != child) { perror("waitpid"); return 1; }
    if (!WIFEXITED(status) || WEXITSTATUS(status) != 42 || atomic_load(&marker) != child) {
        fprintf(stderr, "shared exec child=%d marker=%d status=%d\n", child, atomic_load(&marker), status);
        return 1;
    }
    return 0;
}

static uint64_t now_ns(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts)) { perror("clock_gettime"); exit(1); }
    return (uint64_t)ts.tv_sec * 1000000000 + (uint64_t)ts.tv_nsec;
}

static unsigned long free_kib(void) {
    FILE *f = fopen("/proc/meminfo", "r");
    if (!f) { perror("meminfo"); exit(1); }
    char line[160];
    unsigned long kib;
    while (fgets(line, sizeof line, f)) {
        if (sscanf(line, "MemFree: %lu kB", &kib) == 1) {
            fclose(f);
            return kib;
        }
    }
    fclose(f);
    fputs("missing MemFree\n", stderr);
    exit(1);
}

int main(int argc, char **argv) {
    if (argc == 2 && !strcmp(argv[1], "--replaced"))
        return atomic_load(&marker) == 0 ? 42 : 34;
    int each = argc == 2 && !strcmp(argv[1], "--exec-each");
    int measure = each || (argc == 2 && !strcmp(argv[1], "--measure"));
    int peer = argc == 2 && !strcmp(argv[1], "--shared-exec");
    if (argc > 1 && !measure && !peer) {
        fputs("usage: thread-burst [--measure | --shared-exec | --exec-each]\n", stderr);
        return 1;
    }
    pthread_attr_t attr;
    check(pthread_attr_init(&attr), "attr_init");
    check(pthread_attr_setstacksize(&attr, 256 * 1024), "setstacksize");
    group = getpid();
    for (int round = 0; round < THREAD_ROUNDS; round++) {
        pthread_t threads[COUNT];
        pid_t ids[COUNT] = {0};
        released = 0;
        unsigned long before = measure ? free_kib() : 0;
        uint64_t start = measure ? now_ns() : 0;
        for (int i = 0; i < COUNT; ++i) {
            int error = pthread_create(&threads[i], &attr, worker, &ids[i]);
            if (error) {
                fprintf(stderr, "round %d after %d threads, ", round, i);
                check(error, "pthread_create");
            }
            // Each worker stays alive, so the next peer must use a different
            // slot. At most one peer needs a private address space at a time.
            if (each && check_peer()) {
                fprintf(stderr, "round %d shared exec after %d threads\n", round, i + 1);
                return 7;
            }
        }
        uint64_t elapsed = measure ? now_ns() - start : 0;
        if (peer && check_peer()) return 7;
        // Exercise a private VM through the same second-level PCB path.
        pid_t child = fork();
        if (child == -1) { perror("fork"); return 5; }
        if (!child) {
            execl("/bin/true", "true", (char *)NULL);
            _exit(127);
        }
        int status;
        if (waitpid(child, &status, 0) != child || !WIFEXITED(status) || WEXITSTATUS(status)) return 6;
        unsigned long live = measure ? free_kib() : 0;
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
        if (measure) {
            printf("%s round=%d count=%d %s=%" PRIu64
                   " before-kib=%lu live-kib=%lu joined-kib=%lu\n",
                   each ? "THREAD-BURST-EXEC" : "THREAD-BURST", round, COUNT,
                   each ? "loop-ns" : "create-ns", elapsed, before, live, free_kib());
        }
    }
    check(pthread_attr_destroy(&attr), "attr_destroy");
    if (peer) puts("THREAD-BURST-SHARED-EXEC-PASS");
    if (each) puts("THREAD-BURST-EXEC-PASS");
    puts("THREAD-BURST-PASS");
    return 0;
}
