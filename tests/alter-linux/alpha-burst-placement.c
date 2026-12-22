// gcc -std=gnu11 -O2 -static. Run with the default x86_64 SMP boot list.
// Observe the guest CPU independently of the benchmark clock.
#define _GNU_SOURCE
#include <cpuid.h>
#include <fcntl.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

static unsigned apic(void) {
    unsigned a, b, c, d;
    __cpuid(1, a, b, c, d);
    return b >> 24;
}

static int collect(pid_t pid) {
    int status;
    if (pid <= 0 || waitpid(pid, &status, 0) != pid) return 0;
    if (WIFEXITED(status) && WEXITSTATUS(status) == 0) return 1;
    fprintf(stderr, "placement child %d returned wait status %#x\n", pid, status);
    return 0;
}

struct sample {
    unsigned home, first, last, restored;
};

static int observe(int out) {
    // Creating the VM peer releases the private fork's initial placement.
    pid_t peer = vfork();
    if (!peer) _exit(0);
    if (!collect(peer)) return 1;
    mode_t old = umask(022);
    struct sample row = { .home = apic() };
    int fd = open("/usr/bin/true", O_RDONLY);
    struct stat st;
    if (fd < 0 || fstat(fd, &st) || st.st_size < 4096) return 2;
    unsigned char *p = mmap(NULL, 4096, PROT_READ, MAP_PRIVATE, fd, 0);
    if (p == MAP_FAILED) return 3;
    row.first = apic();
    for (unsigned i = 0; i < 4; ++i) {
        uint64_t mask;
        unsigned char magic;
        if (mprotect(p, 4096, PROT_READ | PROT_WRITE) ||
            syscall(SYS_rt_sigprocmask, SIG_SETMASK, NULL, &mask, sizeof mask) ||
            fcntl(fd, F_GETFL) < 0 || lseek(fd, 0, SEEK_SET) != 0 ||
            read(fd, &magic, 1) != 1 || magic != 0x7f) return 4;
        if (p[0] != (i ? i : magic)) return 5;
        p[0] = i + 1;
        if (mprotect(p, 4096, PROT_READ)) return 6;
    }
    row.last = apic();
    if (umask(old) != 022) return 7;
    row.restored = apic();
    if (row.restored != row.home || p[0] != 4 || munmap(p, 4096) || close(fd)) return 8;
    return write(out, &row, sizeof row) == sizeof row ? 0 : 9;
}

int main(void) {
    int channel[2];
    if (pipe(channel)) return 1;
    for (unsigned i = 0; i < 12; ++i) {
        pid_t child = fork();
        if (!child) _exit(observe(channel[1]));
        if (!collect(child)) return 2;
        struct sample row;
        if (read(channel[0], &row, sizeof row) != sizeof row) return 3;
        printf("BURST %u %u %u %u %u\n", i, row.home, row.first, row.last, row.restored);
    }
    puts("BURST-PASS");
    return 0;
}
