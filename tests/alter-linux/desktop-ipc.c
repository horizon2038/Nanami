/* Fixed-work Linux LP64 regression and timing probe. Run in a fresh desktop. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/uio.h>
#include <time.h>
#include <unistd.h>

enum { PAGE = 4096, BATCH = 64, ROUNDS = 8, MAPS = 16, SAMPLES = 5 };

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "desktop-ipc line %d failed %s (errno %d)\n", __LINE__, #expr, errno); \
    exit(1); \
} } while (0)

static uint64_t now(void) {
    struct timespec stamp;
    CHECK(clock_gettime(CLOCK_MONOTONIC, &stamp) == 0);
    return (uint64_t)stamp.tv_sec * 1000000000 + stamp.tv_nsec;
}

struct sample {
    uint64_t remap, empty, poll, writev, receive;
};

static void check_faults(int sender, int receiver) {
    unsigned char *pages = mmap(NULL, PAGE * 2, PROT_READ | PROT_WRITE,
                                MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    CHECK(pages != MAP_FAILED);
    struct pollfd *polls = (void *)(pages + PAGE - sizeof(*polls));
    polls[0] = (struct pollfd){ .fd = receiver, .events = POLLIN };
    polls[1] = (struct pollfd){ .fd = -1 };
    CHECK(poll(polls, 2, 0) == 0);
    CHECK(mprotect(pages + PAGE, PAGE, PROT_NONE) == 0);
    CHECK(poll(polls, 2, 0) == -1 && errno == EFAULT);
    char byte = '!';
    struct iovec *invalid = (void *)(pages + PAGE);
    struct msghdr msg = { .msg_iov = invalid, .msg_iovlen = 1 };
    CHECK(recvmsg(receiver, &msg, MSG_DONTWAIT) == -1 && errno == EFAULT);
    CHECK(writev(sender, invalid, 1) == -1 && errno == EFAULT);
    CHECK(poll(polls, 1, 0) == 0);
    CHECK(mprotect(pages + PAGE, PAGE, PROT_READ | PROT_WRITE) == 0);
    *invalid = (struct iovec){ &byte, 1 };
    CHECK(writev(sender, invalid, 1) == 1);
    CHECK(poll(polls, 1, 0) == 1 && polls[0].revents == POLLIN);
    byte = 0;
    CHECK(recvmsg(receiver, &msg, MSG_DONTWAIT) == 1 && byte == '!');
    CHECK(munmap(pages, PAGE * 2) == 0);
}

/* Map a DSO like a loader and replace one file page privately. Neither the
 * live read-only mapping nor the next iteration may see the private write. */
static uint64_t remap(int fd, size_t length, const unsigned char *reference) {
    const size_t offset = (length / PAGE - 1) * PAGE;
    const unsigned char original = reference[offset];
    const uint64_t begin = now();
    for (int i = 0; i < MAPS; i++) {
        unsigned char *base = mmap(NULL, length, PROT_READ, MAP_PRIVATE, fd, 0);
        CHECK(base != MAP_FAILED);
        unsigned char *page = mmap(base + offset, PAGE, PROT_READ | PROT_WRITE,
                                   MAP_PRIVATE | MAP_FIXED, fd, offset);
        CHECK(page == base + offset && *page == original);
        *page ^= 0xff;
        CHECK(*page != original && reference[offset] == original);
        CHECK(munmap(base, length) == 0);
    }
    return now() - begin;
}

static struct sample measure(int sender, int receiver, int fd, size_t length,
                             const unsigned char *reference) {
    struct sample sample = { .remap = remap(fd, length, reference) };
    uint64_t received[2], index = 0, check = 0;
    struct iovec output[] = { { &index, sizeof(index) }, { &check, sizeof(check) } };
    struct iovec input = { received, sizeof(received) };
    struct msghdr msg = { .msg_iov = &input, .msg_iovlen = 1 };
    struct pollfd polls[] = { { receiver, POLLIN, 0 }, { -1, POLLIN, 0 } };
    uint64_t start = now();
    for (int i = 0; i < ROUNDS * BATCH; i++) {
        CHECK(recvmsg(receiver, &msg, MSG_DONTWAIT) == -1 && errno == EAGAIN);
    }
    sample.empty = now() - start;
    start = now();
    for (int i = 0; i < ROUNDS * BATCH; i++) {
        CHECK(poll(polls, 2, 0) == 0 && !polls[0].revents && !polls[1].revents);
    }
    sample.poll = now() - start;
    for (int round = 0; round < ROUNDS; round++) {
        start = now();
        for (int i = 0; i < BATCH; i++) {
            index = round * BATCH + i;
            check = ~index;
            CHECK(writev(sender, output, 2) == sizeof(received));
        }
        sample.writev += now() - start;
        start = now();
        for (int i = 0; i < BATCH; i++) {
            CHECK(recvmsg(receiver, &msg, MSG_DONTWAIT) == sizeof(received));
            CHECK(received[0] == (uint64_t)(round * BATCH + i) && received[1] == ~received[0]);
            CHECK(!msg.msg_flags && !msg.msg_controllen);
        }
        sample.receive += now() - start;
    }
    return sample;
}

int main(int argc, char **argv) {
    CHECK(argc <= 2 && sysconf(_SC_PAGESIZE) == PAGE);
    int fd = open(argc == 2 ? argv[1] : "/usr/lib/x86_64-linux-gnu/libc.so.6", O_RDONLY);
    struct stat st;
    CHECK(fd >= 0 && fstat(fd, &st) == 0 && st.st_size >= 2 * PAGE);
    size_t length = st.st_size;
    const unsigned char *reference = mmap(NULL, length, PROT_READ, MAP_PRIVATE, fd, 0);
    CHECK(reference != MAP_FAILED);
    int sockets[2];
    CHECK(socketpair(AF_UNIX, SOCK_STREAM | SOCK_NONBLOCK, 0, sockets) == 0);
    check_faults(sockets[0], sockets[1]);
    struct sample results[SAMPLES];
    for (int i = 0; i < SAMPLES; i++) {
        results[i] = measure(sockets[0], sockets[1], fd, length, reference);
    }
    CHECK(close(sockets[0]) == 0 && close(sockets[1]) == 0);
    CHECK(munmap((void *)reference, length) == 0 && close(fd) == 0);
    for (int i = 0; i < SAMPLES; i++) {
        const struct sample *s = &results[i];
        printf("DESKTOP-IPC-NS mmap-%d=%lu empty-%d=%lu poll-%d=%lu writev-%d=%lu recvmsg-%d=%lu\n",
               MAPS, s->remap, ROUNDS * BATCH, s->empty, ROUNDS * BATCH, s->poll,
               ROUNDS * BATCH, s->writev, ROUNDS * BATCH, s->receive);
    }
    puts("DESKTOP-IPC-PASS");
    return 0;
}
