/* Warm read and write views on both sides of a hole. A partial-page
 * munmap must retire the whole last page, even on immediate VA reuse. */
#define _GNU_SOURCE
#include <errno.h>
#include <stdio.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <unistd.h>

#define CHECK(c) do { if (!(c)) return __LINE__; } while (0)

int main(void) {
    const size_t page = sysconf(_SC_PAGESIZE);
    const int flags = MAP_ANONYMOUS | MAP_PRIVATE;
    const int rw = PROT_READ | PROT_WRITE;
    unsigned char *p = mmap(NULL, 4 * page, rw, flags, -1, 0);
    int fd[2];
    CHECK(p != MAP_FAILED);
    CHECK(socketpair(AF_UNIX, SOCK_STREAM | SOCK_NONBLOCK, 0, fd) == 0);
    for (unsigned round = 1; round <= 32; ++round) {
        for (unsigned i = 0; i < 4; ++i) {
            unsigned char *q = p + i * page;
            *q = round + i;
            CHECK(write(fd[0], q, 1) == 1);
            CHECK(read(fd[1], q + 1, 1) == 1 && q[1] == round + i);
        }
        CHECK(munmap(p + page, page + 1) == 0);
        CHECK(write(fd[0], p + 2 * page, 1) == -1 && errno == EFAULT);
        CHECK(write(fd[0], p, 1) == 1);
        CHECK(read(fd[1], p + 3 * page, 1) == 1 && p[3 * page] == round);
        CHECK(mmap(p + page, 2 * page, rw, flags | MAP_FIXED, -1, 0) == p + page);
        for (unsigned i = 1; i <= 2; ++i) {
            unsigned char *q = p + i * page;
            CHECK(write(fd[0], q, 1) == 1);
            CHECK(read(fd[1], p + 3 * page, 1) == 1 && p[3 * page] == 0);
            CHECK(write(fd[0], p, 1) == 1);
            CHECK(read(fd[1], q + 1, 1) == 1 && q[1] == round);
        }
    }
    CHECK(munmap(p, 4 * page) == 0);
    close(fd[0]);
    close(fd[1]);
    puts("MUNMAP-VIEWS-PASS");
    return 0;
}
