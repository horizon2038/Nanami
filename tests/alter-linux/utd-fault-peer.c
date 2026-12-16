/* Same binary in isolated and Under the Desk launches. Exercise a nonlocal
 * syscall, a private write fault, fork, signal interruption and exec after
 * repeated identity calls. No diagnostics inside the identity loop. */
#define _GNU_SOURCE
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

static volatile sig_atomic_t handled;

static void handler(int signal_number) {
    if (signal_number == SIGALRM) handled++;
}

static int identities(pid_t expected) {
    for (int i = 0; i < 128; ++i) {
        if (syscall(SYS_getpid) != expected || syscall(SYS_gettid) != expected)
            return 0;
    }
    return 1;
}

int main(int argc, char **argv) {
    pid_t self = getpid();
    if (self <= 0) return 1;
    if (argc == 2)
        return atoi(argv[1]) == self && identities(self) ? 0 : 2;

    /* Controlled guest image. Keep both a resident mapping and a PROT_NONE
     * reservation across local handling. The receiver must move past both. */
    unsigned char *hint = (unsigned char *)0x7ffffe800000UL;
    unsigned char *guard = mmap(hint, 3 * 4096, PROT_READ | PROT_WRITE,
                                MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, -1, 0);
    if (guard != hint) return 20;
    guard[0] = 0x5a;
    guard[4095] = 0xa5;
    if (mprotect(guard + 4096, 8192, PROT_NONE)) return 21;
    const long ids[] = { getuid(), geteuid(), getgid(), getegid() };
    for (int i = 0; i < 32; ++i) {
        if (syscall(SYS_getuid) != ids[0] || syscall(SYS_geteuid) != ids[1]
            || syscall(SYS_getgid) != ids[2] || syscall(SYS_getegid) != ids[3])
            return 19;
    }
    if (!identities(self) || guard[0] != 0x5a || guard[4095] != 0xa5
        || munmap(guard, 3 * 4096)) return 22;
    int pipefd[2];
    if (pipe(pipefd)) return 3;
    for (int i = 0; i < 4; ++i) {
        if (!identities(self) || write(pipefd[1], "x", 1) != 1) return 4;
    }
    if (close(pipefd[1])) return 5;
    char data[16];
    if (read(pipefd[0], data, sizeof data) != 4 || memcmp(data, "xxxx", 4)
        || read(pipefd[0], data, 1) != 0 || close(pipefd[0])) return 6;
    volatile char *page = mmap(NULL, 4096, PROT_READ | PROT_WRITE,
                               MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (page == MAP_FAILED) return 7;
    *page = 19;
    if (!identities(self)) return 8;
    pid_t child = fork();
    if (child < 0) return 9;
    if (!child) {
        pid_t me = getpid();
        if (me <= 0 || me == self || !identities(me)) _exit(10);
        *page = 42;
        if (*page != 42 || !identities(me)) _exit(11);
        char expected[32];
        snprintf(expected, sizeof expected, "%d", me);
        if (!identities(me)) _exit(12);
        execl(argv[0], argv[0], expected, (char *)0);
        _exit(13);
    }
    int status = -1;
    if (waitpid(child, &status, 0) != child || status || *page != 19) return 14;
    if (munmap((void *)page, 4096)) return 15;
    struct sigaction action = { .sa_handler = handler };
    sigemptyset(&action.sa_mask);
    if (sigaction(SIGALRM, &action, NULL) || alarm(1)) return 16;
    for (int i = 0; i < 20000000 && !handled; ++i) {
        if (syscall(SYS_getpid) != self) return 17;
    }
    if (handled != 1 || !identities(self)) return 18;
    puts("UTD-FAULT-PEER-PASS");
    return 0;
}
