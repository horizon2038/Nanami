/* Integer-only integration coverage for a parked file mmap: inherited FD
 * closure, SIGKILL, reaping and repeated task-slot reuse. No libc or SIMD. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
static const char path[] = "/tmp/nanami-mmap-cancel.bin";
static volatile word *ready;
static word failure;
static const word bytes = 96UL * 1024 * 1024 + 17;
static void print_number(word value) {
    char text[24];
    word count = 0;
    do { text[count++] = '0' + value % 10; value /= 10; } while (value != 0);
    for (word i = 0; i < count / 2; ++i) {
        char byte = text[i]; text[i] = text[count - i - 1]; text[count - i - 1] = byte;
    }
    linux_call(1, 1, (word)text, count, 0, 0, 0);
}
static long call(long n, word a, word b, word c, word d) {
    return linux_call(n, a, b, c, d, 0, 0);
}
static int prepare(void) {
    long fd = call(2, (word)path, 2 | 64 | 512, 0600, 0);
    unsigned char first = 0xa7;
    unsigned char last = 0xb8;
    if (fd < 0 || call(77, fd, bytes, 0, 0) != 0
        || call(18, fd, (word)&first, 1, 0) != 1
        || linux_call(18, fd, (word)&last, 1, bytes - 1, 0, 0) != 1) {
        return -1;
    }
    return (int)fd;
}
static int trial(int kill) {
    int fd = prepare();
    if (fd < 0) {
        failure = 1;
        return 0;
    }
    *ready = 0;
    // Independent VM and inherited descriptors. CLONE_FILES without CLONE_VM
    // is currently unsupported; this test must not depend on that extension.
    long child = call(57, 0, 0, 0, 0);
    if (child < 0) {
        failure = 2;
        return 0;
    }
    if (child == 0) {
        *ready = 1;
        long result = linux_call(9, 0, bytes, 1, 2, fd, 0);
        *ready = 2;
        int ok = 0;
        if (result >= 0) {
            volatile unsigned char *data = (void *)result;
            word rounded = (bytes + 4095) & ~4095UL;
            ok = data[0] == 0xa7 && data[bytes - 1] == 0xb8
                && data[bytes / 2] == 0 && data[rounded - 1] == 0;
            ok = ok && call(11, result, rounded, 0, 0) == 0;
        }
        call(60, ok ? 0 : 1, 0, 0, 0);
        return 0;
    }
    word spins = 0;
    while (*ready == 0 && spins < 100000) {
        call(39, 0, 0, 0, 0);
        ++spins;
    }
    if (*ready == 0) {
        failure = 3;
        return 0;
    }
    // Real progress requests, not fixed sleeps; interleave with early pieces.
    for (word i = 0; i < 8; ++i) {
        if (call(39, 0, 0, 0, 0) <= 0) {
            failure = 4;
            return 0;
        }
    }
    if (*ready != 1) {
        failure = 5;
        return 0;
    }
    if (call(3, fd, 0, 0, 0) != 0) {
        failure = 6;
        return 0;
    }
    if (kill && call(62, child, 9, 0, 0) != 0) {
        failure = 7;
        return 0;
    }
    int status = -1;
    if (call(61, child, (word)&status, 0, 0) != child) {
        failure = 8;
        return 0;
    }
    if (kill) {
        failure = 1000 + (word)status;
        return (status & 127) == 9;
    }
    failure = 2000 + (word)status;
    return status == 0;
}
int test_main(void) {
    long shared = linux_call(9, 0, 4096, 3, 0x21, (word)-1, 0);
    if (shared < 0) {
        return 1;
    }
    ready = (void *)shared;
    for (word i = 0; i < 24; ++i) {
        if (!trial(i % 3 != 0)) {
            static const char message[] = "MMAP-CANCEL-FAIL trial/stage=";
            call(1, 1, (word)message, sizeof(message) - 1, 0);
            print_number(i); call(1, 1, (word)"/", 1, 0);
            print_number(failure); call(1, 1, (word)"\n", 1, 0);
            return 2;
        }
    }
    if (call(11, shared, 4096, 0, 0) != 0 || call(87, (word)path, 0, 0, 0) != 0) {
        return 3;
    }
    static const char pass[] = "MMAP-CANCEL-PASS inherited-close=8 killed-and-reaped=16\n";
    call(1, 1, (word)pass, sizeof(pass) - 1, 0);
    return 0;
}
