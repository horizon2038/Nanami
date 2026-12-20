/* Compare isolated and UtD identity results while other VM users run.
 * Use the optional "window" case only on a dedicated Nanami test guest. */
#define _GNU_SOURCE
#include <pthread.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <unistd.h>

enum { THREADS = 4 };
static long pid, tid[THREADS], ids[4];
static pthread_barrier_t gate;
static atomic_int ready, done, received;
static int window;

static void on_signal(int sig) {
    if (sig == SIGUSR1) atomic_store(&received, 1);
}

static void rendezvous(void) {
    int status = pthread_barrier_wait(&gate);
    if (status && status != PTHREAD_BARRIER_SERIAL_THREAD) _exit(10);
}

static void check(unsigned id) {
    if (syscall(SYS_getpid) != pid || syscall(SYS_gettid) != tid[id]) _exit(11);
    if (syscall(SYS_getuid) != ids[0] || syscall(SYS_getgid) != ids[1] ||
        syscall(SYS_geteuid) != ids[2] || syscall(SYS_getegid) != ids[3]) _exit(12);
}

static void *worker(void *arg) {
    unsigned id = (uintptr_t)arg;
    tid[id] = syscall(SYS_gettid);
    rendezvous();
    if (tid[0] != pid || tid[id] <= 0) _exit(13);
    for (unsigned i = 0; i < id; ++i)
        if (tid[i] == tid[id]) _exit(14);
    for (unsigned round = 0; round < 4; ++round) {
        rendezvous();
        for (unsigned j = 0; j < 128; ++j) check(id);
        /* This call must hand back exactly once, without changing identity. */
        unsigned char byte = (unsigned char)(round * THREADS + id), out;
        int fds[2];
        if (pipe(fds) || write(fds[1], &byte, 1) != 1 || close(fds[1]) ||
            read(fds[0], &out, 1) != 1 || out != byte || read(fds[0], &out, 1)
            || close(fds[0])) _exit(15);
    }
    rendezvous();
    if (id != 0) {
        for (unsigned i = 0; i < 96; ++i) check(id);
        atomic_fetch_add(&ready, 1);
        while (!atomic_load(&done)) check(id);
    } else {
        while (atomic_load(&ready) != THREADS-1) check(id);
        if (syscall(SYS_tgkill, pid, tid[1], SIGUSR1)) _exit(16);
        for (int i = 0; i < 100000 && !atomic_load(&received); ++i) check(id);
        if (!atomic_load(&received)) _exit(17);
        /* A sibling can invalidate the whole temporary RX reservation.
         * Avoid MAP_FIXED on ordinary Linux or arbitrary guest layouts. */
        size_t bytes = window ? 192 * 4096 : 4096;
        void *hint = window ? (void *)(uintptr_t)0x7ffffe800000ULL : NULL;
        int flags = MAP_PRIVATE | MAP_ANONYMOUS | (window ? MAP_FIXED : 0);
        unsigned char *p = mmap(hint, bytes, PROT_NONE, flags, -1, 0);
        if (p == MAP_FAILED || (window && p != hint)) _exit(18);
        if (mprotect(p, 4096, PROT_READ | PROT_WRITE)) _exit(19);
        p[0] = 77;
        for (unsigned i = 0; i < 64; ++i) check(id);
        if (*(volatile unsigned char *)p != 77 || munmap(p, bytes)) _exit(20);
        atomic_store(&done, 1);
    }
    rendezvous();
    for (unsigned j = 0; j < 128; ++j) check(id);
    return NULL;
}

int main(int argc, char **argv) {
    window = argc == 2 && !strcmp(argv[1], "window");
    if (argc != 1 && !window) return 1;
    pid = syscall(SYS_getpid);
    ids[0] = syscall(SYS_getuid);
    ids[1] = syscall(SYS_getgid);
    ids[2] = syscall(SYS_geteuid);
    ids[3] = syscall(SYS_getegid);
    struct sigaction action = {.sa_handler = on_signal};
    sigemptyset(&action.sa_mask);
    if (sigaction(SIGUSR1, &action, NULL) || pthread_barrier_init(&gate, NULL, THREADS))
        return 2;
    pthread_t threads[THREADS];
    for (unsigned i = 1; i < THREADS; ++i)
        if (pthread_create(&threads[i], NULL, worker, (void *)(uintptr_t)i)) return 3;
    worker(NULL);
    for (unsigned i = 1; i < THREADS; ++i)
        if (pthread_join(threads[i], NULL)) return 4;
    if (pthread_barrier_destroy(&gate)) return 5;
    for (unsigned i = 0; i < 128; ++i) check(0);
    printf("UTD-SHARED-PASS window=%d pid=%ld tids=%ld,%ld,%ld,%ld\n",
           window, pid, tid[0], tid[1], tid[2], tid[3]);
    return 0;
}
