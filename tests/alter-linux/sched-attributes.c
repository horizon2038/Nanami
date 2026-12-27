/* Linux sched_attr and getpriority must agree for the same guest task. */
#define _GNU_SOURCE
#include <errno.h>
#include <linux/sched.h>
#include <linux/sched/types.h>
#include <stdio.h>
#include <string.h>
#include <sys/resource.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(x) do { if (!(x)) { \
    fprintf(stderr, "%s:%d: %s (errno %d)\n", __FILE__, __LINE__, #x, errno); \
    return 1; \
} } while (0)

static long get_attr(int tid, struct sched_attr *attr, unsigned size)
{
    return syscall(SYS_sched_getattr, tid, attr, size, 0);
}

static long set_attr(struct sched_attr *attr)
{
    return syscall(SYS_sched_setattr, 0, attr, 0);
}

int main(void)
{
    struct {
        struct sched_attr attr;
        unsigned long guard;
    } record;
    struct sched_attr *a = &record.attr;
    errno = 0;
    int nice = getpriority(PRIO_PROCESS, 0);
    CHECK(!errno && nice >= 0 && nice < 19);
    memset(&record, 0xff, sizeof(record));
    CHECK(get_attr(0, a, SCHED_ATTR_SIZE_VER0) == 0);
    CHECK(a->size == SCHED_ATTR_SIZE_VER0 && a->sched_policy == 0);
    CHECK(a->sched_nice == nice && a->sched_priority == 0);
    CHECK(a->sched_util_min == ~0u && a->sched_util_max == ~0u);
    CHECK(get_attr(0, a, sizeof(record)) == 0);
    CHECK(a->size == sizeof(*a) && record.guard == ~0ul);
    CHECK(get_attr(0, a, 47) == -1 && errno == EINVAL);
    CHECK(get_attr(0, NULL, sizeof(*a)) == -1 && errno == EINVAL);
    CHECK(syscall(SYS_sched_getattr, 0, a, sizeof(*a), 1) == -1 && errno == EINVAL);
    CHECK(syscall(SYS_sched_setattr, 0, a, 1) == -1 && errno == EINVAL);
    CHECK(get_attr(-1, a, sizeof(*a)) == -1 && errno == EINVAL);
    a->size = sizeof(record);
    CHECK(set_attr(a) == -1 && errno == E2BIG && a->size == sizeof(*a));
    a->size = 4;
    CHECK(set_attr(a) == -1 && errno == E2BIG && a->size == sizeof(*a));

    memset(&record, 0, sizeof(record));
    a->sched_nice = nice;
    CHECK(set_attr(a) == 0);
    a->size = sizeof(record);
    a->sched_nice = nice + 1;
    CHECK(set_attr(a) == 0);
    CHECK(getpriority(PRIO_PROCESS, 0) == nice + 1);
    CHECK(get_attr((int)syscall(SYS_gettid), a, sizeof(*a)) == 0);
    CHECK(a->sched_nice == nice + 1);
    a->sched_nice = nice;
    CHECK(set_attr(a) == -1 && errno == EPERM);
    CHECK(getpriority(PRIO_PROCESS, 0) == nice + 1);

    a->sched_nice = nice + 1;
    a->sched_flags = SCHED_FLAG_RESET_ON_FORK;
    CHECK(set_attr(a) == 0);
    CHECK(get_attr(0, a, sizeof(*a)) == 0 && a->sched_flags == SCHED_FLAG_RESET_ON_FORK);
    int param = 0;
    CHECK(syscall(SYS_sched_setparam, 0, &param) == 0);
    CHECK(syscall(SYS_sched_getscheduler, 0) == SCHED_RESET_ON_FORK);
    CHECK(syscall(SYS_sched_setscheduler, 0, SCHED_NORMAL, &param) == -1 && errno == EPERM);
    a->sched_flags = 0;
    CHECK(set_attr(a) == -1 && errno == EPERM);
    pid_t child = fork();
    CHECK(child >= 0);
    if (child == 0) {
        CHECK(get_attr(0, a, sizeof(*a)) == 0 && a->sched_flags == 0);
        CHECK(a->sched_nice == nice + 1 && syscall(SYS_sched_getscheduler, 0) == SCHED_NORMAL);
        _exit(0);
    }
    int status;
    CHECK(waitpid(child, &status, 0) == child && WIFEXITED(status) && WEXITSTATUS(status) == 0);
    CHECK(syscall(SYS_sched_getscheduler, 0) == SCHED_RESET_ON_FORK);
    printf("sched-attributes PASS nice %d -> %d\n", nice, nice + 1);
    return 0;
}
