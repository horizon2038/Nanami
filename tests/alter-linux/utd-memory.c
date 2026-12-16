/* Check the guest-visible ABI, including local installation, handback and VA reuse. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "utd-memory line %d (errno %d)\n", __LINE__, errno); \
    return 1; \
} } while (0)

static int64_t now(void) {
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t)) return -1;
    return (int64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

int main(void) {
    const int rw = PROT_READ | PROT_WRITE;
    const int anon = MAP_ANONYMOUS | MAP_PRIVATE;
    unsigned char *p = mmap(NULL, 8192, rw, anon, -1, 0);
    CHECK(p != MAP_FAILED);
    char *path = (char *)p + 4092;
    memcpy(path, "/dev/zero", sizeof "/dev/zero");
    int fd = syscall(SYS_openat, AT_FDCWD, path, O_RDONLY, 0);
    CHECK(fd >= 0);
    struct stat reference = {0};
    CHECK(!syscall(SYS_fstat, fd, &reference) && S_ISCHR(reference.st_mode));
    int64_t samples[5];
    for (int s = 0; s < 5; s++) {
        int64_t begin = now();
        for (int i = 0; i < 256; i++) {
            unsigned char *dest = p + 8 + 256 * (i % 14);
            size_t count = 8 * (1 + i % 24);
            memset(dest - 1, 0xa5, sizeof reference + 2);
            CHECK(!syscall(SYS_fstat, fd, dest));
            CHECK(!memcmp(dest, &reference, sizeof reference));
            CHECK(dest[-1] == 0xa5 && dest[sizeof reference] == 0xa5);
            memset(dest, 0xa5, count + 1);
            CHECK(read(fd, dest, count) == (ssize_t)count);
            CHECK(dest[-1] == 0xa5 && dest[count] == 0xa5);
            for (size_t j = 0; j < count; ++j) CHECK(dest[j] == 0);
        }
        samples[s] = now() - begin;
        CHECK(begin > 0 && samples[s] > 0);
    }
    CHECK(!syscall(SYS_fstat, fd, p + 4096 - 8));
    CHECK(!memcmp(p + 4096 - 8, &reference, sizeof reference));
    CHECK(read(fd, p + 3, 113) == 113);
    for (int i = 0; i < 32; i++) CHECK(!syscall(SYS_fstat, fd, p));
    CHECK(!mprotect(p, 4096, PROT_READ));
    CHECK(syscall(SYS_fstat, fd, p) == -1 && errno == EFAULT);
    CHECK(read(fd, p, 24) == -1 && errno == EFAULT);
    CHECK(!memcmp(p, &reference, sizeof reference));
    CHECK(mmap(p, 4096, rw, anon | MAP_FIXED, -1, 0) == p);
    for (int i = 0; i < 32; i++) CHECK(!syscall(SYS_fstat, fd, p));
    int pipes[2];
    CHECK(!pipe(pipes));
    CHECK(dup2(pipes[0], fd) == fd);
    CHECK(!syscall(SYS_fstat, fd, p) && S_ISFIFO(((struct stat *)p)->st_mode));
    CHECK(write(pipes[1], "changed!", 8) == 8 && read(fd, p, 8) == 8);
    CHECK(!memcmp(p, "changed!", 8));
    CHECK(!close(fd) && !close(pipes[0]) && !close(pipes[1]));
    CHECK(!munmap(p, 8192));
    for (int s = 0; s < 5; ++s) printf("MEMORY-NS %lld\n", (long long)samples[s]);
    puts("UTD-MEMORY-PASS");
    return 0;
}
