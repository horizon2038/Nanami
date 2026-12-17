// Exercise vector copyout on the first access to a shared regular file page.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "shared-recvmsg line %d failed %s (errno %d)\n", __LINE__, #expr, errno); \
    return 1; \
} } while (0)

int main(void) {
    const long page = sysconf(_SC_PAGESIZE);
    CHECK(page > 0);
    char path[80];
    snprintf(path, sizeof(path), "/tmp/nanami-recvmsg-%ld", (long)getpid());
    int fd = open(path, O_CREAT | O_EXCL | O_RDWR, 0600);
    CHECK(fd >= 0);
    const size_t bytes = 129 * page;
    CHECK(ftruncate(fd, bytes) == 0);
    char *base = mmap(NULL, bytes, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    CHECK(base != MAP_FAILED);
    int sockets[2];
    CHECK(socketpair(AF_UNIX, SOCK_STREAM, 0, sockets) == 0);
    CHECK(write(sockets[0], "abcdef", 6) == 6);
    char *out = base + 103 * page;
    struct iovec vec[] = { {out, 2}, {out + 11, 4} };
    struct msghdr msg = { .msg_iov = vec, .msg_iovlen = 2 };
    CHECK(recvmsg(sockets[1], &msg, MSG_DONTWAIT) == 6);
    CHECK(!memcmp(out, "ab", 2) && out[2] == 0 && !memcmp(out + 11, "cdef", 4));
    char buffer[4];
    CHECK(pread(fd, buffer, 4, 103 * page + 11) == 4 && !memcmp(buffer, "cdef", 4));
    CHECK(recvmsg(sockets[1], &msg, MSG_DONTWAIT) == -1 && errno == EAGAIN);
    CHECK(close(sockets[0]) == 0 && close(sockets[1]) == 0);
    CHECK(munmap(base, bytes) == 0 && close(fd) == 0 && unlink(path) == 0);
    puts("SHARED-RECVMSG-PASS");
    return 0;
}
