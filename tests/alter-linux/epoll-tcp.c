// Exercise a nonblocking connect against an IPv4 listener that stays open.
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
    fprintf(stderr, "epoll-tcp line %d failed %s errno=%d\n", __LINE__, #expr, errno); \
    exit(1); \
} } while (0)

static void writable(int ep, uint64_t cookie)
{
    struct epoll_event out[2];
    CHECK(epoll_wait(ep, out, 2, 5000) == 1);
    CHECK(out[0].data.u64 == cookie);
    CHECK((out[0].events & (EPOLLOUT | EPOLLERR | EPOLLHUP)) == EPOLLOUT);
}

static void check_connect(const struct sockaddr_in *peer, int duplicate_first)
{
    int ep = epoll_create1(EPOLL_CLOEXEC);
    int fd = socket(AF_INET, SOCK_STREAM | SOCK_NONBLOCK | SOCK_CLOEXEC, 0);
    CHECK(ep >= 0 && fd >= 0);
    int alias = duplicate_first ? dup(fd) : fd;
    CHECK(alias >= 0);

    struct epoll_event ev = { .events = EPOLLOUT, .data.u64 = 0x100000001ULL };
    CHECK(epoll_ctl(ep, EPOLL_CTL_ADD, fd, &ev) == 0);
    int rc = connect(alias, (const struct sockaddr *)peer, sizeof(*peer));
    CHECK(rc == 0 || (rc == -1 && errno == EINPROGRESS));
    writable(ep, ev.data.u64);
    struct sockaddr_in actual = {0};
    socklen_t len = sizeof(actual);
    CHECK(getpeername(fd, (struct sockaddr *)&actual, &len) == 0);
    CHECK(actual.sin_addr.s_addr == peer->sin_addr.s_addr && actual.sin_port == peer->sin_port);
    CHECK(fcntl(fd, F_GETFD) == FD_CLOEXEC);
    CHECK(epoll_ctl(ep, EPOLL_CTL_ADD, fd, &ev) == -1 && errno == EEXIST);
    ev.data.u64++;
    CHECK(epoll_ctl(ep, EPOLL_CTL_MOD, fd, &ev) == 0);
    writable(ep, ev.data.u64);
    CHECK(epoll_ctl(ep, EPOLL_CTL_DEL, fd, NULL) == 0);
    struct epoll_event out;
    CHECK(epoll_wait(ep, &out, 1, 0) == 0);

    if (!duplicate_first) {
        alias = dup(fd);
        CHECK(alias >= 0);
    }
    CHECK(fcntl(alias, F_GETFD) == 0);
    ev.data.u64++;
    CHECK(epoll_ctl(ep, EPOLL_CTL_ADD, fd, &ev) == 0);
    CHECK(close(fd) == 0);
    int other = socket(AF_INET, SOCK_STREAM | SOCK_NONBLOCK, 0);
    CHECK(other == fd);
    CHECK(epoll_ctl(ep, EPOLL_CTL_DEL, other, NULL) == -1 && errno == ENOENT);
    writable(ep, ev.data.u64);
    CHECK(close(alias) == 0);
    CHECK(epoll_wait(ep, &out, 1, 0) == 0);
    CHECK(close(other) == 0 && close(ep) == 0);
    printf("epoll-tcp duplicate_first=%d ok\n", duplicate_first);
}

int main(int argc, char **argv)
{
    CHECK(argc == 3);
    char *end;
    long port = strtol(argv[2], &end, 10);
    CHECK(*end == 0 && port > 0 && port <= 65535);
    struct sockaddr_in peer = { .sin_family = AF_INET, .sin_port = htons((uint16_t)port) };
    CHECK(inet_pton(AF_INET, argv[1], &peer.sin_addr) == 1);
    check_connect(&peer, 0);
    check_connect(&peer, 1);
    puts("EPOLL-TCP-PASS");
    return 0;
}
