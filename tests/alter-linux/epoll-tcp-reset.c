// Run with the loopback listener in tests/network/tcp-reset.py.
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/epoll.h>
#include <sys/socket.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "epoll-tcp-reset line %d failed %s errno=%d\n", __LINE__, #expr, errno); \
    exit(1); \
} } while (0)

static int pending(int fd)
{
    int code = -1;
    socklen_t len = sizeof code;
    CHECK(getsockopt(fd, SOL_SOCKET, SO_ERROR, &code, &len) == 0);
    CHECK(len == sizeof code);
    return code;
}

static void test(const struct sockaddr_in *peer, int consume_first)
{
    int ep = epoll_create1(EPOLL_CLOEXEC);
    int fd = socket(AF_INET, SOCK_STREAM | SOCK_CLOEXEC, 0);
    CHECK(ep >= 0 && fd >= 0);
    CHECK(connect(fd, (const struct sockaddr *)peer, sizeof *peer) == 0);
    CHECK(fcntl(fd, F_SETFL, O_NONBLOCK) == 0);
    int alias = dup(fd);
    CHECK(alias >= 0 && pending(fd) == 0);
    struct epoll_event in = {.events = EPOLLIN | EPOLLRDHUP, .data.u64 = 123}, out;
    CHECK(epoll_ctl(ep, EPOLL_CTL_ADD, fd, &in) == 0);
    CHECK(write(fd, "!", 1) == 1);
    CHECK(epoll_wait(ep, &out, 1, 5000) == 1 && out.data.u64 == 123);
    fprintf(stderr, "reset %d events=%#x\n", consume_first, out.events);
    CHECK((out.events & (EPOLLERR | EPOLLRDHUP)) == (EPOLLERR | EPOLLRDHUP));

    char buf[4096];
    if (consume_first) {
        CHECK(pending(alias) == ECONNRESET);
    } else {
        CHECK(read(alias, buf, sizeof buf) == -1 && errno == ECONNRESET);
    }
    CHECK(pending(fd) == 0);
    CHECK(read(fd, buf, sizeof buf) == 0);
    CHECK(epoll_wait(ep, &out, 1, 0) == 1);
    CHECK((out.events & (EPOLLIN | EPOLLERR | EPOLLHUP)) == (EPOLLIN | EPOLLHUP));
    CHECK(close(fd) == 0 && close(alias) == 0 && close(ep) == 0);
}

int main(int argc, char **argv)
{
    CHECK(argc == 3);
    struct sockaddr_in peer = {.sin_family = AF_INET, .sin_port = htons(atoi(argv[2]))};
    CHECK(inet_pton(AF_INET, argv[1], &peer.sin_addr) == 1);
    test(&peer, 0);
    test(&peer, 1);
    puts("EPOLL-TCP-RESET-PASS");
    return 0;
}
