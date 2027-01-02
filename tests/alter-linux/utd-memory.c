/* Check the guest-visible ABI, including local installation, handback and VA reuse. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <signal.h>
#include <sys/eventfd.h>
#include <sys/resource.h>
#include <sys/socket.h>
#include <sys/utsname.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "utd-memory line %d (errno %d)\n", __LINE__, errno); \
    return 1; \
} } while (0)

static int64_t now(void) {
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t)) return -1;
    return (int64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

/* No typed dereferences of unaligned guest records. Exercise both pages
 * after the receiver has handed the task back to the controller. */
static int records(unsigned char *pages) {
    unsigned char *p = pages + 4093;
    struct utsname uts;
    memset(p - 1, 0xa5, sizeof uts + 2);
    CHECK(!syscall(SYS_uname, p));
    memcpy(&uts, p, sizeof uts);
    CHECK(uts.machine[0] && memchr(uts.machine, 0, sizeof uts.machine));
    CHECK(p[-1] == 0xa5 && p[sizeof uts] == 0xa5);

    struct timespec ts;
    CHECK(!syscall(SYS_clock_gettime, CLOCK_MONOTONIC, p));
    memcpy(&ts, p, sizeof ts);
    CHECK(ts.tv_sec >= 0 && ts.tv_nsec >= 0 && ts.tv_nsec < 1000000000);
    struct rlimit limits;
    CHECK(!syscall(SYS_prlimit64, 0, RLIMIT_NOFILE, NULL, p));
    memcpy(&limits, p, sizeof limits);
    CHECK(limits.rlim_cur && limits.rlim_cur <= limits.rlim_max);

    uint64_t old, mask;
    CHECK(!syscall(SYS_rt_sigprocmask, SIG_BLOCK, NULL, &old, sizeof old));
    mask = UINT64_C(1) << (SIGUSR1 - 1);
    memcpy(p, &mask, sizeof mask);
    CHECK(!syscall(SYS_rt_sigprocmask, SIG_BLOCK, p, p, sizeof mask));
    CHECK(!memcmp(p, &old, sizeof old));
    CHECK(!syscall(SYS_rt_sigprocmask, SIG_SETMASK, &old, p, sizeof mask));
    memcpy(&mask, p, sizeof mask);
    CHECK(mask & (UINT64_C(1) << (SIGUSR1 - 1)));

    int fd = eventfd(0, EFD_NONBLOCK);
    CHECK(fd >= 0);
    uint64_t counter = 37;
    memcpy(p, &counter, sizeof counter);
    CHECK(write(fd, p, sizeof counter) == sizeof counter);
    memset(p, 0, sizeof counter);
    CHECK(read(fd, p, sizeof counter) == sizeof counter);
    CHECK(!memcmp(p, &counter, sizeof counter));
    CHECK(write(fd, p, sizeof counter) == sizeof counter);
    CHECK(!mprotect(pages + 4096, 4096, PROT_READ));
    CHECK(read(fd, p, sizeof counter) == -1 && errno == EFAULT);
    CHECK(!mprotect(pages + 4096, 4096, PROT_READ | PROT_WRITE));
    CHECK(!close(fd));

    CHECK(!syscall(SYS_socketpair, AF_UNIX, SOCK_STREAM, 0, p));
    int pair[2];
    memcpy(pair, p, sizeof pair);
    int type = 0;
    socklen_t len = sizeof type;
    memcpy(p, &len, sizeof len);
    CHECK(!syscall(SYS_getsockopt, pair[0], SOL_SOCKET, SO_TYPE, &type, p));
    CHECK(type == SOCK_STREAM && !memcmp(p, &len, sizeof len));
    CHECK(!close(pair[0]) && !close(pair[1]));
    puts("GUEST-RECORDS-PASS");
    return 0;
}

/* Compare the controller and receiver on the same single writable page.
 * All comparisons are outside the timed loop. */
static int fixed_outputs(unsigned char *p) {
    struct utsname reference;
    uid_t user[3];
    gid_t group[3];
    unsigned char mask[128] = {0};
    CHECK(!syscall(SYS_uname, &reference));
    CHECK(!getresuid(&user[0], &user[1], &user[2]));
    CHECK(!getresgid(&group[0], &group[1], &group[2]));
    long size = syscall(SYS_sched_getaffinity, 0, sizeof mask, mask);
    CHECK(size > 0 && size <= (long)sizeof mask);
    CHECK(!syscall(SYS_sched_setaffinity, 0, sizeof mask, mask));
    unsigned char empty[sizeof mask] = {0};
    CHECK(syscall(SYS_sched_setaffinity, 0, sizeof empty, empty) == -1 && errno == EINVAL);
    CHECK(syscall(SYS_sched_setaffinity, 0, sizeof mask, NULL) == -1 && errno == EFAULT);
    CHECK(syscall(SYS_sched_setaffinity, 0, 0, mask) == -1 && errno == EINVAL);
    CHECK(syscall(SYS_sched_setaffinity, 0x7fffffff, sizeof mask, mask) == -1 && errno == ESRCH);
    memset(p, 0xa5, 1024);
    int64_t samples[5];
    for (int s = 0; s < 5; ++s) {
        int64_t start = now();
        for (int i = 0; i < 256; ++i) {
            CHECK(!syscall(SYS_uname, p + 1));
            CHECK(!syscall(SYS_getresuid, p + 401, p + 405, p + 409));
            CHECK(!syscall(SYS_getresgid, p + 421, p + 425, p + 429));
            CHECK(!syscall(SYS_sched_getparam, 0, p + 441));
            CHECK(syscall(SYS_sched_getaffinity, 0, sizeof mask, p + 448) == size);
        }
        samples[s] = now() - start;
        CHECK(!memcmp(p + 1, &reference, sizeof reference));
        CHECK(!memcmp(p + 401, user, sizeof user));
        CHECK(!memcmp(p + 421, group, sizeof group));
        CHECK(!memcmp(p + 441, &(int){0}, sizeof(int)));
        CHECK(!memcmp(p + 448, mask, (size_t)size));
        CHECK(p[0] == 0xa5 && p[400] == 0xa5 && p[420] == 0xa5 && p[440] == 0xa5 && p[576] == 0xa5);
    }
    for (int s = 0; s < 5; ++s) printf("FIXED-NS %lld\n", (long long)samples[s]);
    puts("FIXED-OUTPUT-PASS");
    return 0;
}

