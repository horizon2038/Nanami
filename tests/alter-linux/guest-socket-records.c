// Linux LP64 socket and terminal records, including page-boundary transfers.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <termios.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "guest-socket-records line %d failed %s (errno %d)\n", __LINE__, #expr, errno); \
    return 1; \
} } while (0)

int main(void) {
    size_t page = sysconf(_SC_PAGESIZE);
    unsigned char *area = mmap(NULL, 2 * page, PROT_READ | PROT_WRITE,
                               MAP_ANONYMOUS | MAP_PRIVATE, -1, 0);
    CHECK(area != MAP_FAILED);
    CHECK(mprotect(area + page, page, PROT_NONE) == 0);
    // Use an odd-sized abstract name with an embedded zero at the end of
    // readable memory. Only the supplied prefix is part of the address.
    unsigned char name[] = { AF_UNIX, 0, 0, 'n', 'a', 0, 'm', 0, 0, 0, 0 };
    uint32_t pid = getpid();
    memcpy(name + 7, &pid, sizeof(pid));
    unsigned char *edge = area + page - sizeof(name);
    memcpy(edge, name, sizeof(name));
    int fd = socket(AF_UNIX, SOCK_DGRAM, 0);
    CHECK(fd >= 0 && bind(fd, (struct sockaddr *)edge, sizeof(name)) == 0);
    socklen_t len = 1;
    CHECK(getsockname(fd, (struct sockaddr *)(area + page - 1), &len) == 0);
    CHECK(len == sizeof(name) && area[page - 1] == AF_UNIX);
    len = 0;
    CHECK(getsockname(fd, (struct sockaddr *)(area + page), &len) == 0);
    CHECK(len == sizeof(name));
    len = sizeof(name);
    CHECK(getsockname(fd, (struct sockaddr *)(edge + 1), &len) == -1 && errno == EFAULT);

    int file = memfd_create("socket-output", MFD_CLOEXEC);
    CHECK(file >= 0 && ftruncate(file, 2 * page) == 0);
    unsigned char *shared = mmap(NULL, 2 * page, PROT_READ | PROT_WRITE, MAP_SHARED, file, 0);
    CHECK(shared != MAP_FAILED);
    // Do not touch the payload pages before the syscall.
    unsigned char *out = shared + page - 3;
    len = sizeof(name);
    CHECK(getsockname(fd, (struct sockaddr *)out, &len) == 0);
    CHECK(len == sizeof(name) && !memcmp(out, name, sizeof(name)));
    CHECK(munmap(shared, 2 * page) == 0 && close(file) == 0);
    CHECK(close(fd) == 0);

    int master = open("/dev/ptmx", O_RDWR | O_NOCTTY);
    CHECK(master >= 0);
    struct winsize size = { 31, 77, 101, 202 };
    unsigned char *ws = area + page - sizeof(size);
    memcpy(ws, &size, sizeof(size));
    CHECK(ioctl(master, TIOCSWINSZ, ws) == 0);
    memset(ws, 0, sizeof(size));
    CHECK(ioctl(master, TIOCGWINSZ, ws) == 0 && !memcmp(ws, &size, sizeof(size)));
    CHECK(ioctl(master, TIOCSWINSZ, ws + 1) == -1 && errno == EFAULT);
    struct winsize actual;
    CHECK(ioctl(master, TIOCGWINSZ, &actual) == 0 && !memcmp(&actual, &size, sizeof(size)));
    CHECK(close(master) == 0 && munmap(area, 2 * page) == 0);
    puts("GUEST-SOCKET-RECORDS-PASS");
    return 0;
}
