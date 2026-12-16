/* Same executable in isolated and UtD. Check changing syscall arguments,
 * handback before effects, and FD reuse. Time only complete successful runs. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <sched.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

static int64_t now(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts)) return -1;
    return (int64_t)ts.tv_sec * 1000000000 + ts.tv_nsec;
}

int main(void) {
    const int fd = open("/dev/null", O_RDWR | O_CLOEXEC);
    const int z = open("/dev/zero", O_RDWR);
    const long pid = syscall(SYS_getpid);
    const long brk0 = syscall(SYS_brk, 0);
    char bytes[64] = {0};
    if (fd < 0 || z < 0 || pid <= 0 || brk0 <= 0) return 1;

    int64_t times[5];
    for (int trial = 0; trial < 5; ++trial) {
        const int64_t start = now();
        for (int i = 0; i < 512; ++i) {
            long n = 1 + (i & 63);
            if (syscall(SYS_read, fd, bytes, n) != 0 ||
                syscall(SYS_write, fd, bytes, n) != n ||
                syscall(SYS_write, z, bytes, 65 - n) != 65 - n ||
                syscall(SYS_fcntl, fd, F_GETFD) != FD_CLOEXEC ||
                syscall(SYS_fcntl, z, F_GETFD) != 0 ||
                syscall(SYS_brk, 0) != brk0 ||
                syscall(SYS_sched_get_priority_max, SCHED_FIFO) != 99 ||
                syscall(SYS_sched_get_priority_min, SCHED_FIFO) != 1 ||
                syscall(SYS_getpid) != pid) return 2;
        }
        const int64_t end = now();
        if (start < 0 || end <= start) return 3;
        times[trial] = end - start;
    }

    /* Warm again without a getter, then force an output-buffer operation. */
    for (int i = 0; i < 40; ++i)
        if (read(fd, bytes, sizeof bytes) != 0) return 4;
    bytes[0] = 42;
    if (read(z, bytes, 1) != 1 || bytes[0] != 0) return 5;
    for (int i = 0; i < 40; ++i)
        if (write(fd, bytes, sizeof bytes) != sizeof bytes) return 6;
    if (fcntl(fd, F_SETFD, 0) || fcntl(fd, F_GETFD) != 0) return 7;
    int p[2];
    if (pipe(p)) return 8;
    for (int i = 0; i < 40; ++i)
        if (syscall(SYS_fcntl, fd, F_GETFD) != 0) return 9;
    if (dup2(p[1], fd) != fd || close(p[1])) return 10;
    for (int i = 0; i < 40; ++i)
        if (syscall(SYS_brk, 0) != brk0) return 11;
    if (write(fd, "x", 1) != 1 || close(fd) || read(p[0], bytes, sizeof bytes) != 1 ||
        bytes[0] != 'x' || read(p[0], bytes, 1) != 0) return 12;
    if (close(p[0]) || close(z)) return 13;
    if (syscall(SYS_read, fd, bytes, 1) != -1 || errno != EBADF) return 14;
    for (int i = 0; i < 5; ++i)
        printf("UTD-MIX trial=%d calls=4608 ns=%lld\n", i, (long long)times[i]);
    puts("UTD-MIX-PASS");
    return 0;
}
