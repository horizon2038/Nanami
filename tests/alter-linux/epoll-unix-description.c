/* Real x86-64 traps: epoll follows live UNIX descriptions, not FD owners. */
typedef unsigned long word;
struct event { unsigned events; unsigned long data; } __attribute__((packed));
struct iovec { void *base; word len; };
struct message {
    void *name; unsigned name_len, pad; struct iovec *iov; word count;
    void *control; word control_len; unsigned flags, tail;
};
struct control { word len; unsigned level, type; int fd, pad; };
_Static_assert(sizeof(struct event) == 12, "x86 epoll_event");
_Static_assert(sizeof(struct message) == 56, "LP64 msghdr");
_Static_assert(sizeof(struct control) == 24, "aligned ancillary storage");
static long sc(long n, long a, long b, long c, long d, long e, long f) {
    register long r10 __asm__("r10") = d;
    register long r8 __asm__("r8") = e;
    register long r9 __asm__("r9") = f;
    long result;
    __asm__ volatile("syscall" : "=a"(result) : "a"(n), "D"(a), "S"(b), "d"(c),
        "r"(r10), "r"(r8), "r"(r9) : "rcx", "r11", "memory");
    return result;
}
#define s3(n,a,b,c) sc(n,(long)(a),(long)(b),(long)(c),0,0,0)
#define CHECK(x) do { if (!(x)) { return __LINE__; } } while (0)
static int pair(int fds[2]) { return sc(53,1,1|0x800,0,(long)fds,0,0) == 0; }
static int close_fd(int fd) { return s3(3,fd,0,0) == 0; }
static long wait_event(int ep, struct event *out) { return sc(232,ep,(long)out,1,0,0,0); }
static long watch(int ep, int op, int fd, unsigned flags, word data) {
    struct event event = {flags, data};
    return sc(233,ep,op,fd,(long)&event,0,0);
}
static long pass_fd(int socket, int fd) {
    char byte = 'f';
    struct iovec iov = {&byte,1};
    struct control control = {20,1,1,fd,0};
    struct message msg = {0,0,0,&iov,1,&control,sizeof(control),0,0};
    return s3(46,socket,&msg,0);
}
static int receive_fd(int socket) {
    char byte = 0;
    struct iovec iov = {&byte,1};
    struct control control = {0,0,0,-1,0};
    struct message msg = {0,0,0,&iov,1,&control,sizeof(control),0,0};
    if (s3(47,socket,&msg,0) != 1 || byte != 'f' || control.len != 20
        || control.level != 1 || control.type != 1 || msg.flags != 0) { return -1; }
    return control.fd;
}
static int duplicate_and_reuse(unsigned mask) {
    int target[2];
    CHECK(pair(target));
    int ep = (int)s3(291,0,0,0);
    CHECK(ep >= 0 && watch(ep,1,target[0],1,17) == 0);
    if (mask) { CHECK(watch(ep,3,target[0],(1U<<31)|mask,17) == 0); }
    int duplicate = (int)s3(32,target[0],0,0);
    CHECK(duplicate >= 0 && close_fd(target[0]));
    int replacement = (int)s3(290,1,0,0);
    CHECK(replacement == target[0]);
    struct event event = {0};
    CHECK(wait_event(ep,&event) == 0);
    CHECK(s3(1,target[1],"d",1) == 1);
    unsigned expected = mask ? mask : 1;
    CHECK(wait_event(ep,&event) == 1 && event.events == expected && event.data == 17);
    if (mask) {
        // With unread data, only the next send can set a new edge.
        CHECK(wait_event(ep,&event) == 0);
        CHECK(s3(1,target[1],"e",1) == 1);
        CHECK(wait_event(ep,&event) == 1 && event.events == mask && event.data == 17);
        CHECK(wait_event(ep,&event) == 0);
    }
    char byte = 0;
    CHECK(s3(0,duplicate,&byte,1) == 1 && byte == 'd');
    if (mask) { CHECK(s3(0,duplicate,&byte,1) == 1 && byte == 'e'); }
    CHECK(close_fd(duplicate));
    CHECK(wait_event(ep,&event) == 0);
    CHECK(close_fd(replacement) && close_fd(target[1]) && close_fd(ep));
    return 0;
}
static int change_direction(void) {
    int target[2];
    CHECK(pair(target));
    int ep = (int)s3(291,0,0,0);
    CHECK(ep >= 0 && watch(ep,1,target[0],(1U<<31)|1,8) == 0);
    static char buf[4096];
    long total = 0, n;
    while ((n = s3(1,target[0],buf,sizeof(buf))) > 0) { total += n; }
    CHECK(total > 0 && n == -11);
    // MOD must record WRNORM even if the only earlier edge was for IN.
    CHECK(watch(ep,3,target[0],(1U<<31)|0x100,9) == 0);
    struct event event = {0};
    CHECK(wait_event(ep,&event) == 0);
    while (total > 0) {
        n = s3(0,target[1],buf,sizeof(buf));
        CHECK(n > 0 && n <= total);
        total -= n;
    }
    CHECK(wait_event(ep,&event) == 1 && event.events == 0x100 && event.data == 9);
    CHECK(wait_event(ep,&event) == 0);
    CHECK(close_fd(target[0]) && close_fd(target[1]) && close_fd(ep));
    return 0;
}
static int inflight(unsigned flags) {
    int target[2], carrier[2];
    CHECK(pair(target) && pair(carrier));
    int ep = (int)s3(291,0,0,0);
    CHECK(ep >= 0 && watch(ep,1,target[0],flags|1,99) == 0);
    CHECK(pass_fd(carrier[0],target[0]) == 1 && close_fd(target[0]));
    int replacement = (int)s3(290,1,0,0);
    CHECK(replacement == target[0]);
    // No task has the watched endpoint in an FD slot: only the queued right
    // retains it. The unrelated replacement is ready but not registered.
    struct event event = {0};
    CHECK(wait_event(ep,&event) == 0);
    CHECK(s3(1,target[1],"r",1) == 1);
    CHECK(wait_event(ep,&event) == 1 && event.events == 1 && event.data == 99);
    long repeated = 0;
    if (flags == 0) { repeated = 1; }
    CHECK(wait_event(ep,&event) == repeated);
    int received = receive_fd(carrier[1]);
    CHECK(received >= 0 && received != replacement);
    char byte = 0;
    CHECK(s3(0,received,&byte,1) == 1 && byte == 'r');
    CHECK(s3(33,received,target[0],0) == target[0] && close_fd(received));
    CHECK(watch(ep,3,target[0],flags|1,100) == 0);
    CHECK(s3(1,target[1],"s",1) == 1);
    CHECK(wait_event(ep,&event) == 1 && event.events == 1 && event.data == 100);
    CHECK(s3(0,target[0],&byte,1) == 1 && byte == 's');
    CHECK(close_fd(target[0]) && wait_event(ep,&event) == 0);
    CHECK(close_fd(target[1]) && close_fd(carrier[0]) && close_fd(carrier[1]) && close_fd(ep));
    return 0;
}
static int discard_inflight(void) {
    int target[2], carrier[2];
    CHECK(pair(target) && pair(carrier));
    int ep = (int)s3(291,0,0,0);
    CHECK(ep >= 0 && watch(ep,1,target[0],1,77) == 0);
    CHECK(pass_fd(carrier[0],target[0]) == 1 && close_fd(target[0]));
    CHECK(s3(1,target[1],"q",1) == 1);
    struct event event = {0};
    CHECK(wait_event(ep,&event) == 1 && event.data == 77);
    // Dropping the unread carrier must release its last ancillary reference,
    // collect the watched endpoint and remove the registration, not leak it.
    CHECK(close_fd(carrier[1]) && wait_event(ep,&event) == 0);
    CHECK(close_fd(carrier[0]) && close_fd(target[1]) && close_fd(ep));
    return 0;
}
long test_main(void) {
    int result = duplicate_and_reuse(0);
    if (result == 0) { result = duplicate_and_reuse(1); }
    if (result == 0) { result = duplicate_and_reuse(0x40); }
    if (result == 0) { result = change_direction(); }
    if (result == 0) {
        static const unsigned modes[] = {0,1U<<31,(1U<<31)|(1U<<30)};
        for (word mode = 0; mode < sizeof(modes)/sizeof(modes[0]); ++mode) {
            result = inflight(modes[mode]);
            if (result != 0) { break; }
        }
    }
    if (result == 0) { result = discard_inflight(); }
    if (result == 0) {
        static const char done[] = "EPOLL-UNIX-DESCRIPTION-PASS\n";
        s3(1,1,done,sizeof(done)-1);
    }
    return result;
}
__asm__(".global _start\n_start:\nxor %ebp,%ebp\nand $-16,%rsp\ncall test_main\nmov %rax,%rdi\nmov $60,%eax\nsyscall\nud2\n");
