/* Exercise static and generated file output, including a failed transfer
 * between short reads. A failed copy must not advance the descriptor. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

#define CHECK(c) do { if (!(c)) return __LINE__; } while (0)

int main(void) {
    const size_t page = sysconf(_SC_PAGESIZE);
    unsigned char *p = mmap(NULL, 3 * page, PROT_READ | PROT_WRITE,
                            MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    CHECK(p != MAP_FAILED);
    CHECK(mprotect(p + 2 * page, page, PROT_NONE) == 0);

    unsigned char expected[32], *dest = p + page - 7;
    int fd = open("/proc/mounts", O_RDONLY);
    CHECK(fd >= 0 && read(fd, expected, sizeof expected) == sizeof expected);
    CHECK(close(fd) == 0);
    fd = open("/proc/mounts", O_RDONLY);
    CHECK(fd >= 0);
    memset(dest - 1, 0xa5, sizeof expected + 2);
    CHECK(read(fd, dest, 15) == 15);
    CHECK(read(fd, p + 2 * page, 1) == -1 && errno == EFAULT);
    CHECK(read(fd, dest + 15, 1) == 1);
    CHECK(read(fd, dest + 16, 16) == 16);
    CHECK(!memcmp(dest, expected, sizeof expected));
    CHECK(dest[-1] == 0xa5 && dest[sizeof expected] == 0xa5);
    CHECK(close(fd) == 0);

    fd = open("/proc/cpuinfo", O_RDONLY);
    CHECK(fd >= 0);
    memset(dest, 0, sizeof expected);
    CHECK(read(fd, dest, sizeof expected) == sizeof expected);
    CHECK(dest[0] && dest[-1] == 0xa5 && dest[sizeof expected] == 0xa5);
    CHECK(close(fd) == 0);
    CHECK(munmap(p, 3 * page) == 0);
    puts("VIRTUAL-COPY-PASS");
    return 0;
}
