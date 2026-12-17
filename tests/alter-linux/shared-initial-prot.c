// Exercise initial alias permissions, before fork or mprotect can replace them.
#define _GNU_SOURCE
#include <errno.h>
#include <signal.h>
#include <stdio.h>
#include <sys/mman.h>
#include <sys/utsname.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "initial-prot line %d failed %s (errno %d)\n", __LINE__, #expr, errno); \
    return 1; \
} } while (0)

int main(void) {
    // Two full share requests and one partial request.
    const size_t page = 4096, length = 37 * page;
    const size_t indices[] = {0, 17, 36};
    int fd = memfd_create("initial-prot", 0);
    CHECK(fd >= 0 && ftruncate(fd, length) == 0);
    volatile unsigned char *rw = mmap(NULL, length, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    CHECK(rw != MAP_FAILED);
    for (size_t i = 0; i < sizeof(indices) / sizeof(indices[0]); ++i) {
        size_t offset = indices[i] * page;
        rw[offset] = 42;
        rw[1] = 0;
        pid_t child = fork();
        CHECK(child >= 0);
        if (!child) {
            volatile unsigned char *ro = mmap(NULL, length, PROT_READ, MAP_SHARED, fd, 0);
            if (ro == MAP_FAILED || ro[offset] != 42) _exit(2);
            if (uname((struct utsname *)(ro + offset)) != -1 || errno != EFAULT) _exit(3);
            // Confirm that a fault anywhere before the store cannot pass.
            rw[1] = 1;
            ro[offset] = 9;
            _exit(4);
        }
        int status;
        CHECK(waitpid(child, &status, 0) == child);
        CHECK(WIFSIGNALED(status) && WTERMSIG(status) == SIGSEGV);
        CHECK(rw[1] == 1 && rw[offset] == 42);
    }
    unsigned char *alias = mmap(NULL, length, PROT_READ, MAP_SHARED, fd, 0);
    CHECK(alias != MAP_FAILED && close(fd) == 0);
    CHECK(mprotect(alias + 17 * page, page, PROT_READ | PROT_WRITE) == 0);
    alias[17 * page] = 77;
    CHECK(rw[17 * page] == 77 && alias[0] == 42 && alias[36 * page] == 42);
    CHECK(munmap(alias, length) == 0 && munmap((void *)rw, length) == 0);
    puts("SHARED-INITIAL-PROT-PASS");
    return 0;
}
