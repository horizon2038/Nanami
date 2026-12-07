/* Real guest glibc: SIGEV_THREAD uses a helper TID and creates callback threads.
   Declarations avoid needing a Linux development sysroot on the macOS host. */
typedef unsigned long word;
typedef void *timer_id;
union value { int integer; void *pointer; };
struct event {
    union value value;
    int signal, notify;
    union {
        int padding[12];
        struct { void (*callback)(union value); void *attributes; } thread;
    } data;
};
struct timespec { long seconds, nanos; };
struct spec { struct timespec interval, value; };
struct pollfd { int fd; short events, revents; };
extern int timer_create(int, const struct event *, timer_id *);
extern int timer_settime(timer_id, int, const struct spec *, struct spec *);
extern int timer_gettime(timer_id, struct spec *);
extern int timer_getoverrun(timer_id);
extern int timer_delete(timer_id);
extern int pipe(int *);
extern long read(int, void *, word);
extern long write(int, const void *, word);
extern int close(int);
extern int poll(struct pollfd *, unsigned long, int);
extern int nanosleep(const struct timespec *, struct timespec *);
extern int sigemptyset(void *);
extern int sigaddset(void *, int);
extern int pthread_sigmask(int, const void *, void *);
extern int sigtimedwait(const void *, void *, const struct timespec *);
extern int fork(void);
extern int waitpid(int, int *, int);
extern void _exit(int);
extern int printf(const char *, ...);
extern int *__errno_location(void);
#define CHECK(test) do { if (!(test)) { printf("POSIX-TIMER-FAIL line=%d errno=%d\n", __LINE__, *__errno_location()); return __LINE__; } } while (0)
static int descriptors[2];
static void callback(union value value) {
    word token = (word)value.pointer;
    (void)write(descriptors[1], &token, sizeof(token));
}
static int receive(void) {
    struct pollfd readiness = { descriptors[0], 1, 0 };
    if (poll(&readiness, 1, 3000) != 1) { return 0; }
    word token = 0;
    return read(descriptors[0], &token, sizeof(token)) == sizeof(token)
        && token == 0x1234567887654321UL;
}
int main(void) {
    CHECK(sizeof(struct event) == 64);
    CHECK(pipe(descriptors) == 0);
    struct event thread = {0};
    thread.notify = 2; /* SIGEV_THREAD: translated by glibc, not by this fixture. */
    thread.value.pointer = (void *)0x1234567887654321UL;
    thread.data.thread.callback = callback;
    timer_id timer;
    CHECK(timer_create(1, &thread, &timer) == 0);
    struct spec arm = {{0, 0}, {0, 20 * 1000 * 1000}}, disarm = {{0, 0}, {0, 0}}, current;
    for (int attempt = 0; attempt < 16; ++attempt) {
        CHECK(timer_settime(timer, 0, &arm, 0) == 0);
        CHECK(receive());
        CHECK(timer_settime(timer, 0, &disarm, 0) == 0);
    }
    CHECK(timer_gettime(timer, &current) == 0);
    CHECK(current.value.seconds == 0 && current.value.nanos == 0);
    CHECK(timer_delete(timer) == 0);
    CHECK(close(descriptors[0]) == 0 && close(descriptors[1]) == 0);

    word mask[16] = {0};
    CHECK(sigemptyset(mask) == 0 && sigaddset(mask, 36) == 0);
    CHECK(pthread_sigmask(0, mask, 0) == 0);
    struct event signal = {0};
    signal.notify = 0;
    signal.signal = 36;
    signal.value.pointer = (void *)0x1234567887654321UL;
    CHECK(timer_create(1, &signal, &timer) == 0);
    arm.interval.nanos = 5 * 1000 * 1000;
    arm.value.nanos = 5 * 1000 * 1000;
    CHECK(timer_settime(timer, 0, &arm, 0) == 0);
    struct timespec sleep = {0, 80 * 1000 * 1000};
    CHECK(nanosleep(&sleep, 0) == 0);
    word info[16] = {0};
    struct timespec timeout = {1, 0};
    CHECK(sigtimedwait(mask, info, &timeout) == 36);
    CHECK(*(int *)((char *)info + 8) == -2); /* SI_TIMER */
    CHECK(info[3] == 0x1234567887654321UL);
    int overrun = *(int *)((char *)info + 20);
    CHECK(overrun >= 2 && timer_getoverrun(timer) == overrun);
    CHECK(timer_settime(timer, 0, &disarm, 0) == 0);
    int child = fork();
    CHECK(child >= 0);
    if (child == 0) {
        int invalid = timer_gettime(timer, &current);
        _exit(invalid == -1 && *__errno_location() == 22 ? 0 : 1);
    }
    int status = -1;
    CHECK(waitpid(child, &status, 0) == child && status == 0);
    CHECK(timer_delete(timer) == 0);
    CHECK(timer_gettime(timer, &current) == -1 && *__errno_location() == 22);
    printf("POSIX-TIMER-GLIBC-THREAD-SIGNAL-PASS\n");
    return 0;
}
