/* Linux waitid(P_PIDFD) resolves its target before blocking. */
#define _GNU_SOURCE
#include <errno.h>
#include <poll.h>
#include <pthread.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "waitid-reuse failed at %d (%s) errno=%d\n", __LINE__, #expr, errno); \
    _exit(1); \
} } while (0)

static int pidfds[2], gate[2][2];

static void *replace(void *unused) {
    (void)unused;
    /* Give the caller time to park, then put a different live pidfd
       at the old descriptor number before either child can exit. */
    usleep(300000);
    CHECK(dup2(pidfds[1], pidfds[0]) == pidfds[0]);
    for (int i = 0; i < 2; i++) {
        CHECK(write(gate[i][1], "x", 1) == 1);
        CHECK(close(gate[i][1]) == 0);
    }
    return NULL;
}

int main(void) {
    pid_t child[2];
    for (int i = 0; i < 2; i++) {
        CHECK(pipe(gate[i]) == 0);
        child[i] = fork();
        CHECK(child[i] >= 0);
        if (child[i] == 0) {
            char c;
            close(gate[i][1]);
            CHECK(read(gate[i][0], &c, 1) == 1);
            _exit(37 + i);
        }
        close(gate[i][0]);
        pidfds[i] = syscall(SYS_pidfd_open, child[i], 0);
        CHECK(pidfds[i] >= 0);
    }

    pthread_t peer;
    CHECK(pthread_create(&peer, NULL, replace, NULL) == 0);
    siginfo_t info = {0};
    CHECK(waitid(P_PIDFD, pidfds[0], &info, WEXITED | WNOWAIT) == 0);
    CHECK(pthread_join(peer, NULL) == 0);
    fprintf(stderr, "first=%d second=%d observed=%d status=%d\n",
            child[0], child[1], info.si_pid, info.si_status);
    CHECK(info.si_code == CLD_EXITED && info.si_pid == child[0] && info.si_status == 37);
    /* A new syscall must see the replacement. WNOWAIT left child 0 waitable. */
    CHECK(waitid(P_PIDFD, pidfds[0], &info, WEXITED) == 0);
    CHECK(info.si_code == CLD_EXITED && info.si_pid == child[1] && info.si_status == 38);
    CHECK(waitid(P_PIDFD, pidfds[1], &info, WEXITED | WNOHANG) == -1 && errno == ECHILD);
    int status;
    CHECK(waitpid(child[0], &status, 0) == child[0] && status == (37 << 8));
    CHECK(close(pidfds[0]) == 0 && close(pidfds[1]) == 0);
    puts("WAITID-REUSE-PASS");
    return 0;
}
