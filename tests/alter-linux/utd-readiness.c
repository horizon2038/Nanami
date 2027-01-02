// Check local readiness and nonblocking receives across queue and ownership changes.
#define _GNU_SOURCE
#include <errno.h>
#include <poll.h>
#include <stdio.h>
#include <sys/epoll.h>
#include <sys/socket.h>
#include <sys/syscall.h>
#include <sys/uio.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define CHECK(condition) do { if (!(condition)) { \
    fprintf(stderr, "utd-readiness line %d (errno %d)\n", __LINE__, errno); \
    return 1; \
} } while (0)

static _Alignas(4096) struct pollfd p[2];

static _Alignas(4096) struct {
    struct msghdr msg;
    struct iovec vector[2];
} rx;

static int try_receive(int sender, int receiver) {
    char data[2] = {0};
    rx.vector[0] = (struct iovec){data, 1};
    rx.vector[1] = (struct iovec){data + 1, 1};
    rx.msg = (struct msghdr){.msg_iov = rx.vector, .msg_iovlen = 2};
    for (int i = 0; i < 2048; ++i) {
        CHECK(syscall(SYS_recvmsg, receiver, &rx.msg, MSG_DONTWAIT) == -1 && errno == EAGAIN);
        CHECK(syscall(SYS_recvfrom, receiver, data, 2, MSG_DONTWAIT, NULL, NULL) == -1 && errno == EAGAIN);
    }
    rx.vector[1].iov_base = NULL;
    CHECK(syscall(SYS_recvmsg, receiver, &rx.msg, MSG_DONTWAIT) == -1 && errno == EFAULT);
    rx.vector[1].iov_base = data + 1;
    rx.msg.msg_iovlen = 0;
    CHECK(syscall(SYS_recvmsg, receiver, &rx.msg, MSG_DONTWAIT) == 0);
    rx.msg.msg_iovlen = 2;
    CHECK(syscall(SYS_recvfrom, receiver, data, 0, MSG_DONTWAIT, NULL, NULL) == 0);
    CHECK(write(sender, "ab", 2) == 2);
    CHECK(syscall(SYS_recvmsg, receiver, &rx.msg, MSG_DONTWAIT) == 2);
    CHECK(data[0] == 'a' && data[1] == 'b');
    return 0;
}

static int wait_once(int ep, struct epoll_event *event) {
    if (ep >= 0) return syscall(SYS_epoll_wait, ep, event, 1, 0);
    return syscall(SYS_poll, p, 1, 0);
}

static int from_child(int sender, int ep) {
    int sync[2];
    CHECK(!pipe(sync));
    pid_t child = fork();
    CHECK(child >= 0);
    if (!child) {
        char c;
        if (read(sync[0], &c, 1) != 1 || usleep(10000)) _exit(2);
        _exit(write(sender, "r", 1) == 1 ? 0 : 3);
    }
    struct epoll_event event = {0};
    p[0].events = POLLIN;
    CHECK(write(sync[1], "s", 1) == 1);
    int ready = 0;
    for (int i = 0; i < 100000 && !ready; ++i) ready = wait_once(ep, &event);
    CHECK(ready == 1);
    CHECK(ep < 0 ? p[0].revents == POLLIN : (event.events == EPOLLIN && event.data.u64 == 77));
    int status;
    CHECK(waitpid(child, &status, 0) == child && WIFEXITED(status) && !WEXITSTATUS(status));
    char c;
    CHECK(read(p[0].fd, &c, 1) == 1 && c == 'r');
    CHECK(!close(sync[0]) && !close(sync[1]));
    return 0;
}

int main(void) {
    int pair[2];
    CHECK(!socketpair(AF_UNIX, SOCK_STREAM, 0, pair));
    p[0].fd = pair[1];
    p[1].fd = -1;
    int ep = epoll_create1(EPOLL_CLOEXEC);
    struct epoll_event event = {.events = EPOLLIN, .data.u64 = 77};
    CHECK(ep >= 0 && !epoll_ctl(ep, EPOLL_CTL_ADD, pair[1], &event));
    for (int i = 0; i < 2048; ++i) {
        p[0].events = i & 1 ? POLLIN : POLLOUT;
        p[0].revents = -1;
        CHECK(wait_once(-1, &event) == !(i & 1));
        CHECK(p[0].revents == (i & 1 ? 0 : POLLOUT));
    }
    p[0].fd = -1;
    p[0].revents = -1;
    CHECK(wait_once(-1, &event) == 0 && !p[0].revents);
    p[0].fd = pair[1];
    CHECK(syscall(SYS_poll, p, 2, 0) == 0);
    CHECK(syscall(SYS_poll, NULL, 0, 0) == 0);
    for (int i = 0; i < 2048; ++i) {
        CHECK(wait_once(ep, &event) == 0);
        CHECK(syscall(SYS_epoll_pwait, ep, &event, 1, 0, NULL, 8) == 0);
    }
    CHECK(syscall(SYS_epoll_wait, ep, &event, 0, 0) < 0 && errno == EINVAL);
    CHECK(write(pair[0], "x", 1) == 1);
    CHECK(wait_once(ep, &event) == 1 && event.events == EPOLLIN && event.data.u64 == 77);
    for (int i = 0; i < 2048; ++i) CHECK(wait_once(-1, &event) == 1 && p[0].revents == POLLIN);
    char c;
    CHECK(read(pair[1], &c, 1) == 1 && c == 'x');
    CHECK(!try_receive(pair[0], pair[1]));
    CHECK(!from_child(pair[0], -1) && !from_child(pair[0], ep));
    CHECK(!shutdown(pair[0], SHUT_WR));
    CHECK(syscall(SYS_recvfrom, pair[1], &c, 1, MSG_DONTWAIT, NULL, NULL) == 0);
    CHECK(!close(pair[1]));
    for (int i = 0; i < 128; ++i) CHECK(wait_once(-1, &event) == 1 && p[0].revents == POLLNVAL);
    CHECK(!close(pair[0]) && !close(ep));
    puts("UTD-READINESS-PASS");
    return 0;
}
