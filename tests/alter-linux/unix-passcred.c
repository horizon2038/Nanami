/* Freestanding Linux x86-64 socketpair regression. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
#define CALL(n,a,b,c) linux_call(n,(word)(a),(word)(b),(word)(c),0,0,0)
#define CHECK(ok) do { if (!(ok)) return __LINE__; } while (0)
enum { WRITE = 1, CLOSE = 3, GETPID = 39, RECVMSG = 47, SOCKETPAIR = 53,
       SETSOCKOPT = 54, GETSOCKOPT = 55, FORK = 57, WAIT4 = 61, GETUID = 102,
       GETGID = 104, EXIT_GROUP = 231, SOL_SOCKET = 1, PASSCRED = 16 };
struct iov { char *base; word size; };
struct header { word name, namelen; struct iov *iov; word count; void *control; word size, flags; };
struct ancillary { word size; unsigned level, type, pid, uid, gid, pad; };
static const char pass[] = "UNIX-PASSCRED-PASS\n";

int test_main(void) {
    int fd[2], value = 1, length = 4;
    CHECK(linux_call(SOCKETPAIR, 1, 5, 0, (word)fd, 0, 0) == 0);
    CHECK(linux_call(SETSOCKOPT, fd[1], SOL_SOCKET, PASSCRED, (word)&value, 4, 0) == 0);
    value = 0;
    CHECK(linux_call(GETSOCKOPT, fd[1], SOL_SOCKET, PASSCRED, (word)&value, (word)&length, 0) == 0);
    CHECK(value == 1 && length == 4);
    long child = CALL(FORK, 0, 0, 0);
    CHECK(child >= 0);
    if (child == 0) {
        long sent = CALL(WRITE, fd[0], "x", 1);
        CALL(EXIT_GROUP, sent != 1, 0, 0);
        return 1;
    }
    int status = -1;
    CHECK(CALL(WAIT4, child, &status, 0) == child && status == 0);
    char byte = 0;
    struct iov io = { &byte, 1 };
    struct ancillary c = {0};
    struct header msg = {0, 0, &io, 1, &c, sizeof(c), 0};
    CHECK(CALL(RECVMSG, fd[1], &msg, 0) == 1 && byte == 'x');
    CHECK(msg.size == 32 && !(msg.flags & 8) && c.size == 28 && c.level == 1 && c.type == 2);
    CHECK(c.pid == (unsigned)child && c.pid != (unsigned)CALL(GETPID, 0, 0, 0));
    CHECK(c.uid == (unsigned)CALL(GETUID, 0, 0, 0) && c.gid == (unsigned)CALL(GETGID, 0, 0, 0));
    CHECK(CALL(CLOSE, fd[0], 0, 0) == 0 && CALL(CLOSE, fd[1], 0, 0) == 0);
    CHECK(CALL(WRITE, 1, pass, sizeof(pass) - 1) == sizeof(pass) - 1);
    return 0;
}
