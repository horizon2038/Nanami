/* Freestanding Linux x86-64 fcntl regression. Link with signals-x86_64.S. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
extern void signal_restorer(void);

enum {
    READ = 0, WRITE = 1, OPEN = 2, CLOSE = 3, LSEEK = 8, SIGACTION = 13,
    PIPE = 22, DUP = 32, NANOSLEEP = 35, GETPID = 39, FORK = 57, WAIT4 = 61,
    KILL = 62, FCNTL = 72, LINK = 86, UNLINK = 87,
    F_GETLK = 5, F_SETLK = 6, F_SETLKW = 7, F_RDLCK = 0, F_WRLCK = 1, F_UNLCK = 2,
    F_OFD_GETLK = 36, F_OFD_SETLK = 37, F_OFD_SETLKW = 38,
    EINTR = 4, EBADF = 9, EAGAIN = 11, EFAULT = 14, EINVAL = 22
};
struct lock {
    short type, whence;
    long start, len;
    int pid;
};
_Static_assert(sizeof(struct lock) == 32, "Linux flock ABI");

#define CHECK(x) do { if (!(x)) return __LINE__; } while (0)
#ifndef LOCK_PATH
#define LOCK_PATH "/tmp/nanami-record-lock"
#endif
static const char path[] = LOCK_PATH;
static const char alias[] = LOCK_PATH ".link";
static const char marker[] = "RECORD-LOCKS-PASS\n";

static long call(long n, word a, word b, word c) {
    return linux_call(n, a, b, c, 0, 0, 0);
}

static long set(long fd, short type, long start, long len) {
    struct lock l = {type, 0, start, len, 0};
    return call(FCNTL, fd, F_SETLK, (word)&l);
}

static int reaped(long pid) {
    int status = -1;
    return pid > 0 && call(WAIT4, pid, (word)&status, 0) == pid && status == 0;
}

static volatile int delivered;
static void handler(int signo) { delivered = signo; }
static void delay(void) {
    word duration[] = {0, 50000000};
    call(NANOSLEEP, (word)duration, 0, 0);
}

static int wait_case(long fd, int mode) {
    int pipe[2];
    char byte = 'r';
    word action[] = {(word)handler, mode == 2 ? 0x14000000 : 0x04000000, (word)signal_restorer, 0};
    CHECK(linux_call(SIGACTION, 10, (word)action, 0, 8, 0, 0) == 0);
    CHECK(set(fd, F_WRLCK, 0, 0) == 0);
    CHECK(call(PIPE, (word)pipe, 0, 0) == 0);
    long child = call(FORK, 0, 0, 0);
    if (child == 0) {
        struct lock l = {F_WRLCK, 0, 0, 0, 0};
        CHECK(call(CLOSE, pipe[0], 0, 0) == 0);
        CHECK(set(fd, F_WRLCK, 0, 1) == -EAGAIN);
        CHECK(call(WRITE, pipe[1], (word)&byte, 1) == 1);
        CHECK(call(FCNTL, fd, F_SETLKW, (word)&l) == (mode == 1 ? -EINTR : 0));
        CHECK(delivered == (mode ? 10 : 0));
        return 0; /* Exit with the acquired lock held. */
    }
    CHECK(child > 0 && call(CLOSE, pipe[1], 0, 0) == 0);
    CHECK(call(READ, pipe[0], (word)&byte, 1) == 1);
    delay();
    if (mode) {
        CHECK(call(KILL, child, 10, 0) == 0);
        delay();
    }
    if (mode == 1) CHECK(reaped(child));
    CHECK(set(fd, F_UNLCK, 0, 0) == 0);
    if (mode != 1) CHECK(reaped(child));
    CHECK(call(CLOSE, pipe[0], 0, 0) == 0);
    CHECK(set(fd, F_WRLCK, 0, 0) == 0);
    return set(fd, F_UNLCK, 0, 0) != 0;
}

