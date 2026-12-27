/* Verify that a synchronized filter is applied to two active peers. */
#define _GNU_SOURCE
#include <errno.h>
#include <linux/filter.h>
#include <linux/futex.h>
#include <linux/seccomp.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/prctl.h>
#include <sys/syscall.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr,"line %d: %s errno=%d\n", __LINE__, #expr, errno); exit(1); \
} } while (0)

enum { MARKER = 87871 };
static atomic_int ready, applied;
static int word;

static long operation(int identity) {
    if (identity) return syscall(SYS_getpgrp);
    return syscall(SYS_futex, &word, FUTEX_WAKE_PRIVATE, MARKER, NULL, NULL, 0);
}

static void *peer(void *arg) {
    int identity = *(int *)arg;
    for (int i = 0; i < 128; ++i) CHECK(operation(identity) >= 0);
    atomic_fetch_add(&ready, 1);
    while (!atomic_load(&applied)) { }
    CHECK(operation(identity) == -1 && errno == EACCES);
    return NULL;
}

int main(void) {
    alarm(20);
    CHECK(prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) == 0);
    int which[] = {0, 1};
    pthread_t threads[2];
    for (int i = 0; i < 2; ++i) CHECK(pthread_create(threads+i, NULL, peer, which+i) == 0);
    while (atomic_load(&ready) != 2) usleep(100);
    struct sock_filter instructions[] = {
        BPF_STMT(BPF_LD | BPF_W | BPF_ABS, offsetof(struct seccomp_data, nr)),
        BPF_JUMP(BPF_JMP | BPF_JEQ | BPF_K, SYS_getpgrp, 3, 0),
        BPF_JUMP(BPF_JMP | BPF_JEQ | BPF_K, SYS_futex, 0, 3),
        BPF_STMT(BPF_LD | BPF_W | BPF_ABS, offsetof(struct seccomp_data, args[2])),
        BPF_JUMP(BPF_JMP | BPF_JEQ | BPF_K, MARKER, 0, 1),
        BPF_STMT(BPF_RET | BPF_K, SECCOMP_RET_ERRNO | EACCES),
        BPF_STMT(BPF_RET | BPF_K, SECCOMP_RET_ALLOW),
    };
    struct sock_fprog program = { sizeof(instructions) / sizeof(instructions[0]), instructions };
    CHECK(syscall(SYS_seccomp, SECCOMP_SET_MODE_FILTER, SECCOMP_FILTER_FLAG_TSYNC, &program) == 0);
    atomic_store(&applied, 1);
    for (int i = 0; i < 2; ++i) CHECK(pthread_join(threads[i], NULL) == 0);
    CHECK(operation(0) == -1 && errno == EACCES);
    CHECK(operation(1) == -1 && errno == EACCES);
    CHECK(syscall(SYS_futex, &word, FUTEX_WAKE_PRIVATE, 1, NULL, NULL, 0) == 0);
    puts("RECEIVER-SYNC-PASS");
    return 0;
}
