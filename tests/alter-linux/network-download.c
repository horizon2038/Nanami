/* Fixed-work TCP download, with blocking read and APT-style select waits.
 * The host sends 2 MiB of repeated 0..255 bytes on loopback port 18083.
 * Reports go back over TCP, outside the measured interval; no disk or TLS. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
#define CHECK(condition) do { if (!(condition)) { return __LINE__; } } while (0)
enum {
    SYS_READ = 0, SYS_WRITE = 1, SYS_CLOSE = 3, SYS_SELECT = 23,
    SYS_SOCKET = 41, SYS_CONNECT = 42, SYS_FCNTL = 72, SYS_CLOCK_GETTIME = 228,
    SYS_DUP = 32,
    BYTES = 2 * 1024 * 1024,
};
static unsigned char data[65536];
static char report[256];
static word used;

static long call(long number, word a, word b, word c, word d, word e) {
    return linux_call(number, a, b, c, d, e, 0);
}
static word now(void) {
    word stamp[2];
    if (call(SYS_CLOCK_GETTIME, 1, (word)stamp, 0, 0, 0) != 0) {
        return 0;
    }
    return stamp[0] * 1000000000UL + stamp[1];
}
static void text(const char *value) {
    while (*value != 0) {
        report[used++] = *value++;
    }
}
static void number(word value) {
    char digits[24];
    word count = 0;
    do {
        digits[count++] = '0' + value % 10;
        value /= 10;
    } while (value != 0);
    while (count != 0) {
        report[used++] = digits[--count];
    }
}

int test_main(void) {
    for (word mode = 0; mode != 2; mode++) {
        long fd = call(SYS_SOCKET, 2, 1, 0, 0, 0);
        CHECK(fd >= 0 && fd < 64);
        static const unsigned char address[16] = {2, 0, 0x46, 0xa3, 10, 0, 2, 2};
        CHECK(call(SYS_CONNECT, fd, (word)address, sizeof(address), 0, 0) == 0);
        if (mode != 0) {
            CHECK(call(SYS_FCNTL, fd, 4, 0x800, 0, 0) == 0);
        }
        static const char request[] = "DOWNLOAD 2097152\n";
        word start = now();
        CHECK(start != 0);
        CHECK(call(SYS_WRITE, fd, (word)request, sizeof(request) - 1, 0, 0) == sizeof(request) - 1);
        word total = 0, reads = 0, waits = 0;
        while (total != BYTES) {
            word requested = sizeof(data);
            if (mode != 0) {
                word readable = 1UL << fd;
                word timeout[2] = {10, 0};
                CHECK(call(SYS_SELECT, fd + 1, (word)&readable, 0, 0, (word)timeout) == 1);
                CHECK(readable == (1UL << fd));
                waits++;
                requested = 16384 - total % 16384;
                if (requested == 16384) {
                    requested = 5;
                }
            }
            long bytes = call(SYS_READ, fd, (word)data, requested, 0, 0);
            reads++;
            if (bytes == -11 && mode != 0) {
                word readable = 1UL << fd;
                word timeout[2] = {10, 0};
                CHECK(call(SYS_SELECT, fd + 1, (word)&readable, 0, 0, (word)timeout) == 1);
                CHECK(readable == (1UL << fd));
                waits++;
                continue;
            }
            CHECK(bytes > 0 && total + bytes <= BYTES);
            for (word index = 0; index < (word)bytes; index++) {
                CHECK(data[index] == (unsigned char)(total + index));
            }
            total += bytes;
#ifdef CHECK_STREAM_SEMANTICS
            if (mode != 0 && total == 5) {
                long duplicate = call(SYS_DUP, fd, 0, 0, 0, 0);
                CHECK(duplicate >= 0 && duplicate < 64);
                CHECK(call(SYS_CLOSE, fd, 0, 0, 0, 0) == 0);
                fd = duplicate;
                CHECK(call(SYS_READ, fd, 1, 1, 0, 0) == -14);
                CHECK(call(SYS_READ, fd, 1, 0, 0, 0) == 0);
            }
#endif
        }
        word elapsed = now() - start;
        CHECK(elapsed != 0);
        used = 0;
        text("mode="); number(mode); text(" bytes="); number(total);
        text(" ns="); number(elapsed); text(" reads="); number(reads);
        text(" waits="); number(waits); text("\n");
        CHECK(call(SYS_WRITE, fd, (word)report, used, 0, 0) == (long)used);
        CHECK(call(SYS_WRITE, 1, (word)report, used, 0, 0) == (long)used);
        CHECK(call(SYS_CLOSE, fd, 0, 0, 0, 0) == 0);
    }
    return 0;
}
