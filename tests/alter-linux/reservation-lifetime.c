/* Check immediate release, first access, partial release and VA reuse.
 * Build with gcc -O2 -static -no-pie -pthread. */
#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/mman.h>
#include <sys/utsname.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "reservation-lifetime line %d errno %d\n", __LINE__, errno); \
    return 1; \
} } while (0)

enum { PAGE = 4096, LARGE = 2 << 20 };
static unsigned char *reserve(size_t bytes) {
    return mmap(NULL, bytes, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
}

/* A stale frame can survive a logical unmap even when mincore says ENOMEM.
 * Reserve at the same address and check data at both ends as well. */
static int reuse(unsigned char *addr, size_t bytes) {
    unsigned char present;
    CHECK(mincore(addr, PAGE, &present) == -1 && errno == ENOMEM);
    CHECK(mmap(addr, bytes, PROT_READ | PROT_WRITE,
               MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED | MAP_NORESERVE, -1, 0) == addr);
    volatile unsigned char *p = addr;
    CHECK(!p[0] && !p[bytes - 1]);
    CHECK(!munmap(addr, bytes));
    return 0;
}

static int single_task(size_t bytes) {
    for (int i = 0; i < 32; ++i) {
        unsigned char *p = reserve(bytes);
        CHECK(p != MAP_FAILED && !munmap(p, bytes));
    }
    unsigned char *p = reserve(bytes);
    CHECK(p != MAP_FAILED);
    volatile unsigned char *v = p;
    v[0] = 42;
    v[bytes - 1] = 73;
    CHECK(!munmap(p, bytes) && !reuse(p, bytes));

    p = reserve(bytes);
    CHECK(p != MAP_FAILED);
    CHECK(!uname((struct utsname *)p) && p[0]);
    CHECK(!munmap(p, bytes) && !reuse(p, bytes));

    p = reserve(bytes);
    CHECK(p != MAP_FAILED);
    pid_t child = fork();
    CHECK(child >= 0);
    if (!child) {
        p[0] = 99;
        _exit(munmap(p, bytes) ? 1 : 0);
    }
    int status;
    CHECK(waitpid(child, &status, 0) == child && status == 0);
    CHECK(!p[0] && !munmap(p, bytes));
    return 0;
}

static pthread_barrier_t gate;
static unsigned char *shared;
static void *write_peer(void *unused) {
    (void)unused;
    pthread_barrier_wait(&gate);
    shared[0] = 7;
    shared[LARGE - 1] = 8;
    pthread_barrier_wait(&gate);
    return NULL;
}

int main(void) {
    CHECK(!single_task(PAGE) && !single_task(LARGE));
    unsigned char *p = reserve(LARGE);
    CHECK(p != MAP_FAILED);
    CHECK(!munmap(p + PAGE, LARGE - 2 * PAGE));
    p[0] = 1;
    p[LARGE - 1] = 2;
    CHECK(p[0] == 1 && p[LARGE - 1] == 2);
    CHECK(!munmap(p, LARGE) && !reuse(p, LARGE));

    pthread_t peer;
    CHECK(!pthread_barrier_init(&gate, NULL, 2));
    CHECK(!pthread_create(&peer, NULL, write_peer, NULL));
    shared = reserve(LARGE);
    CHECK(shared != MAP_FAILED);
    pthread_barrier_wait(&gate);
    pthread_barrier_wait(&gate);
    CHECK(shared[0] == 7 && shared[LARGE - 1] == 8);
    CHECK(!munmap(shared, LARGE) && !reuse(shared, LARGE));
    CHECK(!pthread_join(peer, NULL));
    CHECK(!pthread_barrier_destroy(&gate));
    puts("RESERVATION-LIFETIME-PASS");
    return 0;
}
