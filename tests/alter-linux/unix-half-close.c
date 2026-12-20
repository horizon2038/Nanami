// Check poll on a one-way socket pair while a separate pipe stays open.
#define _GNU_SOURCE
#include <errno.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/socket.h>
#include <unistd.h>

#define CHECK(test) do { if (!(test)) { \
    fprintf(stderr, "unix-half-close failed at %d %s errno=%d\n", __LINE__, #test, errno); \
    exit(1); \
} } while (0)

static void one_way(int kind)
{
    int pair[2], pipefd[2];
    CHECK(socketpair(AF_UNIX, kind, 0, pair) == 0);
    CHECK(shutdown(pair[0], SHUT_RD) == 0);
    CHECK(shutdown(pair[1], SHUT_WR) == 0);
    CHECK(pipe(pipefd) == 0);
    struct pollfd in[] = {{pipefd[0], POLLIN, 0}, {pair[1], POLLIN, 0}};
    int n = poll(in, 2, 0);
    printf("kind=%d empty=%d pipe=%#x rx=%#x\n", kind, n, in[0].revents, in[1].revents);
    fflush(stdout);
    CHECK(n == 0 && !in[0].revents && !in[1].revents);
    CHECK(write(pair[0], "x", 1) == 1);
    CHECK(poll(in, 2, 1000) == 1 && !in[0].revents && in[1].revents == POLLIN);
    char byte;
    CHECK(read(pair[1], &byte, 1) == 1 && byte == 'x');
    CHECK(send(pair[1], "y", 1, MSG_NOSIGNAL) == -1 && errno == EPIPE);
    CHECK(poll(in, 2, 0) == 0);
    CHECK(close(pipefd[1]) == 0);
    CHECK(poll(in, 2, 1000) == 1 && in[0].revents == POLLHUP && !in[1].revents);
    CHECK(close(pipefd[0]) == 0 && close(pair[0]) == 0 && close(pair[1]) == 0);
}

static void reset(int kind)
{
    int pair[2];
    CHECK(socketpair(AF_UNIX, kind, 0, pair) == 0);
    CHECK(write(pair[1], "x", 1) == 1 && close(pair[0]) == 0);
    struct pollfd fd = {pair[1], 0, 0};
    CHECK(poll(&fd, 1, 0) == 1 && fd.revents == (POLLERR | POLLHUP));
    int error = 0;
    socklen_t size = sizeof(error);
    CHECK(getsockopt(pair[1], SOL_SOCKET, SO_ERROR, &error, &size) == 0);
    CHECK(error == ECONNRESET && size == sizeof(error));
    CHECK(poll(&fd, 1, 0) == 1 && fd.revents == POLLHUP);
    CHECK(close(pair[1]) == 0);
}

int main(void)
{
    one_way(SOCK_SEQPACKET);
    one_way(SOCK_STREAM);
    one_way(SOCK_DGRAM);
    reset(SOCK_SEQPACKET);
    reset(SOCK_STREAM);
    puts("UNIX-HALF-CLOSE-PASS");
    return 0;
}
