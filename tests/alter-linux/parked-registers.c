/* Linux ABI functional regression; no timings used as performance results. */
#include <pthread.h>
#include <sys/socket.h>

typedef unsigned long word;
struct pollfd { int fd; short events, revents; };
struct epoll_event { unsigned int events; word data; } __attribute__((packed));
extern int timerfd_create(int, int);
extern int timerfd_settime(int, int, const struct itimerspec *, struct itimerspec *);
extern int epoll_create1(int);
extern int epoll_ctl(int, int, int, struct epoll_event *);
extern int pipe(int *);
extern int close(int);
extern long read(int, void *, word);
extern long write(int, const void *, word);
extern int fork(void);
extern int getpid(void);
extern int kill(int, int);
extern int waitpid(int, int *, int);
extern void _exit(int);
extern long syscall(long, ...);
extern int printf(const char *, ...);
extern int *__errno_location(void);
extern long checked_parked_call(long, word, word, word, word, word *);
extern void saved_poll_restorer(void);
#define CHECK(test) do { if (!(test)) { printf("SAVED-POLL-FAIL line=%d errno=%d\n", __LINE__, *__errno_location()); return __LINE__; } } while (0)
static volatile int signals;
static void handler(int signal) { if (signal == 10) { ++signals; } }
static int checked(long number, word a, word b, word c, word d, long expected) {
    word output[13] = {0};
    if (checked_parked_call(number, a, b, c, d, output) != expected) { return 0; }
    const word wanted[13] = { (word)expected, 0x11223344, 0x22334455,
        0x33445566, 0x44556677, 0x55667788, 0x66778899,
        a, b, c, 0x778899aa, 0x8899aabb, d };
    for (unsigned int i = 0; i < 13; ++i) {
        if (output[i] != wanted[i]) {
            printf("SAVED-POLL-REG-MISMATCH call=%ld index=%u actual=%lx expected=%lx\n", number, i, output[i], wanted[i]);
            return 0;
        }
    }
    return 1;
}
static void delay(void) {
    struct timespec time = {0, 20000000};
    (void)nanosleep(&time, 0);
}
static int child_status(int child) {
    int status = -1;
    return waitpid(child, &status, 0) == child && status == 0;
}
enum { SOCKET_ROUNDS = 32 };

/* One message per poll. Acknowledge it before scheduling the next wake. */
static void *socket_writer(void *arg) {
    const int fd = *(const int *)arg;
    for (unsigned char i = 0; i < SOCKET_ROUNDS; ++i) {
        unsigned char ack;
        delay();
        if (write(fd, &i, 1) != 1 || read(fd, &ack, 1) != 1 || ack != i) return arg;
    }
    return 0;
}

int main(void) {
    CHECK(sizeof(struct epoll_event) == 12);
    const int pid = getpid();
    printf("SAVED-POLL-REGISTERS-PID=%d\n", pid);
    int timer = timerfd_create(1, 0);
    CHECK(timer >= 0);
    int epoll = epoll_create1(0);
    CHECK(epoll >= 0);
    struct epoll_event event = {1, 0x123456789abcdefUL};
    CHECK(epoll_ctl(epoll, 1, timer, &event) == 0);
    struct itimerspec arm = {{0, 0}, {0, 80000000}};
    for (int attempt = 0; attempt < 6; ++attempt) {
        struct pollfd ready = {timer, 1, 0};
        CHECK(timerfd_settime(timer, 0, &arm, 0) == 0);
        CHECK(checked(7, (word)&ready, 1, 5000, 0xabc, 1));
        CHECK(ready.revents == 1);
        word expirations = 0;
        CHECK(read(timer, &expirations, sizeof(expirations)) == sizeof(expirations) && expirations != 0);
        struct epoll_event output = {0, 0};
        CHECK(timerfd_settime(timer, 0, &arm, 0) == 0);
        CHECK(checked(232, epoll, (word)&output, 1, 5000, 1));
        CHECK(output.events == 1 && output.data == event.data);
        CHECK(read(timer, &expirations, sizeof(expirations)) == sizeof(expirations) && expirations != 0);
    }
    struct { word handler, flags, restorer, mask; } action = {
        (word)handler, 0x04000000 | 0x10000000, (word)saved_poll_restorer, 0
    };
    CHECK(syscall(13, 10, &action, 0, 8) == 0);
    int descriptors[2];
    CHECK(pipe(descriptors) == 0);
    int child = fork();
    CHECK(child >= 0);
    if (child == 0) { delay(); (void)kill(pid, 10); _exit(0); }
    struct pollfd ready = {descriptors[0], 1, 0};
    CHECK(checked(7, (word)&ready, 1, 5000, 0xabc, -4));
    CHECK(signals == 1 && child_status(child));
    child = fork();
    CHECK(child >= 0);
    if (child == 0) {
        delay();
        (void)kill(pid, 19);
        delay();
        (void)kill(pid, 18);
        (void)write(descriptors[1], "x", 1);
        _exit(0);
    }
    ready.revents = 0;
    CHECK(checked(7, (word)&ready, 1, 5000, 0xabc, 1));
    CHECK(ready.revents == 1 && child_status(child));
    CHECK(close(descriptors[0]) == 0 && close(descriptors[1]) == 0);
    CHECK(close(timer) == 0 && close(epoll) == 0);
    int pair[2];
    pthread_t writer;
    CHECK(socketpair(AF_UNIX, SOCK_STREAM, 0, pair) == 0);
    CHECK(pthread_create(&writer, 0, socket_writer, &pair[1]) == 0);
    for (unsigned char i = 0; i < SOCKET_ROUNDS; ++i) {
        unsigned char byte;
        struct pollfd incoming = {pair[0], 1, 0};
        CHECK(checked(7, (word)&incoming, 1, 5000, 0xabc, 1));
        CHECK(incoming.revents == 1 && read(pair[0], &byte, 1) == 1 && byte == i);
        CHECK(write(pair[0], &byte, 1) == 1);
    }
    void *result;
    CHECK(pthread_join(writer, &result) == 0 && result == 0);
    CHECK(close(pair[0]) == 0 && close(pair[1]) == 0);
    printf("SOCKET-POLL-REGISTERS-PASS rounds=%d\n", SOCKET_ROUNDS);
    printf("SAVED-POLL-REGISTERS-PASS\n");
    return 0;
}
