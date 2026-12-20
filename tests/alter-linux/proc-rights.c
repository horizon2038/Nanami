// Pass the two procfs files used by a renderer's memory monitor over AF_UNIX.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "proc-rights failed at %d %s errno=%d\n", __LINE__, #expr, errno); \
    exit(1); \
} } while (0)

int main(void) {
    int pair[2], files[2];
    CHECK(socketpair(AF_UNIX, SOCK_STREAM, 0, pair) == 0);
    union {
        struct cmsghdr align;
        char bytes[CMSG_SPACE(sizeof files)];
    } control = {0};
    char byte = 'p';
    struct iovec iov = {&byte, 1};
    struct msghdr msg = {
        .msg_iov = &iov, .msg_iovlen = 1,
        .msg_control = control.bytes, .msg_controllen = sizeof control.bytes,
    };
    pid_t parent = getpid(), child = fork();
    CHECK(child >= 0);
    if (child == 0) {
        close(pair[0]);
        byte = 0;
        CHECK(recvmsg(pair[1], &msg, MSG_CMSG_CLOEXEC) == 1);
        CHECK(byte == 'p' && !(msg.msg_flags & MSG_CTRUNC));
        struct cmsghdr *c = CMSG_FIRSTHDR(&msg);
        CHECK(c && c->cmsg_type == SCM_RIGHTS && c->cmsg_level == SOL_SOCKET);
        CHECK(c->cmsg_len == CMSG_LEN(sizeof files));
        memcpy(files, CMSG_DATA(c), sizeof files);
        CHECK(files[0] != files[1]);
        CHECK(read(pair[1], &byte, 1) == 1 && byte == 'c');
        for (int i = 0; i < 2; i++) {
            CHECK(fcntl(files[i], F_GETFD) == FD_CLOEXEC);
            CHECK((fcntl(files[i], F_GETFL) & O_ACCMODE) == O_RDONLY);
            char buf[2048];
            ssize_t n = read(files[i], buf, sizeof buf - 1);
            CHECK(n > 0);
            buf[n] = 0;
            if (i == 0) {
                CHECK(strtoul(buf, NULL, 10) > 0);
            } else {
                char expected[64];
                snprintf(expected, sizeof expected, "\nPid:\t%d\n", (int)parent);
                CHECK(strstr(buf, expected) != NULL);
            }
            close(files[i]);
        }
        _exit(0);
    }
    close(pair[1]);
    files[0] = open("/proc/self/statm", O_RDONLY | O_CLOEXEC);
    files[1] = open("/proc/self/status", O_RDONLY | O_CLOEXEC);
    CHECK(files[0] >= 0 && files[1] >= 0);
    struct cmsghdr *c = CMSG_FIRSTHDR(&msg);
    c->cmsg_level = SOL_SOCKET;
    c->cmsg_type = SCM_RIGHTS;
    c->cmsg_len = CMSG_LEN(sizeof files);
    memcpy(CMSG_DATA(c), files, sizeof files);
    CHECK(sendmsg(pair[0], &msg, MSG_NOSIGNAL) == 1);
    close(files[0]);
    close(files[1]);
    CHECK(write(pair[0], "c", 1) == 1);
    int status;
    CHECK(waitpid(child, &status, 0) == child);
    CHECK(WIFEXITED(status) && WEXITSTATUS(status) == 0);
    puts("PROC-RIGHTS-PASS");
    return 0;
}
