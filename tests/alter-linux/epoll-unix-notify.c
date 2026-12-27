/* Measure UNIX round trips while unrelated edge watches are registered. */
#define _GNU_SOURCE
#include <inttypes.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/epoll.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>

enum { SETS = 32, PAIRS = 24, ITERATIONS = 2048, TRIALS = 7 };

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "line %d: %s\n", __LINE__, #expr); exit(1); \
} } while (0)

static uint64_t now_ns(void) {
    struct timespec t;
    CHECK(clock_gettime(CLOCK_MONOTONIC, &t) == 0);
    return (uint64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

static void measure(int noise[2], int sets) {
    for (int i = -2; i < TRIALS; ++i) {
        uint64_t start = now_ns();
        for (int j = 0; j < ITERATIONS; ++j) {
            char c;
            CHECK(write(noise[1], "x", 1) == 1);
            CHECK(read(noise[0], &c, 1) == 1 && c == 'x');
        }
        uint64_t elapsed = now_ns() - start;
        if (i >= 0) {
            printf("sets=%d watches=%d pairs=%d ns=%" PRIu64 "\n",
                   sets, sets * PAIRS, ITERATIONS, elapsed);
        }
    }
}

static unsigned read_mask(int i) {
    return i % 2 ? EPOLLRDNORM : EPOLLIN;
}

int main(void) {
    int sockets[PAIRS][2], noise[2];
    struct pollfd fds[SETS];
    CHECK(socketpair(AF_UNIX, SOCK_STREAM, 0, noise) == 0);
    for (int j = 0; j < PAIRS; ++j) {
        CHECK(socketpair(AF_UNIX, SOCK_STREAM, 0, sockets[j]) == 0);
    }
    for (int i = 0; i < SETS; ++i) {
        int ep = epoll_create1(0);
        CHECK(ep >= 0);
        fds[i] = (struct pollfd){ .fd = ep, .events = POLLIN };
    }
    measure(noise, 0);
    for (int i = 0; i < SETS; ++i) {
        for (int j = 0; j < PAIRS; ++j) {
            struct epoll_event ev = { .events = EPOLLET | read_mask(i), .data.u32 = j };
            CHECK(epoll_ctl(fds[i].fd, EPOLL_CTL_ADD, sockets[j][0], &ev) == 0);
        }
    }
    /* Park once to populate subscriptions, then leave the sets idle. */
    CHECK(poll(fds, SETS, 2) == 0);
    measure(noise, SETS);
    CHECK(poll(fds, SETS, 0) == 0);

    const int target = PAIRS - 1;
    int watched = sockets[target][0], peer = sockets[target][1];
    CHECK(write(peer, "a", 1) == 1);
    for (int i = 0; i < SETS; ++i) {
        struct epoll_event ev;
        int ep = fds[i].fd;
        CHECK(epoll_wait(ep, &ev, 1, 0) == 1);
        CHECK(ev.data.u32 == target && ev.events == read_mask(i));
        CHECK(epoll_wait(ep, &ev, 1, 0) == 0);
        ev = (struct epoll_event){ .events = EPOLLET | EPOLLONESHOT | EPOLLOUT, .data.u32 = 42 };
        CHECK(epoll_ctl(ep, EPOLL_CTL_MOD, watched, &ev) == 0);
        CHECK(epoll_wait(ep, &ev, 1, 0) == 1);
        CHECK(ev.data.u32 == 42 && ev.events == EPOLLOUT);
    }
    char byte;
    CHECK(read(watched, &byte, 1) == 1 && byte == 'a');
    CHECK(poll(fds, SETS, 2) == 0);
    for (int i = 0; i < SETS; ++i) {
        struct epoll_event ev = { .events = EPOLLET, .data.u32 = 43 };
        CHECK(epoll_ctl(fds[i].fd, EPOLL_CTL_MOD, watched, &ev) == 0);
    }
    CHECK(poll(fds, SETS, 2) == 0);
    CHECK(close(peer) == 0);
    for (int i = 0; i < SETS; ++i) {
        struct epoll_event ev;
        CHECK(epoll_wait(fds[i].fd, &ev, 1, 0) == 1);
        CHECK(ev.data.u32 == 43 && (ev.events & EPOLLHUP));
    }
    puts("EPOLL-UNIX-NOTIFY-PASS");
    return 0;
}