int test_main(void) {
    long parent = call(GETPID, 0, 0, 0);
    long fd = call(OPEN, (word)path, 2 | 64 | 128, 0600);
    CHECK(fd >= 0 && call(LINK, (word)path, (word)alias, 0) == 0);
    long same = call(OPEN, (word)alias, 2, 0);
    long ro = call(OPEN, (word)alias, 0, 0);
    CHECK(same >= 0 && ro >= 0);
    CHECK(set(ro, F_WRLCK, 0, 0) == -EBADF);
    CHECK(set(fd, F_WRLCK, -1, 4) == -EINVAL);
    CHECK(call(FCNTL, fd, F_SETLK, 0) == -EFAULT);
    CHECK(call(WRITE, fd, (word)"12345678", 8) == 8);
    struct lock end = {F_WRLCK, 2, 0, -8, 0};
    CHECK(call(FCNTL, fd, F_SETLK, (word)&end) == 0);
    struct lock cur = {F_RDLCK, 1, -6, 3, 0};
    CHECK(call(FCNTL, fd, F_SETLK, (word)&cur) == 0);
    CHECK(call(LSEEK, fd, 0, 1) == 8);
    CHECK(set(same, F_UNLCK, 5, 1) == 0);
    struct lock own = {F_WRLCK, 0, 0, 0, 0};
    CHECK(call(FCNTL, same, F_GETLK, (word)&own) == 0 && own.type == F_UNLCK);
    long child = call(FORK, 0, 0, 0);
    if (child == 0) {
        struct lock query = {F_WRLCK, 0, 3, 1, 0};
        CHECK(call(FCNTL, same, F_GETLK, (word)&query) == 0);
        CHECK(query.type == F_RDLCK && query.pid == parent && query.whence == 0);
        CHECK(query.start == 2 && query.len == 3);
        CHECK(set(fd, F_WRLCK, 0, 0) == -EAGAIN);
        CHECK(set(same, F_RDLCK, 2, 3) == 0);
        CHECK(set(fd, F_WRLCK, 5, 1) == 0);
        CHECK(set(fd, F_RDLCK, 6, 1) == -EAGAIN);
        return 0;
    }
    CHECK(reaped(child));
    /* Even closing an independent read-only alias releases our locks. */
    CHECK(call(CLOSE, ro, 0, 0) == 0);
    child = call(FORK, 0, 0, 0);
    if (child == 0) return set(same, F_WRLCK, 0, 0) != 0;
    CHECK(reaped(child));
    long duplicate = call(DUP, fd, 0, 0);
    CHECK(duplicate >= 0 && set(fd, F_WRLCK, 0, 0) == 0);
    CHECK(call(CLOSE, duplicate, 0, 0) == 0);
    child = call(FORK, 0, 0, 0);
    if (child == 0) return set(same, F_WRLCK, 0, 0) != 0;
    CHECK(reaped(child));
    for (int mode = 0; mode <= 2; ++mode) {
        int result = wait_case(fd, mode);
        if (result || call(GETPID, 0, 0, 0) != parent) return result;
    }
    /* Duplicate before acquisition. A POSIX owner conflicts even in this
     * process, and independent opens conflict through either hard link. */
    duplicate = call(DUP, fd, 0, 0);
    CHECK(duplicate >= 0);
    struct lock ofd = {F_WRLCK, 0, 0, 0, 1};
    CHECK(call(FCNTL, fd, F_OFD_SETLK, (word)&ofd) == -EINVAL);
    ofd.pid = 0;
    CHECK(call(FCNTL, fd, F_OFD_SETLKW, (word)&ofd) == 0);
    CHECK(set(fd, F_WRLCK, 1, 2) == -EAGAIN);
    CHECK(call(FCNTL, same, F_OFD_SETLK, (word)&ofd) == -EAGAIN);
    struct lock query = ofd;
    CHECK(call(FCNTL, same, F_GETLK, (word)&query) == 0 && query.pid == -1);
    query = ofd;
    CHECK(call(FCNTL, duplicate, F_OFD_GETLK, (word)&query) == 0 && query.type == F_UNLCK);
    CHECK(call(CLOSE, fd, 0, 0) == 0);
    fd = call(OPEN, (word)path, 2, 0);
    CHECK(fd >= 0 && call(FCNTL, fd, F_OFD_SETLK, (word)&ofd) == -EAGAIN);
    child = call(FORK, 0, 0, 0);
    if (child == 0) {
        struct lock hole = {F_UNLCK, 0, 1, 2, 0};
        CHECK(call(FCNTL, duplicate, F_OFD_SETLK, (word)&hole) == 0);
        return 0;
    }
    CHECK(reaped(child));
    CHECK(set(same, F_WRLCK, 1, 2) == 0 && set(same, F_WRLCK, 3, 1) == -EAGAIN);
    CHECK(set(same, F_UNLCK, 1, 2) == 0);
    child = call(FORK, 0, 0, 0);
    if (child == 0) {
        CHECK(call(CLOSE, duplicate, 0, 0) == 0);
        CHECK(call(FCNTL, same, F_OFD_SETLKW, (word)&ofd) == 0);
        return 0;
    }
    CHECK(child > 0);
    delay();
    CHECK(call(CLOSE, duplicate, 0, 0) == 0 && reaped(child));
    CHECK(call(FCNTL, fd, F_OFD_SETLK, (word)&ofd) == -EAGAIN);
    CHECK(call(CLOSE, same, 0, 0) == 0);
    CHECK(set(fd, F_WRLCK, 0, 0) == 0 && call(CLOSE, fd, 0, 0) == 0);
    CHECK(call(UNLINK, (word)alias, 0, 0) == 0 && call(UNLINK, (word)path, 0, 0) == 0);
    CHECK(call(WRITE, 1, (word)marker, sizeof(marker) - 1) == sizeof(marker) - 1);
    return 0;
}
