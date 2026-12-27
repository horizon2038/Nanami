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

static int render(int argc, char **argv, unsigned client, int gate, int abrupt);

enum { ABRUPT_EXIT = 73 };

static void reap(pid_t child, int expected) {
    int status;
    pid_t waited;
    do {
        waited = waitpid(child, &status, 0);
    } while (waited == -1 && errno == EINTR);
    if (waited != child || !WIFEXITED(status) || WEXITSTATUS(status) != expected) {
        fprintf(stderr, "Unexpected termination of Vulkan client %ld\n", (long)child);
        exit(EXIT_FAILURE);
    }
}

static void launch(char **argv, unsigned i, int *gates, pid_t *children, int abrupt) {
    int pair[2];
    if (socketpair(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0, pair)) {
        perror("socketpair");
        exit(EXIT_FAILURE);
    }
    pid_t pid = fork();
    if (pid < 0) {
        perror("fork");
        exit(EXIT_FAILURE);
    }
    if (!pid) {
        close(pair[0]);
        for (unsigned j = 0; j < CLIENTS; j++)
            if (gates[j] >= 0)
                close(gates[j]);
        int result = render(2, argv, i, pair[1], abrupt);
        close(pair[1]);
        exit(result);
    }
    close(pair[1]);
    children[i] = pid;
    gates[i] = pair[0];
}

static int multi(char **argv, int recovery) {
    int gates[CLIENTS] = {-1, -1};
    pid_t children[CLIENTS];
    for (unsigned i = 0; i < CLIENTS; i++)
        launch(argv, i, gates, children, recovery && !i);
    for (unsigned i = 0; i < CLIENTS; i++)
        exchange(gates[i], 'R', 0);
    if (recovery) {
        // Both devices are live. Terminate one client directly after
        // submission, then open another device in the same session.
        exchange(gates[0], 'A', 1);
        reap(children[0], ABRUPT_EXIT);
        close(gates[0]);
        gates[0] = -1;
        launch(argv, 0, gates, children, 0);
        exchange(gates[0], 'R', 0);
    }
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
    for (unsigned i = 0; i < CLIENTS; i++)
        reap(children[i], 0);
    if (recovery)
        puts("PASS abrupt client exit, survivor and replacement");
    printf("PASS clients=%u frames/pass=%u total-ns serial=%" PRIu64 ",%" PRIu64
           " parallel=%" PRIu64 ",%" PRIu64 "\n", CLIENTS, CLIENTS * FRAMES,
           times[0], times[3], times[1], times[2]);
    return 0;
}
