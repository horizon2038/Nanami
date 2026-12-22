// gcc -std=gnu11 -O2 -static. Use the default @fork-local policy, without
// a fixed guest affinity. Observe CPU placement separately from timing.
#define _GNU_SOURCE
#include <cpuid.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/wait.h>
#include <unistd.h>

static inline __attribute__((always_inline)) unsigned apic(void) {
    unsigned a, b, c, d;
    __cpuid(1, a, b, c, d);
    return b >> 24;
}

struct placement {
    unsigned before, child, after_exit, after_exec;
};

static int collect(pid_t pid) {
    int status;
    if (pid < 1 || waitpid(pid, &status, 0) != pid || !WIFEXITED(status))
        return -1;
    return WEXITSTATUS(status);
}

static __attribute__((noinline)) int child_apic(void) {
    pid_t child = vfork();
    if (!child) _exit(apic());
    return collect(child);
}

static int observe(int fd) {
    struct placement row = { .before = apic() };
    int status = child_apic();
    if (status < 0) return 1;
    row.child = (unsigned)status;
    row.after_exit = apic();

    char *const args[] = { "true", NULL };
    char *const env[] = { NULL };
    pid_t child = vfork();
    if (child == 0) {
        execve("/usr/bin/true", args, env);
        _exit(127);
    }
    if (collect(child) != 0) return 2;
    row.after_exec = apic();
    return write(fd, &row, sizeof row) == sizeof row ? 0 : 3;
}

// A private fork and two vfork calls advance three ordinary assignments.
// Sampling only the first child can alias a three-core rotation exactly.
static int consecutive(void) {
    const unsigned start = apic();
    for (unsigned i = 0; i < 12; ++i) {
        int core = child_apic();
        if (core < 0) return 5;
        unsigned after = apic();
        printf("SERIES %u %u %d %u\n", i, start, core, after);
        if (after != start && getenv("EXPECT_STABLE_PARENT")) return 6;
    }
    return 0;
}

int main(void) {
    int channel[2];
    if (pipe(channel)) return 1;
    unsigned moved = 0;
    // Start each observation in a fresh private child. This exercises
    // acquisition of a new home and reuse after wait, on every iteration.
    for (unsigned i = 0; i < 16; ++i) {
        pid_t pid = fork();
        if (!pid) _exit(observe(channel[1]));
        if (collect(pid) != 0) return 2;
        struct placement row;
        if (read(channel[0], &row, sizeof row) != sizeof row) return 3;
        printf("VFORK %u %u %u %u %u\n", i, row.before, row.child, row.after_exit, row.after_exec);
        moved += row.before != row.after_exit || row.before != row.after_exec;
    }
    close(channel[0]);
    close(channel[1]);
    printf("VFORK-PASS samples=16 moved=%u\n", moved);
    if (getenv("EXPECT_STABLE_PARENT") && moved) return 4;
    if (getenv("PROBE_VFORK_SERIES")) {
        if (fflush(stdout)) return 5;
        pid_t parent = fork();
        if (!parent) return consecutive();
        if (collect(parent) != 0) return 6;
    }
    return 0;
}
