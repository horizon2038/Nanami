/* A fault on a previously untouched page must leave earlier and later
 * data intact, including bytes written by a supervisor on our behalf. */
#define _GNU_SOURCE
#include <stdio.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <unistd.h>
enum { PAGE = 4096, COUNT = 512, SIZE = COUNT * PAGE };
static int copyout(volatile unsigned char *p, int *fd, unsigned char c) {
    return write(fd[1], &c, 1) == 1 && read(fd[0], (void *)p, 1) == 1 && *p == c;
}
enum mode { DIRECT, RESERVED, REACTIVATED };
static int check(int *fd, int idx, enum mode mode) {
    int rw = PROT_READ | PROT_WRITE;
    volatile unsigned char *m = mmap(NULL, SIZE, mode == RESERVED ? PROT_NONE : rw,
                                    MAP_ANONYMOUS | MAP_PRIVATE, -1, 0);
    if (m == MAP_FAILED) return 1;
    if (mode == RESERVED && mprotect((void *)m, SIZE, rw)) return 12;
    unsigned a = idx * PAGE + 5, b = a + PAGE, c = (a + PAGE * 7) % SIZE;
    if (!copyout(m+c, fd, 55)) return 2;
    if (mode == REACTIVATED) {
        if (mprotect((void *)m, SIZE, PROT_NONE) || mprotect((void *)m, SIZE, rw)) return 13;
    }
    if (m[a] || m[b] || m[c] != 55) return 3;
    m[a] = 11;
    if (!copyout(m+b, fd, 22)) return 4;
    pid_t child = fork();
    if (child < 0) return 5;
    if (!child) {
        if (mode == REACTIVATED &&
            (mprotect((void *)m, SIZE, PROT_NONE) || mprotect((void *)m, SIZE, rw))) _exit(2);
        if (m[a] != 11 || m[b] != 22 || m[c] != 55) _exit(1);
        m[b] = 17;
        m[c] = 18;
        _exit(m[a] != 11 || m[b] != 17 || m[c] != 18);
    }
    int status = -1;
    if (waitpid(child, &status, 0) != child || status != 0) return 6;
    if (m[a] != 11 || m[b] != 22 || m[c] != 55) return 7;
    for (int i = 0; i < COUNT; ++i) {
        unsigned q = i * PAGE + 5;
        if (m[q] != (q == a ? 11 : q == b ? 22 : q == c ? 55 : 0)) return 8;
    }
    return munmap((void *)m, SIZE) == 0 ? 0 : 9;
}
int main(void) {
    const int offsets[] = {0, 63, 510};
    int fd[2];
    if (pipe(fd)) return 11;
    for (unsigned i = 0; i < sizeof(offsets)/sizeof(*offsets); ++i) {
        for (int mode = DIRECT; mode <= REACTIVATED; ++mode) {
            int rc = check(fd, offsets[i], mode);
            if (rc) {
                fprintf(stderr, "first-access offset=%d mode=%d rc=%d\n", offsets[i], mode, rc);
                return rc;
            }
        }
    }
    close(fd[0]);
    close(fd[1]);
    puts("FIRST-ACCESS-PASS");
    return 0;
}