int main(void) {
    const int rw = PROT_READ | PROT_WRITE;
    const int anon = MAP_ANONYMOUS | MAP_PRIVATE;
    unsigned char *p = mmap(NULL, 8192, rw, anon, -1, 0);
    CHECK(p != MAP_FAILED);
    char *path = (char *)p + 4092;
    memcpy(path, "/dev/zero", sizeof "/dev/zero");
    int fd = syscall(SYS_openat, AT_FDCWD, path, O_RDONLY, 0);
    CHECK(fd >= 0);
    struct stat reference = {0};
    CHECK(!syscall(SYS_fstat, fd, &reference) && S_ISCHR(reference.st_mode));
    int64_t samples[5];
    for (int s = 0; s < 5; s++) {
        int64_t begin = now();
        for (int i = 0; i < 256; i++) {
            unsigned char *dest = p + 8 + 256 * (i % 14);
            size_t count = 8 * (1 + i % 24);
            memset(dest - 1, 0xa5, sizeof reference + 2);
            CHECK(!syscall(SYS_fstat, fd, dest));
            CHECK(!memcmp(dest, &reference, sizeof reference));
            CHECK(dest[-1] == 0xa5 && dest[sizeof reference] == 0xa5);
            memset(dest, 0xa5, count + 1);
            CHECK(read(fd, dest, count) == (ssize_t)count);
            CHECK(dest[-1] == 0xa5 && dest[count] == 0xa5);
            for (size_t j = 0; j < count; ++j) CHECK(dest[j] == 0);
        }
        samples[s] = now() - begin;
        CHECK(begin > 0 && samples[s] > 0);
    }
    CHECK(!syscall(SYS_fstat, fd, p + 4096 - 8));
    CHECK(!memcmp(p + 4096 - 8, &reference, sizeof reference));
    CHECK(read(fd, p + 3, 113) == 113);
    /* The second page is needed even when just one byte spills into it. */
    for (int i = 0; i < 256; ++i) {
        size_t offset = (i & 1) ? 1 : 4095;
        unsigned char *dest = p + offset;
        memset(dest - 1, 0xa5, 4098);
        CHECK(read(fd, dest, 4096) == 4096);
        CHECK(dest[-1] == 0xa5 && dest[4096] == 0xa5);
        for (int j = 0; j < 4096; ++j) CHECK(!dest[j]);
    }
    p[4096] = 0x5a;
    CHECK(!mprotect(p + 4096, 4096, PROT_READ));
    CHECK(read(fd, p + 4096, 1) == -1 && errno == EFAULT);
    CHECK(p[4096] == 0x5a);
    CHECK(!mprotect(p + 4096, 4096, rw));
    for (int i = 0; i < 32; i++) CHECK(!syscall(SYS_fstat, fd, p));
    CHECK(!mprotect(p, 4096, PROT_READ));
    CHECK(syscall(SYS_fstat, fd, p) == -1 && errno == EFAULT);
    CHECK(read(fd, p, 24) == -1 && errno == EFAULT);
    CHECK(!memcmp(p, &reference, sizeof reference));
    CHECK(mmap(p, 4096, rw, anon | MAP_FIXED, -1, 0) == p);
    for (int i = 0; i < 32; i++) CHECK(!syscall(SYS_fstat, fd, p));
    int pipes[2];
    CHECK(!pipe(pipes));
    CHECK(dup2(pipes[0], fd) == fd);
    CHECK(!syscall(SYS_fstat, fd, p) && S_ISFIFO(((struct stat *)p)->st_mode));
    CHECK(write(pipes[1], "changed!", 8) == 8 && read(fd, p, 8) == 8);
    CHECK(!memcmp(p, "changed!", 8));
    CHECK(!close(fd) && !close(pipes[0]) && !close(pipes[1]));
    CHECK(!records(p));
    CHECK(!fixed_outputs(p));
    CHECK(!munmap(p, 8192));
    for (int s = 0; s < 5; ++s) printf("MEMORY-NS %lld\n", (long long)samples[s]);
    puts("UTD-MEMORY-PASS");
    return 0;
}
