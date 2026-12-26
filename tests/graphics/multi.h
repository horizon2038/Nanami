// Fork before initializing any Vulkan or loader state. Both clients keep
// independent devices and contexts on the same session's render node.
#include <errno.h>
#include <sys/socket.h>
#include <sys/wait.h>

enum { PASSES = 4, CLIENTS = 2 };

static void exchange(int fd, char message, int sending) {
    char byte = message;
    ssize_t n;
    do {
        n = sending ? send(fd, &byte, 1, MSG_NOSIGNAL) : read(fd, &byte, 1);
    } while (n == -1 && errno == EINTR);
    if (n != 1 || byte != message) {
        fprintf(stderr, "client barrier failed for %c, count=%zd errno=%d\n", message, n, errno);
        exit(EXIT_FAILURE);
    }
}

static int render(int argc, char **argv, unsigned client, int gate);

static int multi(char **argv) {
    int gates[CLIENTS];
    pid_t children[CLIENTS];
    for (unsigned i = 0; i < CLIENTS; i++) {
        int pair[2];
        if (socketpair(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0, pair)) {
            perror("socketpair");
            return EXIT_FAILURE;
        }
        pid_t pid = fork();
        if (pid < 0) {
            perror("fork");
            return EXIT_FAILURE;
        }
        if (!pid) {
            close(pair[0]);
            for (unsigned j = 0; j < i; j++)
                close(gates[j]);
            int result = render(2, argv, i, pair[1]);
            close(pair[1]);
            return result;
        }
        close(pair[1]);
        children[i] = pid;
        gates[i] = pair[0];
    }

    for (unsigned i = 0; i < CLIENTS; i++)
        exchange(gates[i], 'R', 0);
    uint64_t times[PASSES];
    for (unsigned pass = 0; pass < PASSES; pass++) {
        int parallel = pass == 1 || pass == 2;
        uint64_t start = now_ns();
        for (unsigned i = 0; i < CLIENTS; i++) {
            exchange(gates[i], 'S', 1);
            if (!parallel)
                exchange(gates[i], 'D', 0);
        }
        if (parallel) {
            for (unsigned i = 0; i < CLIENTS; i++)
                exchange(gates[i], 'D', 0);
        }
        times[pass] = now_ns() - start;
    }
    for (unsigned i = 0; i < CLIENTS; i++) {
        exchange(gates[i], 'X', 1);
        close(gates[i]);
    }
    for (unsigned i = 0; i < CLIENTS; i++) {
        int status;
        pid_t waited;
        do {
            waited = waitpid(children[i], &status, 0);
        } while (waited == -1 && errno == EINTR);
        if (waited != children[i] || !WIFEXITED(status) || WEXITSTATUS(status))
            return EXIT_FAILURE;
    }
    printf("PASS clients=%u frames/pass=%u total-ns serial=%" PRIu64 ",%" PRIu64
           " parallel=%" PRIu64 ",%" PRIu64 "\n", CLIENTS, CLIENTS * FRAMES,
           times[0], times[3], times[1], times[2]);
    return 0;
}
