/* x86-64. Use fresh lengths on a resident private page, then force handback. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <sys/uio.h>
#include <time.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "utd-vector-input line %d (errno %d)\n", __LINE__, errno); \
    return 1; \
} } while (0)

static int64_t now(void) {
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t)) return -1;
    return (int64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

int main(void) {
    int fd = open("/dev/null", O_RDWR);
    CHECK(fd >= 0);
    unsigned char bytes[128] = {0};
    struct iovec *v = mmap(NULL, 4096, PROT_READ | PROT_WRITE,
                           MAP_ANONYMOUS | MAP_PRIVATE, -1, 0);
    CHECK(v != MAP_FAILED);
    for (int j = 0; j < 16; j++) v[j] = (struct iovec){ bytes, 1 };
    int64_t samples[5];
    for (int s = 0; s < 5; s++) {
        int64_t begin = now();
        for (int i = 0; i < 256; i++) {
            size_t length = 1 + (i & 63);
            v[0].iov_len = length;
            CHECK(syscall(SYS_writev, fd, v, 2) == (long)length + 1);
            CHECK(syscall(SYS_readv, fd, v, 8) == 0);
        }
        samples[s] = now() - begin;
        CHECK(begin > 0 && samples[s] > 0);
    }
    CHECK(syscall(SYS_writev, fd, v, 9) == 72);
    CHECK(syscall(SYS_writev, fd, v, 16) == 79);
    for (int j = 0; j < 32; j++) CHECK(syscall(SYS_writev, fd, v, 2) == 65);
    CHECK(!mprotect(v, 4096, PROT_NONE));
    CHECK(syscall(SYS_writev, fd, v, 2) == -1 && errno == EFAULT);
    CHECK(!mprotect(v, 4096, PROT_READ | PROT_WRITE));
    for (int j = 0; j < 32; j++) CHECK(syscall(SYS_readv, fd, v, 2) == 0);
    int pipes[2];
    CHECK(!pipe(pipes));
    CHECK(dup2(pipes[1], fd) == fd);
    bytes[0] = 7;
    bytes[63] = 23;
    CHECK(syscall(SYS_writev, fd, v, 2) == 65);
    CHECK(read(pipes[0], bytes, sizeof bytes) == 65);
    CHECK(bytes[0] == 7 && bytes[63] == 23 && bytes[64] == 7);
    CHECK(!close(fd) && !close(pipes[0]) && !close(pipes[1]));
    CHECK(!munmap(v, 4096));
    for (int s = 0; s < 5; ++s) printf("VECTOR-NS %lld\n", (long long)samples[s]);
    puts("UTD-VECTOR-INPUT-PASS");
    return 0;
}
