/* Interleave two threads' anonymous reservations. A first touch by the other
 * thread, including a kernel copyout, must invalidate a pending fast release. */
#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <sched.h>
#include <setjmp.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdio.h>
#include <sys/mman.h>
#include <unistd.h>

enum { PAGE = 4096, LARGE = 2 << 20, ROUNDS = 24 };
static atomic_int phase;
static int stream[2];
static unsigned char *first;
static sigjmp_buf recover;
static volatile sig_atomic_t checking;

static void missing(int signal_number, siginfo_t *info, void *unused) {
    (void)unused;
    if (!checking || signal_number != SIGSEGV || info->si_addr != first) _exit(10);
    siglongjmp(recover, 1);
}

static void check_absent(size_t size) {
    unsigned char vec[LARGE / PAGE];
    if (mincore(first, size, vec) != -1 || errno != ENOMEM) _exit(11);
    // Check the translation too. mincore can reject an absent VMA even
    // when the hardware still has access to its former resident page.
    if (!sigsetjmp(recover, 1)) {
        checking = 1;
        (void)*(volatile unsigned char *)first;
        _exit(12);
    }
    checking = 0;
}

static void await_phase(int value) {
    // Avoid an intervening syscall on the common two-CPU path.
    for (unsigned spin = 0; atomic_load(&phase) != value; ++spin)
        if ((spin & 0xfffff) == 0xfffff && sched_yield()) _exit(13);
}

static unsigned char *reserve(size_t size) {
    void *p = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (p == MAP_FAILED) _exit(14);
    return p;
}

static void *peer(void *unused) {
    (void)unused;
    for (int i = 0; i < ROUNDS; ++i) {
        await_phase(2 * i + 1);
        size_t size = i & 1 ? PAGE : LARGE;
        unsigned char *second = reserve(size);
        switch ((i / 2) % 3) {
            case 0: break;
            case 1:
                if (first[0] || first[size - 1]) _exit(15);
                first[0] = 0x77;
                first[size - 1] = 0x42;
                break;
            case 2:
                if (read(stream[0], first, 1) != 1 || first[0] != 0x63) _exit(16);
                break;
        }
        if (munmap(second, size)) _exit(17);
        atomic_store(&phase, 2 * i + 2);
    }
    return NULL;
}

int main(void) {
    struct sigaction action = { .sa_sigaction = missing, .sa_flags = SA_SIGINFO };
    sigemptyset(&action.sa_mask);
    if (sigaction(SIGSEGV, &action, NULL) || pipe(stream)) return 1;
    pthread_t worker;
    if (pthread_create(&worker, NULL, peer, NULL)) return 2;
    for (int i = 0; i < ROUNDS; ++i) {
        size_t size = i & 1 ? PAGE : LARGE;
        if ((i / 2) % 3 == 2 && write(stream[1], "c", 1) != 1) return 3;
        first = reserve(size);
        atomic_store(&phase, 2 * i + 1);
        await_phase(2 * i + 2);
        if (munmap(first, size)) return 4;
        check_absent(size);
    }
    if (pthread_join(worker, NULL) || close(stream[0]) || close(stream[1])) return 5;
    puts("ANONYMOUS-HANDOFF-PASS");
    return 0;
}
