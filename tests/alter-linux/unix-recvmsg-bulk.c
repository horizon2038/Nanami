/* Exercise repeated checked copyout into more pages than the local window. */
#define _GNU_SOURCE
#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>

enum { BYTES = 32768, SLOTS = 12, STRIDE = BYTES + 4096, SAMPLES = 5 };
#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "unix-recvmsg-bulk line %d (errno %d)\n", __LINE__, errno); \
    return 1; \
} } while (0)

static uint64_t ns(struct timespec t) {
    return (uint64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

int main(void) {
    int fd[2];
    unsigned char input[BYTES];
    unsigned char *memory = mmap(NULL, SLOTS * STRIDE, PROT_READ | PROT_WRITE,
                                 MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    CHECK(memory != MAP_FAILED);
    CHECK(socketpair(AF_UNIX, SOCK_STREAM, 0, fd) == 0);
    for (size_t i = 0; i < BYTES; i++) input[i] = (unsigned char)(i ^ (i >> 12));
    CHECK(write(fd[0], input, BYTES) == BYTES);
    struct iovec iov = { .iov_len = BYTES };
    struct msghdr msg = { .msg_iov = &iov, .msg_iovlen = 1 };
    uint64_t elapsed[SAMPLES];
    for (int sample = 0; sample < SAMPLES; ++sample) {
        memset(memory, 0xdb, SLOTS * STRIDE);
        struct timespec start, end;
        CHECK(clock_gettime(CLOCK_MONOTONIC, &start) == 0);
        for (int i = 0; i < SLOTS; ++i) {
            iov.iov_base = memory + i * STRIDE + 1;
            CHECK(recvmsg(fd[1], &msg, MSG_PEEK | MSG_DONTWAIT) == BYTES);
            CHECK(msg.msg_flags == 0);
        }
        CHECK(clock_gettime(CLOCK_MONOTONIC, &end) == 0);
        elapsed[sample] = ns(end) - ns(start);
        for (int i = 0; i < SLOTS; ++i) {
            unsigned char *slot = memory + i * STRIDE;
            CHECK(slot[0] == 0xdb && slot[BYTES + 1] == 0xdb);
            CHECK(memcmp(slot + 1, input, BYTES) == 0);
        }
    }
    iov.iov_base = memory;
    CHECK(recvmsg(fd[1], &msg, 0) == BYTES && !memcmp(memory, input, BYTES));
    CHECK(recvmsg(fd[1], &msg, MSG_DONTWAIT) == -1 && errno == EAGAIN);
    CHECK(!close(fd[0]) && !close(fd[1]));
    CHECK(!munmap(memory, SLOTS * STRIDE));
    for (int i = 0; i < SAMPLES; ++i)
        printf("UNIX-BULK-NS %llu\n", (unsigned long long)elapsed[i]);
    puts("UNIX-RECVMSG-BULK-PASS");
    return 0;
}
