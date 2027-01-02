/* Reuse one output page, force handback with explicit state changes, then
 * compare all records with the values observed on the controller path. */
#define _GNU_SOURCE
#include <errno.h>
#include <sched.h>
#include <signal.h>
#include <stdint.h>
#include <stdatomic.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/prctl.h>
#include <sys/resource.h>
#include <sys/syscall.h>
#include <sys/time.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "utd-settings line %d errno %d\n", __LINE__, errno); \
    return 1; \
} } while (0)

struct records {
    uint32_t cpu, node;
    unsigned long mask, robust, robust_size;
    struct rlimit fd, stack;
    char name[16];
    uint32_t attr[14];
};

static int64_t now(void) {
    struct timespec t;
    if (syscall(SYS_clock_gettime, CLOCK_MONOTONIC, &t)) return -1;
    return (int64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

static int check(struct records *p, long pid, long priority, long policy,
                 long privilege, unsigned long blocked, const char *name) {
    for (int i = 0; i < 512; i++) {
        long self = i % 2 ? pid : 0;
        memset(p, 0xa5, sizeof *p);
        CHECK(syscall(SYS_prctl, PR_GET_NAME, p->name) == 0);
        CHECK(syscall(SYS_getpriority, PRIO_PROCESS, self) == priority);
        CHECK(syscall(SYS_sched_getscheduler, self) == policy);
        CHECK(syscall(SYS_sched_getattr, self, p->attr, sizeof p->attr, 0) == 0);
        CHECK(syscall(SYS_rt_sigprocmask, SIG_BLOCK, NULL, &p->mask, 8) == 0);
        CHECK(syscall(SYS_get_robust_list, self, &p->robust, &p->robust_size) == 0);
        CHECK(syscall(SYS_getcpu, &p->cpu, &p->node, NULL) == 0);
        CHECK(syscall(SYS_prctl, PR_GET_NO_NEW_PRIVS, 0, 0, 0, 0) == privilege);
        CHECK(syscall(SYS_getrlimit, RLIMIT_STACK, &p->stack) == 0);
        CHECK(syscall(SYS_prlimit64, self, RLIMIT_NOFILE, NULL, &p->fd) == 0);
        CHECK(!strcmp(p->name, name));
        CHECK(p->mask == blocked && p->robust_size == 24 && p->node == 0 && p->cpu < 64);
        CHECK(p->attr[0] == 56 && p->attr[1] == 0);
        CHECK(p->attr[2] == (unsigned)(policy != 0) && (int)p->attr[4] == 20 - priority);
        CHECK(p->stack.rlim_cur && p->fd.rlim_cur && p->fd.rlim_cur <= p->fd.rlim_max);
    }
    return 0;
}

static int remote_changes(void) {
    _Atomic int *phase = mmap(NULL, 4096, PROT_READ|PROT_WRITE, MAP_SHARED|MAP_ANONYMOUS, -1, 0);
    CHECK(phase != MAP_FAILED);
    atomic_init(phase, 0);
    pid_t child = fork();
    CHECK(child >= 0);
    if (!child) {
        CHECK(syscall(SYS_getpriority, PRIO_PROCESS, 0) != 3);
        atomic_store(phase, 1);
        while (syscall(SYS_getpriority, PRIO_PROCESS, 0) != 3) syscall(SYS_sched_yield);
        CHECK(syscall(SYS_sched_getscheduler, 0) == 0);
        atomic_store(phase, 2);
        while (syscall(SYS_sched_getscheduler, 0) != SCHED_RESET_ON_FORK) syscall(SYS_sched_yield);
        _exit(0);
    }
    while (atomic_load(phase) != 1) sched_yield();
    usleep(5000);
    CHECK(!setpriority(PRIO_PROCESS, child, 17));
    while (atomic_load(phase) != 2) sched_yield();
    usleep(5000);
    struct sched_param normal = {0};
    CHECK(!sched_setscheduler(child, SCHED_OTHER | SCHED_RESET_ON_FORK, &normal));
    int status;
    CHECK(waitpid(child, &status, 0) == child && status == 0);
    CHECK(!munmap(phase, 4096));
    return 0;
}

static int signal_queries(void) {
    static _Alignas(4096) struct {
        unsigned long action[4];
        struct itimerval timer;
        stack_t stack;
    } record;
    static unsigned char alt[65536];
    unsigned long ignore[4] = {(unsigned long)SIG_IGN, SA_RESTART, 0, 1ul << (SIGTERM - 1)};
    unsigned long original[4], other[4];
    CHECK(!syscall(SYS_rt_sigaction, SIGUSR2, NULL, other, 8));
    CHECK(!syscall(SYS_rt_sigaction, SIGUSR1, ignore, original, 8));
    stack_t stack = {.ss_sp = alt, .ss_size = sizeof alt};
    struct itimerval armed = {.it_value.tv_sec = 30};
    struct itimerval off = {0};
    CHECK(!setitimer(ITIMER_REAL, &off, NULL));
    for (int r = 0; r < 5; ++r) {
        int64_t start = now();
        for (int i = 0; i < 1024; ++i) {
            memset(record.action, 0xa5, sizeof record.action);
            CHECK(!syscall(SYS_rt_sigaction, SIGUSR1, NULL, record.action, 8));
            CHECK(!memcmp(record.action, ignore, sizeof ignore));
        }
        for (int i = 0; i < 1024; ++i) {
            memset(&record.stack, 0xa5, sizeof record.stack);
            CHECK(!syscall(SYS_sigaltstack, NULL, &record.stack));
            CHECK(record.stack.ss_flags == SS_DISABLE && !record.stack.ss_sp && !record.stack.ss_size);
        }
        for (int i = 0; i < 1024; ++i) {
            memset(&record.timer, 0xa5, sizeof record.timer);
            CHECK(!syscall(SYS_getitimer, ITIMER_REAL, &record.timer));
            CHECK(!memcmp(&record.timer, &off, sizeof off));
        }
        printf("UTD-SIGNAL trial=%d calls=3072 ns=%lld\n", r, (long long)(now() - start));
    }
    CHECK(!syscall(SYS_rt_sigaction, SIGUSR2, NULL, record.action, 8));
    CHECK(!memcmp(record.action, other, sizeof other));
    CHECK(syscall(SYS_rt_sigaction, SIGUSR1, NULL, record.action, 7) < 0 && errno == EINVAL);
    CHECK(!syscall(SYS_rt_sigaction, SIGUSR1, original, record.action, 8));
    CHECK(!memcmp(record.action, ignore, sizeof ignore));
    CHECK(!syscall(SYS_rt_sigaction, SIGUSR1, NULL, record.action, 8));
    CHECK(!memcmp(record.action, original, sizeof original));
    CHECK(!sigaltstack(&stack, NULL));
    for (int i = 0; i < 64; ++i) {
        CHECK(!sigaltstack(NULL, &record.stack));
        CHECK(record.stack.ss_sp == alt && record.stack.ss_size == sizeof alt && !record.stack.ss_flags);
    }
    stack.ss_flags = SS_DISABLE;
    CHECK(!sigaltstack(&stack, NULL));
    CHECK(!setitimer(ITIMER_REAL, &armed, NULL));
    for (int i = 0; i < 64; ++i) {
        CHECK(!getitimer(ITIMER_REAL, &record.timer));
        CHECK(record.timer.it_value.tv_sec > 0);
    }
    CHECK(!setitimer(ITIMER_REAL, &off, NULL));
    return 0;
}

int main(void) {
    CHECK(!remote_changes());
    CHECK(!signal_queries());
    struct records *p = mmap(NULL, 8192, PROT_READ|PROT_WRITE, MAP_PRIVATE|MAP_ANONYMOUS, -1, 0);
    CHECK(p != MAP_FAILED);
    long pid = getpid();
    long priority = syscall(SYS_getpriority, PRIO_PROCESS, 0);
    long policy = syscall(SYS_sched_getscheduler, 0);
    long nnp = prctl(PR_GET_NO_NEW_PRIVS, 0, 0, 0, 0);
    unsigned long blocked;
    CHECK(!syscall(SYS_rt_sigprocmask, SIG_BLOCK, NULL, &blocked, 8));
    CHECK(!prctl(PR_SET_NAME, "warm"));
    for (int i = 0; i < 5; i++) {
        int64_t start = now();
        CHECK(!check(p, pid, priority, policy, nnp, blocked, "warm"));
        int64_t ns = now() - start;
        CHECK(start > 0 && ns > 0);
        printf("UTD-SETTINGS trial=%d calls=5120 ns=%lld\n", i, (long long)ns);
    }
    CHECK(syscall(SYS_sched_getattr, 0, p->attr, 56, 1) == -1 && errno == EINVAL);
    CHECK(syscall(SYS_prctl, PR_GET_NO_NEW_PRIVS, 0, 0, 0, 1) == -1 && errno == EINVAL);
    struct rlimit previous = p->fd;
    CHECK(previous.rlim_cur > 8);
    struct rlimit reduced = { previous.rlim_cur - 1, previous.rlim_max };
    CHECK(!syscall(SYS_prlimit64, 0, RLIMIT_NOFILE, &reduced, &p->fd));
    CHECK(!memcmp(&previous, &p->fd, sizeof previous));
    blocked |= 1ul << (SIGUSR1 - 1);
    CHECK(!syscall(SYS_rt_sigprocmask, SIG_SETMASK, &blocked, NULL, 8));
    CHECK(!prctl(PR_SET_NAME, "updated"));
    CHECK(!prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0));
    CHECK(!setpriority(PRIO_PROCESS, 0, 17));
    struct sched_param normal = {0};
    CHECK(!sched_setscheduler(0, SCHED_OTHER | SCHED_RESET_ON_FORK, &normal));
    CHECK(!check(p, pid, 3, SCHED_RESET_ON_FORK, 1, blocked, "updated"));
    CHECK(!memcmp(&p->fd, &reduced, sizeof reduced));
    CHECK(!munmap(p, 8192));
    puts("UTD-SETTINGS-PASS");
    return 0;
}
