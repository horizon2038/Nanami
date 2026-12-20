/* A CLONE_VM process is a separate group. Fork while the other group
 * is still issuing identity calls in the shared VM. */
#define _GNU_SOURCE
#include <sched.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

enum { STACK = 128 * 1024, ROUNDS = 4 };
static atomic_int ready, done, owner_warm;
static enum { RACING, OWNER_FIRST, PEER_FIRST } order;
static long original, parent, group;
static volatile unsigned char *page;

static int match(long pid, long ppid, long pgrp) {
    return syscall(SYS_getpid) == pid && syscall(SYS_gettid) == pid &&
           syscall(SYS_getppid) == ppid && syscall(SYS_getpgrp) == pgrp;
}

/* Keep the waiting task out of the identity path until the other task
 * has installed the first receiver in this VM. */
static int await_warmup(atomic_int *flag) {
    for (int i = 0; i < 100000 && !atomic_load(flag); ++i)
        if (sched_yield()) return 0;
    return atomic_load(flag) != 0;
}

static int peer(void *unused) {
    (void)unused;
    if (order == OWNER_FIRST && !await_warmup(&owner_warm)) return 45;
    long id = syscall(SYS_gettid);
    if (id <= 0 || id == original) return 41;
    /* Same VM, different parent and process group. The owner's receiver
     * must keep returning its own inherited job state across this change. */
    if (syscall(SYS_setpgid, 0, 0)) return 46;
    for (int i = 0; i < 96; ++i)
        if (!match(id, original, id)) return 42;
    page[0] = 73;
    atomic_store(&ready, (int)id);
    while (!atomic_load(&done))
        if (!match(id, original, id)) return 43;
    if (page[0] != 73) return 44;
    page[0] = 27;
    return 0;
}

static int one(void *stack) {
    atomic_store(&ready, 0);
    atomic_store(&done, 0);
    atomic_store(&owner_warm, 0);
    page[0] = 10;
    int sibling = clone(peer, (char *)stack + STACK, CLONE_VM | SIGCHLD, NULL);
    if (sibling <= 0 || sibling == original) return 31;
    if (order == OWNER_FIRST) {
        for (int i = 0; i < 96; ++i)
            if (!match(original, parent, group)) return 32;
        atomic_store(&owner_warm, 1);
    }
    if (order == PEER_FIRST && !await_warmup(&ready)) return 39;
    for (int i = 0; i < 1000000 && !atomic_load(&ready); ++i)
        if (!match(original, parent, group)) return 32;
    if (atomic_load(&ready) != sibling || page[0] != 73) return 33;
    for (int i = 0; i < 128; ++i)
        if (!match(original, parent, group)) return 34;
    pid_t child = fork();
    if (child < 0) return 35;
    if (!child) {
        long pid = syscall(SYS_getpid);
        if (pid <= 0 || pid == sibling || pid == original || page[0] != 73) _exit(51);
        for (int i = 0; i < 128; ++i)
            if (!match(pid, original, group)) _exit(52);
        page[0] = 92;
        _exit(page[0] == 92 ? 0 : 53);
    }
    int status = -1;
    if (waitpid(child, &status, 0) != child || status || page[0] != 73) return 36;
    atomic_store(&done, 1);
    if (waitpid(sibling, &status, 0) != sibling || status || page[0] != 27) return 37;
    for (int i = 0; i < 128; ++i)
        if (!match(original, parent, group)) return 38;
    return 0;
}

int main(int argc, char **argv) {
    if (argc == 2 && !strcmp(argv[1], "owner-first")) order = OWNER_FIRST;
    else if (argc == 2 && !strcmp(argv[1], "peer-first")) order = PEER_FIRST;
    else if (argc != 1) return 20;
    original = syscall(SYS_getpid);
    parent = syscall(SYS_getppid);
    group = syscall(SYS_getpgrp);
    void *stack = mmap(NULL, STACK, PROT_READ | PROT_WRITE,
                       MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    page = mmap(NULL, 4096, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (original <= 0 || stack == MAP_FAILED || page == MAP_FAILED) return 21;
    for (int i = 0; i < ROUNDS; ++i) {
        int result = one(stack);
        if (result) {
            atomic_store(&done, 1);
            return result;
        }
    }
    if (munmap(stack, STACK) || munmap((void *)page, 4096)) return 22;
    puts("UTD-CLONE-VM-PASS");
    return 0;
}
