#define _GNU_SOURCE
#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/epoll.h>
#include <sys/eventfd.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <unistd.h>

enum { STEPS = 256, SIZE = 2 * 1024 * 1024 };
#define CHECK(x) do { if (!(x)) { fprintf(stderr, "epoll-pair flag=%u round=%d %s:%d errno=%d\n", flags, n, #x, __LINE__, errno); exit(1); } } while (0)

static void run(unsigned flags) {
    int n = -1, pair[2], ep = epoll_create1(EPOLL_CLOEXEC);
    int signal = eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC);
    CHECK(ep >= 0 && signal >= 0 && socketpair(AF_UNIX, SOCK_STREAM, 0, pair) == 0);
    int fd[2] = {pair[0], signal};
    char *area = mmap(NULL, SIZE, PROT_READ | PROT_WRITE, MAP_ANONYMOUS | MAP_PRIVATE, -1, 0);
    CHECK(area != MAP_FAILED);
    for (n = 0; n < STEPS; ++n) {
        uint64_t id = UINT64_C(0x2540ce3700000000) + n * 2;
        for (unsigned i = 0; i < 2; ++i) {
            struct epoll_event watch = { .events = EPOLLIN | flags, .data.u64 = id + i };
            CHECK(epoll_ctl(ep, n ? EPOLL_CTL_MOD : EPOLL_CTL_ADD, fd[i], &watch) == 0);
        }
        struct epoll_event *out = (void *)(area + 8192*n + 4096 - sizeof(*out));
        uint64_t value = n + 1, reply;
        CHECK(write(pair[1], &value, 8) == 8);
        CHECK(write(signal, &value, 8) == 8);
        int count = epoll_wait(ep, out, 2, 2000);
        CHECK(count == 2 && out[0].events == EPOLLIN && out[1].events == EPOLLIN);
        CHECK((out[0].data.u64 == id && out[1].data.u64 == id + 1)
              || (out[0].data.u64 == id + 1 && out[1].data.u64 == id));
        if (flags & EPOLLONESHOT) CHECK(epoll_wait(ep, out, 2, 0) == 0);
        for (int i = 0; i < 2; ++i) CHECK(read(fd[i], &reply, 8) == 8 && reply == value);
        CHECK(epoll_wait(ep, out, 2, 0) == 0);
    }
    CHECK(close(signal) == 0 && close(pair[1]) == 0 && close(pair[0]) == 0 && close(ep) == 0);
    CHECK(munmap(area, SIZE) == 0);
    printf("epoll-pair flags=%u received=%d\n", flags, STEPS*2);
    fflush(stdout);
}
int main(void) {
    alarm(60);
    run(0);
    run(EPOLLONESHOT);
    run(EPOLLET);
    puts("EPOLL-PAIR-PASS");
}
