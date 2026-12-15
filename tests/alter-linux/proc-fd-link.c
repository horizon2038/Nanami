/* Freestanding x86-64 guest. Link with signals-x86_64.S. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
enum { WRITE = 1, OPEN = 2, CLOSE = 3, DUP2 = 33, RENAME = 82, UNLINK = 87,
       GETDENTS64 = 217, READLINKAT = 267, AT_FDCWD = -100, ENOENT = 2 };
static const char original[] = "/tmp/nanami-link-original";
static const char moved[] = "/tmp/nanami-link-moved";
static const char link[] = "/proc/self/fd/31";
static const char marker[] = "PROC-FD-LINK-PASS\n";
#define CHECK(test) do { if (!(test)) return __LINE__; } while (0)

static long call(long n, word a, word b, word c) {
    return linux_call(n, a, b, c, 0, 0, 0);
}

static long target(char *bytes, word size) {
    return linux_call(READLINKAT, AT_FDCWD, (word)link, (word)bytes, size, 0, 0);
}

static int listed(long dir) {
    unsigned char record[32];
    for (;;) {
        long n = call(GETDENTS64, dir, (word)record, sizeof(record));
        if (n <= 0) return (int)n;
        for (long at = 0; at < n;) {
            if (n - at < 20) return -1;
            const unsigned char *p = record + at;
            unsigned length = p[16] | ((unsigned)p[17] << 8);
            if (length < 20 || length > n - at) return -1;
            if (length >= 22 && p[19] == '3' && p[20] == '1' && !p[21])
                return p[18] == 10 ? 1 : -1;
            at += length;
        }
    }
}

int test_main(void) {
    char out[128] = {0};
    long fd = call(OPEN, (word)original, 2 | 64 | 128, 0600);
    CHECK(fd >= 0 && fd != 31 && call(DUP2, fd, 31, 0) == 31);
    CHECK(call(CLOSE, fd, 0, 0) == 0);
    long dir = call(OPEN, (word)"/proc/self/fd", 65536, 0);
    CHECK(dir >= 0 && listed(dir) == 1);
    CHECK(linux_call(READLINKAT, dir, (word)"31", (word)out, sizeof(out), 0, 0) == sizeof(original) - 1);
    CHECK(call(CLOSE, dir, 0, 0) == 0);
    out[4] = '!';
    CHECK(target(out, 4) == 4 && out[4] == '!');
    for (unsigned i = 0; i < 4; i++) CHECK(out[i] == original[i]);
    CHECK(call(RENAME, (word)original, (word)moved, 0) == 0);
    CHECK(target(out, sizeof(out)) == sizeof(moved) - 1);
    for (unsigned i = 0; i < sizeof(moved) - 1; i++) CHECK(out[i] == moved[i]);
    CHECK(call(CLOSE, 31, 0, 0) == 0);
    CHECK(target(out, sizeof(out)) == -ENOENT);
    dir = call(OPEN, (word)"/proc/thread-self/fd", 65536, 0);
    CHECK(dir >= 0 && listed(dir) == 0 && call(CLOSE, dir, 0, 0) == 0);
    CHECK(call(UNLINK, (word)moved, 0, 0) == 0);
    CHECK(call(WRITE, 1, (word)marker, sizeof(marker) - 1) == sizeof(marker) - 1);
    return 0;
}
