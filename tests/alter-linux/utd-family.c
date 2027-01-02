/* Change a live child's group and parent without a syscall barrier in the child.
 * Poll only through the local calls, even after seeing the parent's store. */
#define _GNU_SOURCE
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/prctl.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>
#include "utd-wait.h"

enum { THREADS = 4 };
static struct control {
    atomic_int ready, regrouped, adopted, child, failed;
    atomic_int restored, session;
} *ctl;
static int workers;
static pid_t root, middle, child, original_group;

static void fail(int status) {
    atomic_store(&ctl->failed, status);
    _exit(status);
}

static void check(pid_t parent, pid_t group, int status) {
    if (syscall(SYS_getppid) != parent) fail(status);
    if (syscall(SYS_getpgrp) != group) fail(status+1);
    if (syscall(SYS_getpid) != child) fail(status+2);
}

/* With four workers a nonleader changes the job state. The other tasks
 * keep polling the old local route up to the corresponding publication. */
static void *worker(void *arg) {
    int changer = (intptr_t)arg == workers-1;
    for (int i = 0; i < 128; ++i) check(middle, original_group, 10);
    atomic_fetch_add(&ctl->ready, 1);
    while (!atomic_load(&ctl->regrouped) && !atomic_load(&ctl->failed))
        syscall(SYS_getpgrp);
    for (int i = 0; i < 128; ++i) check(middle, child, 20);
    atomic_fetch_add(&ctl->ready, 1);
    while (!atomic_load(&ctl->adopted) && !atomic_load(&ctl->failed))
        syscall(SYS_getppid);
    for (int i = 0; i < 128; ++i) check(root, child, 30);
    atomic_fetch_add(&ctl->ready, 1);
    if (changer) {
        while (atomic_load(&ctl->ready) != 3 * workers) syscall(SYS_getpgrp);
        if (setpgid(0, original_group)) fail(42);
        atomic_store(&ctl->restored, 1);
    }
    while (!atomic_load(&ctl->restored)) syscall(SYS_getpgrp);
    for (int i = 0; i < 128; ++i) check(root, original_group, 60);
    atomic_fetch_add(&ctl->ready, 1);
    if (changer) {
        while (atomic_load(&ctl->ready) != 4 * workers) syscall(SYS_getpgrp);
        if (setsid() != child) fail(43);
        atomic_store(&ctl->session, 1);
    }
    while (!atomic_load(&ctl->session)) syscall(SYS_getpgrp);
    for (int i = 0; i < 128; ++i) check(root, child, 70);
    if (getsid(0) != child || getpgid(0) != child) fail(44);
    return NULL;
}

static void run_child(void) {
    child = getpid();
    pthread_t threads[THREADS-1];
    for (int i = 0; i < workers-1; ++i)
        if (pthread_create(&threads[i], NULL, worker, (void *)(intptr_t)(i+1))) fail(40);
    worker(NULL);
    for (int i = 0; i < workers-1; ++i)
        if (pthread_join(threads[i], NULL)) fail(41);
    _exit(0);
}

static void wait_ready(int count) {
    /* Only the parent waits on the clock. Child workers keep polling
     * identity calls without a controller barrier. */
    int error = utd_wait_for(&ctl->ready, count, &ctl->failed);
    if (error == ECANCELED) _exit(50);
    if (error) fail(error == ETIMEDOUT ? 52 : 51);
}

static void run_middle(void) {
    middle = getpid();
    pid_t pid = fork();
    if (pid < 0) fail(53);
    if (!pid) run_child();
    atomic_store(&ctl->child, pid);
    wait_ready(workers);
    if (setpgid(pid, pid) || getpgid(pid) != pid) fail(54);
    atomic_store(&ctl->regrouped, 1);
    wait_ready(2 * workers);
    _exit(0);
}

int main(int argc, char **argv) {
    if (argc != 2 || (strcmp(argv[1], "1") && strcmp(argv[1], "4"))) return 1;
    workers = argv[1][0] - '0';
    root = getpid();
    original_group = getpgrp();
    if (prctl(PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0)) return 2;
    ctl = mmap(NULL, 4096, PROT_READ | PROT_WRITE, MAP_SHARED | MAP_ANONYMOUS, -1, 0);
    if (ctl == MAP_FAILED) return 3;
    pid_t pid = fork();
    if (pid < 0) return 4;
    if (!pid) run_middle();
    int status = -1, adopted_status = -1;
    if (waitpid(pid, &status, 0) != pid) return 5;
    atomic_store(&ctl->adopted, 1);
    int adopted = atomic_load(&ctl->child);
    if (adopted > 0 && waitpid(adopted, &adopted_status, 0) != adopted) return 6;
    int error = atomic_load(&ctl->failed);
    if (status || adopted_status || error) {
        printf("UTD-FAMILY-FAIL workers=%d middle=%d child=%d error=%d\n",
               workers, status, adopted_status, error);
        return 7;
    }
    printf("UTD-FAMILY-PASS workers=%d\n", workers);
    return 0;
}
