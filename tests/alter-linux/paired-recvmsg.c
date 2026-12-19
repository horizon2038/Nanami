// Exercise the first multi-page copyout and immediate reuse by a VM peer.
#define _GNU_SOURCE
#include <errno.h>
#include <poll.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/eventfd.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/wait.h>
#include <unistd.h>

enum { BYTES = 56, ROUNDS = 256, SLOTS = 8, STRIDE = 16 };
#define CHECK(test) do { if (!(test)) { \
    fprintf(stderr, "paired-recvmsg line %d failed %s (errno %d)\n", __LINE__, #test, errno); \
    _exit(1); \
} } while (0)

static int channel, ready;
static size_t page;
static unsigned char *region;
static _Atomic unsigned delivered, checked;
// In heap mode the main thread supplies the first destination and the worker
// supplies the second. Each is freed by the other thread. The delivered and
// checked counters publish the pointer and the bytes in opposite directions.
static int heap;
static unsigned char *handoff;

static unsigned char *allocate_buffer(void) {
    unsigned char *p = malloc(BYTES + 2);
    CHECK(p != NULL);
    return p + 1;
}

static void fill(unsigned char *p, unsigned seq) {
    for (unsigned i = 0; i < BYTES; ++i)
        p[i] = (unsigned char)(seq * 29 + (seq >> 8) + i * 17);
}

static void sender(int fd) {
    for (unsigned round = 0; round < ROUNDS; ++round) {
        for (unsigned i = 0; i < 2; ++i) {
            unsigned char bytes[BYTES];
            fill(bytes, 2 * round + i);
            struct iovec vec = {bytes, sizeof(bytes)};
            struct msghdr msg = {.msg_iov = &vec, .msg_iovlen = 1};
            CHECK(sendmsg(fd, &msg, 0) == BYTES);
        }
        unsigned ack;
        CHECK(read(fd, &ack, sizeof(ack)) == sizeof(ack) && ack == round);
    }
    _exit(0);
}

static void *receiver(void *unused) {
    (void)unused;
    for (unsigned round = 0; round < ROUNDS; ++round) {
        // Different pages with equal low page-number bits compete for leases.
        unsigned char *base = region + (round % SLOTS) * STRIDE * page;
        struct msghdr *msg = (void *)(base + ((round & 1) ? page - 24 : 64));
        unsigned char *out = base + 3 * page + ((round & 2) ? page - 24 : 64);
        struct iovec vec = {out, BYTES};
        for (unsigned i = 0; i < 2; ++i) {
            struct pollfd p = {channel, POLLIN, 0};
            CHECK(poll(&p, 1, 10000) == 1 && (p.revents & POLLIN));
            CHECK(atomic_load(&checked) == round);
            if (heap) {
                out = i == 0 ? handoff : allocate_buffer();
                vec.iov_base = out;
            }
            memset(out - 1, 0xa5, BYTES + 2);
            *msg = (struct msghdr){.msg_iov = &vec, .msg_iovlen = 1, .msg_flags = -1};
            CHECK(recvmsg(channel, msg, MSG_DONTWAIT) == BYTES);
            CHECK(msg->msg_iov == &vec && msg->msg_iovlen == 1);
            CHECK(msg->msg_namelen == 0 && msg->msg_controllen == 0 && msg->msg_flags == 0);
            unsigned char expected[BYTES];
            fill(expected, 2 * round + i);
            CHECK(memcmp(out, expected, BYTES) == 0);
            CHECK(out[-1] == 0xa5 && out[BYTES] == 0xa5);
            if (heap && i == 0) free(out - 1);
        }
        CHECK(recvmsg(channel, msg, MSG_DONTWAIT) == -1 && errno == EAGAIN);
        if (heap) handoff = out;
        atomic_store(&delivered, round + 1);
        CHECK(eventfd_write(ready, 1) == 0);
        // The main thread acknowledges the pair only after checking the bytes.
    }
    return NULL;
}

int main(int argc, char **argv) {
    CHECK(argc == 1 || (argc == 2 && strcmp(argv[1], "--heap") == 0));
    heap = argc == 2;
    alarm(90);
    int pair[2];
    CHECK(socketpair(AF_UNIX, SOCK_SEQPACKET, 0, pair) == 0);
    pid_t child = fork();
    CHECK(child >= 0);
    if (!child) {
        CHECK(close(pair[0]) == 0);
        sender(pair[1]);
    }
    CHECK(close(pair[1]) == 0);
    channel = pair[0];
    ready = eventfd(0, EFD_CLOEXEC);
    CHECK(ready >= 0);
    long size = sysconf(_SC_PAGESIZE);
    CHECK(size >= 4096);
    page = (size_t)size;
    size_t length = SLOTS * STRIDE * page;
    region = mmap(NULL, length, PROT_READ | PROT_WRITE, MAP_ANONYMOUS | MAP_PRIVATE, -1, 0);
    CHECK(region != MAP_FAILED);
    memset(region, 0x77, length);
    if (heap) handoff = allocate_buffer();
    pthread_t worker;
    CHECK(pthread_create(&worker, NULL, receiver, NULL) == 0);
    for (unsigned round = 0; round < ROUNDS; ++round) {
        eventfd_t count;
        CHECK(eventfd_read(ready, &count) == 0 && count == 1);
        CHECK(atomic_load(&delivered) == round + 1);
        unsigned char expected[BYTES];
        fill(expected, 2 * round + 1);
        unsigned char *base = region + (round % SLOTS) * STRIDE * page;
        unsigned char *out = heap ? handoff : base + 3 * page + ((round & 2) ? page - 24 : 64);
        CHECK(memcmp(out, expected, BYTES) == 0);
        CHECK(out[-1] == 0xa5 && out[BYTES] == 0xa5);
        if (heap) {
            free(out - 1);
            if (round + 1 < ROUNDS) handoff = allocate_buffer();
        }
        atomic_store(&checked, round + 1);
        CHECK(write(channel, &round, sizeof(round)) == sizeof(round));
    }
    CHECK(pthread_join(worker, NULL) == 0);
    int status;
    CHECK(waitpid(child, &status, 0) == child && WIFEXITED(status) && WEXITSTATUS(status) == 0);
    CHECK(munmap(region, length) == 0 && close(channel) == 0 && close(ready) == 0);
    puts(heap ? "PAIRED-RECVMSG-HEAP-PASS" : "PAIRED-RECVMSG-PASS");
    return 0;
}
