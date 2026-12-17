/* Compare sequential and positioned reads on live and static virtual files. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/syscall.h>
#include <unistd.h>

#define CHECK(test) do { if (!(test)) { \
    fprintf(stderr, "virtual-pread line %d failed (errno %d)\n", __LINE__, errno); \
    return 1; \
} } while (0)

static int check_file(const char *path) {
    int fd = open(path, O_RDONLY | O_CLOEXEC);
    CHECK(fd >= 0);
    char initial[128], part[32];
    ssize_t size = pread(fd, initial, sizeof(initial), 0);
    CHECK(size >= 10);
    CHECK(read(fd, part, 3) == 3 && !memcmp(part, initial, 3));
    CHECK(pread(fd, part, 4, 6) == 4 && !memcmp(part, initial + 6, 4));
    CHECK(pread(fd, part, 0, 1) == 0);
    CHECK(pread(fd, part, 1, -1) == -1 && errno == EINVAL);
    CHECK(syscall(SYS_pread64, fd, (void *)1, 1L, 0L) == -1 && errno == EFAULT);
    CHECK(pwrite(fd, part, 1, 0) == -1 && errno == ESPIPE);
    CHECK(read(fd, part, 5) == 5 && !memcmp(part, initial + 3, 5));
    CHECK(close(fd) == 0);
    return 0;
}

int main(void) {
    CHECK(check_file("/proc/version") == 0);
    CHECK(check_file("/proc/self/status") == 0);
    CHECK(check_file("/proc/self/statm") == 0);
    char buf[256];
    int fd = open("/proc/self/statm", O_RDONLY);
    CHECK(fd >= 0);
    ssize_t n = pread(fd, buf, sizeof(buf), 0);
    CHECK(n > 1 && n < (ssize_t)sizeof(buf) && buf[n - 1] == '\n');
    CHECK(pread(fd, buf, sizeof(buf), n - 1) == 1 && buf[0] == '\n');
    CHECK(pread(fd, buf, 1, n) == 0);
    CHECK(close(fd) == 0);
    int ends[2];
    CHECK(pipe(ends) == 0);
    CHECK(pread(ends[0], buf, 1, 0) == -1 && errno == ESPIPE);
    CHECK(close(ends[0]) == 0 && close(ends[1]) == 0);
    puts("VIRTUAL-PREAD-PASS");
    return 0;
}
