/* Freestanding x86-64. A VM peer changes the input descriptors while the
 * receiving thread sleeps. Both the header and payload live in shared RAM. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
extern long thread_start(word, word, word, word, word, int (*)(void));
#define CALL(n,a,b,c,d) linux_call(n,(word)(a),(word)(b),(word)(c),(word)(d),0,0)
#define CHECK(ok) do { if (!(ok)) return __LINE__; } while (0)
struct iov { char *base; word size; };
struct header {
    word name, namelen;
    struct iov *vectors;
    word count, control, size, flags;
};
static int fd[2];
static int tid, ready;
static unsigned char tls[512] __attribute__((aligned(16)));
static char data[4], redirected[4];
static struct iov vectors[2];
static struct header header;
static long result;
static const long timeout[] = { 5, 0 };

static int receiver(void) {
    __atomic_store_n(&ready, 1, __ATOMIC_RELEASE);
    result = CALL(47, fd[1], &header, 0, 0);
    return 0;
}

int test_main(void) {
    const long delay[] = { 0, 100000000 };
    const char pass[] = "UNIX-RECVMSG-WAIT-PASS\n";
    long stack = linux_call(9, 0, 65536, 3, 0x22, (word)-1, 0);
    CHECK(stack > 0);
    for (int count = 1; count <= 2; ++count) {
        CHECK(CALL(53, 1, 1, 0, fd) == 0);
        data[0] = data[3] = 0;
        vectors[0] = (struct iov){ data, 4 / count };
        vectors[1] = (struct iov){ data + 2, 2 };
        header = (struct header){ .vectors = vectors, .count = count };
        ready = 0;
        CHECK(thread_start(0x13d0f00, stack + 65536, (word)&tid, (word)&tid,
                           (word)tls, receiver) > 0);
        while (!__atomic_load_n(&ready, __ATOMIC_ACQUIRE)) CALL(24, 0, 0, 0, 0);
        CHECK(CALL(35, delay, 0, 0, 0) == 0);
        vectors[0].base = redirected;
        header.vectors = 0;
        CHECK(CALL(1, fd[0], "test", 4, 0) == 4);
        for (;;) {
            int observed = __atomic_load_n(&tid, __ATOMIC_ACQUIRE);
            if (!observed) break;
            long rc = CALL(202, &tid, 0, observed, timeout);
            CHECK(rc == 0 || rc == -11);
        }
        CHECK(result == 4 && !redirected[0] && !header.vectors);
        CHECK(data[0] == 't' && data[1] == 'e' && data[2] == 's' && data[3] == 't');
        CHECK(!CALL(3, fd[0], 0, 0, 0) && !CALL(3, fd[1], 0, 0, 0));
    }
    CHECK(!CALL(11, stack, 65536, 0, 0));
    CHECK(CALL(1, 1, pass, sizeof(pass) - 1, 0) == sizeof(pass) - 1);
    return 0;
}
