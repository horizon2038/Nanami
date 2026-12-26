/* Keep xinit's client process group alive until the desktop components
 * that are already logging out can finish closing their X connections. */
#define _GNU_SOURCE
#include <errno.h>
#include <limits.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/syscall.h>
#include <unistd.h>

int main(int argc, char **argv)
{
    const pid_t group = getpgrp();
    for (int i = 1; i < argc; ++i) {
        char *end;
        long pid = strtol(argv[i], &end, 10);
        if (*end || pid <= 0 || pid > INT_MAX)
            return 2;
        int fd = syscall(SYS_pidfd_open, (pid_t)pid, 0);
        if (fd < 0) {
            if (errno == ESRCH)
                continue;
            perror("pidfd_open");
            return 1;
        }
        /* Only members of this client group can receive xinit's HUP. */
        pid_t owner = getpgid((pid_t)pid);
        if (owner < 0 && errno != ESRCH) {
            perror("getpgid");
            return 1;
        }
        if (owner == group) {
            struct pollfd p = { .fd = fd, .events = POLLIN };
            int ready = poll(&p, 1, 5000);
            if (ready != 1 || !(p.revents & (POLLIN | POLLHUP))) {
                fprintf(stderr, "desktop client %ld failed to exit (poll=%d events=%x)\n",
                        pid, ready, p.revents);
                return 1;
            }
        }
        close(fd);
    }
    return 0;
}
