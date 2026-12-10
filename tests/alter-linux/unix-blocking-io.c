/* Real x86-64 traps: blocking UNIX I/O, without an explicit poll beforehand. */
struct timespec { long seconds, nanoseconds; };
struct iovec { void *base; unsigned long length; };
struct message {
    void *name;
    unsigned name_length, padding;
    struct iovec *vectors;
    unsigned long count;
    void *control;
    unsigned long control_length;
    unsigned flags, tail;
};
static long sc(long number, long a, long b, long c, long d, long e, long f) {
    register long r10 __asm__("r10") = d;
    register long r8 __asm__("r8") = e;
    register long r9 __asm__("r9") = f;
    long result;
    __asm__ volatile("syscall" : "=a"(result) : "a"(number), "D"(a), "S"(b), "d"(c),
        "r"(r10), "r"(r8), "r"(r9) : "rcx", "r11", "memory");
    return result;
}
#define S(n,a,b,c) sc(n,(long)(a),(long)(b),(long)(c),0,0,0)
#define CHECK(value) do { if (!(value)) { return __LINE__; } } while (0)
static int delay(void) {
    struct timespec value = {0, 15000000};
    return S(35, &value, 0, 0) == 0;
}
static int reaped(long pid) {
    int status = -1;
    return sc(61, pid, (long)&status, 0, 0, 0, 0) == pid && status == 0;
}
static int receive_paths(void) {
    int pair[2];
    CHECK(sc(53, 1, 1, 0, (long)pair, 0, 0) == 0);
    long child = S(57, 0, 0, 0);
    CHECK(child >= 0);
    if (child == 0) {
        CHECK(S(3, pair[0], 0, 0) == 0);
        for (int index = 0; index < 12; ++index) {
            char command;
            CHECK(S(0, pair[1], &command, 1) == 1 && command == 'r');
            CHECK(delay() && S(1, pair[1], "12345678", 8) == 8);
        }
        S(60, 0, 0, 0);
        __builtin_unreachable();
    }
    CHECK(S(3, pair[1], 0, 0) == 0);
    for (int index = 0; index < 12; ++index) {
        CHECK(S(1, pair[0], "r", 1) == 1);
        char bytes[8] = {0};
        struct iovec vectors[2] = {{bytes, 3}, {bytes + 3, 5}};
        struct message message = {0, 0, 0, vectors, 2, 0, 0, 0, 0};
        long received;
        switch (index % 4) {
            case 0: received = S(0, pair[0], bytes, 8); break;
            case 1: received = S(19, pair[0], vectors, 2); break;
            case 2: received = sc(45, pair[0], (long)bytes, 8, 0, 0, 0); break;
            default: received = S(47, pair[0], &message, 0); break;
        }
        CHECK(received == 8);
        for (int offset = 0; offset < 8; ++offset) { CHECK(bytes[offset] == '1' + offset); }
        CHECK(message.flags == 0);
    }
    CHECK(reaped(child));
    char byte;
    CHECK(S(0, pair[0], &byte, 1) == 0);
    CHECK(sc(44, pair[0], (long)"x", 1, 0x4000, 0, 0) == -32);
    CHECK(S(3, pair[0], 0, 0) == 0);
    return 0;
}
static int full_writer(void) {
    int pair[2];
    CHECK(sc(53, 1, 1, 0, (long)pair, 0, 0) == 0);
    static char bytes[512];
    unsigned long filled = 0;
    for (;;) {
        /* Discover actual backpressure, not a provider-specific buffer size. */
        long sent = sc(44, pair[0], (long)bytes, sizeof(bytes), 0x4040, 0, 0);
        if (sent == -11) { break; }
        CHECK(sent > 0 && (unsigned long)sent <= sizeof(bytes));
        filled += (unsigned long)sent;
        CHECK(filled <= 2 * 1024 * 1024);
    }
    CHECK(filled != 0);
    long child = S(57, 0, 0, 0);
    CHECK(child >= 0);
    if (child == 0) {
        CHECK(S(3, pair[0], 0, 0) == 0 && delay());
        unsigned long drained = 0;
        while (drained < filled) {
            unsigned long count = filled - drained;
            if (count > sizeof(bytes)) { count = sizeof(bytes); }
            long received = S(0, pair[1], bytes, count);
            CHECK(received > 0 && (unsigned long)received <= count);
            drained += (unsigned long)received;
        }
        char byte;
        CHECK(S(0, pair[1], &byte, 1) == 1 && byte == 'w');
        S(60, 0, 0, 0);
        __builtin_unreachable();
    }
    CHECK(S(3, pair[1], 0, 0) == 0);
    CHECK(S(1, pair[0], "w", 1) == 1);
    CHECK(reaped(child));
    CHECK(S(3, pair[0], 0, 0) == 0);
    return 0;
}
long test_main(void) {
    int result = receive_paths();
    if (result == 0) { result = full_writer(); }
    if (result == 0) {
        static const char done[] = "UNIX-BLOCKING-IO-PASS\n";
        S(1, 1, done, sizeof(done) - 1);
    }
    return result;
}
__asm__(".global _start\n_start:\nxor %ebp,%ebp\nand $-16,%rsp\ncall test_main\n"
    "mov %rax,%rdi\nmov $60,%eax\nsyscall\nud2\n");
