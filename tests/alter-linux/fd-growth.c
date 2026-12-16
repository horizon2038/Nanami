/* Build with cc -pthread. Run in a fresh process with at least 65536 hard FDs. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/epoll.h>
#include <sys/eventfd.h>
#include <sys/resource.h>
#include <sys/socket.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "fd-growth line %d errno=%d\n", __LINE__, errno); exit(1); \
} } while (0)

enum { COUNT = 1100, HIGH = 65535 };
static pthread_barrier_t barrier;
static struct pollfd items[COUNT];
static int files[COUNT];

static void *wake_parent(void *unused) {
    (void)unused;
    struct rlimit limit;
    CHECK(getrlimit(RLIMIT_NOFILE, &limit) == 0 && limit.rlim_cur == 65536);
    pthread_barrier_wait(&barrier);
    usleep(100000);
    limit.rlim_cur = 2048;
    CHECK(setrlimit(RLIMIT_NOFILE, &limit) == 0);
    uint64_t one = 1;
    CHECK(write(HIGH, &one, sizeof(one)) == sizeof(one));
    return NULL;
}

int main(void) {
    struct rlimit limit;
    CHECK(getrlimit(RLIMIT_NOFILE, &limit) == 0 && limit.rlim_max >= 65536);
    limit.rlim_cur = 65536;
    CHECK(setrlimit(RLIMIT_NOFILE, &limit) == 0);
    for (int i = 0; i < COUNT; ++i) {
        files[i] = open("/etc/passwd", O_RDONLY | O_CLOEXEC);
        if (files[i] < 0) fprintf(stderr, "open stopped at %d\n", i);
        CHECK(files[i] >= 0);
        items[i].fd = -1;
    }
    char a, b;
    CHECK(read(files[0], &a, 1) == 1 && read(files[COUNT - 1], &b, 1) == 1 && a == b);
    CHECK(lseek(files[1], 0, SEEK_CUR) == 0);
    CHECK(files[COUNT - 1] >= 1024);
    puts("OPEN-1100-PASS");
    for (int i = 0; i < COUNT; ++i) CHECK(close(files[i]) == 0);

    for (int i = 0; i < COUNT; ++i) {
        files[i] = eventfd(0, EFD_NONBLOCK);
        CHECK(files[i] >= 0);
    }
    for (int i = 0; i < COUNT; ++i) CHECK(close(files[i]) == 0);
    for (int i = 0; i < COUNT; i += 2) {
        CHECK(socketpair(AF_UNIX, SOCK_STREAM, 0, &files[i]) == 0);
    }
    CHECK(write(files[COUNT - 1], &a, 1) == 1 && read(files[COUNT - 2], &b, 1) == 1 && a == b);
    for (int i = 0; i < COUNT; ++i) CHECK(close(files[i]) == 0);
    for (int i = 0; i < 80; i += 2) CHECK(pipe(&files[i]) == 0);
    for (int i = 0; i < 80; ++i) CHECK(close(files[i]) == 0);
    puts("FD-PROVIDERS-PASS");

    int notify = eventfd(0, EFD_NONBLOCK);
    CHECK(notify >= 0);
    int ep = epoll_create1(0);
    CHECK(ep >= 0);
    pthread_t peer;
    CHECK(pthread_barrier_init(&barrier, NULL, 2) == 0);
    CHECK(pthread_create(&peer, NULL, wake_parent, NULL) == 0);
    CHECK(dup2(notify, HIGH) == HIGH);
    struct epoll_event ev = { .events = EPOLLIN, .data.fd = HIGH };
    CHECK(epoll_ctl(ep, EPOLL_CTL_ADD, HIGH, &ev) == 0);
    items[COUNT - 1] = (struct pollfd){ .fd = HIGH, .events = POLLIN };
    pthread_barrier_wait(&barrier);
    CHECK(poll(items, COUNT, 5000) == 1 && items[COUNT - 1].revents == POLLIN);
    CHECK(pthread_join(peer, NULL) == 0);
    CHECK(pthread_barrier_destroy(&barrier) == 0);
    CHECK(getrlimit(RLIMIT_NOFILE, &limit) == 0 && limit.rlim_cur == 2048);
    CHECK(epoll_wait(ep, &ev, 1, 0) == 1 && ev.data.fd == HIGH);
    CHECK(dup2(notify, HIGH) == -1 && errno == EBADF);
    CHECK(close(HIGH) == 0 && close(ep) == 0 && close(notify) == 0);
    puts("FD-GROWTH-PASS");
    return 0;
}
