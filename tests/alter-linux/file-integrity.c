/* Byte-exact file, seek and pipe checks. Only creates its own /tmp directory. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
enum {
    READ = 0, WRITE = 1, OPEN = 2, CLOSE = 3, SEEK = 8, PIPE = 22,
    FORK = 57, EXIT = 60, WAIT = 61, FSYNC = 74, MKDIR = 83,
    RMDIR = 84, UNLINK = 87, TOTAL = 8 * 1024 * 1024 + 71,
};
#define BASE "/tmp/nanami-file-integrity"
#define CHECK(condition) do { if (!(condition)) { return __LINE__; } } while (0)
static unsigned char input[131073], output[131073];

static long call(long number, word a, word b, word c) {
    return linux_call(number, a, b, c, 0, 0, 0);
}

static unsigned char pattern(word position) {
    word mixed = position ^ (position >> 11) ^ (position * 0x9e3779b97f4a7c15UL);
    mixed ^= mixed >> 29;
    return (unsigned char)(mixed ^ (mixed >> 8) ^ (mixed >> 37));
}

static int verify(const unsigned char *bytes, word position, word count) {
    for (word index = 0; index < count; index++) {
        if (bytes[index] != pattern(position + index)) {
            return 0;
        }
    }
    return 1;
}

static int read_all(long fd, word chunk) {
    CHECK(call(SEEK, fd, 0, 0) == 0);
    word position = 0;
    while (position < TOTAL) {
        word count = TOTAL - position;
        if (count > chunk) {
            count = chunk;
        }
        long got = call(READ, fd, (word)(output + 1), count);
        CHECK(got > 0 && (word)got <= count);
        CHECK(verify(output + 1, position, got));
        position += got;
    }
    CHECK(call(READ, fd, (word)output, 1) == 0);
    return 0;
}

static int pipe_reader(long fd) {
    word position = 0;
    while (position < TOTAL) {
        long count = call(READ, fd, (word)(output + 1), 16381);
        CHECK(count > 0 && (word)count <= TOTAL - position);
        CHECK(verify(output + 1, position, count));
        position += count;
    }
    CHECK(call(READ, fd, (word)output, 1) == 0);
    return 0;
}

int test_main(void) {
    CHECK(call(MKDIR, (word)BASE, 0700, 0) == 0);
    long writer = call(OPEN, (word)BASE "/data", 2 | 64 | 128, 0600);
    CHECK(writer >= 0);
    word position = 0;
    while (position < TOTAL) {
        word count = TOTAL - position;
        if (count > 64013) {
            count = 64013;
        }
        for (word index = 0; index < count; index++) {
            input[index + 1] = pattern(position + index);
        }
        long done = call(WRITE, writer, (word)(input + 1), count);
        CHECK(done > 0 && (word)done <= count);
        position += done;
    }
    CHECK(call(FSYNC, writer, 0, 0) == 0);
    CHECK(call(CLOSE, writer, 0, 0) == 0);
    long reader = call(OPEN, (word)BASE "/data", 0, 0);
    CHECK(reader >= 0);
    /* This fails with the old unsigned saturated cursor implementation. */
    CHECK(call(SEEK, reader, (word)-71, 2) == TOTAL - 71);
    CHECK(call(READ, reader, (word)output, 71) == 71);
    CHECK(verify(output, TOTAL - 71, 71));
    CHECK(call(SEEK, reader, (word)-131, 1) == TOTAL - 131);
    CHECK(call(READ, reader, (word)output, 131) == 131);
    CHECK(verify(output, TOTAL - 131, 131));
    CHECK(call(SEEK, reader, (word)-1, 0) == -22);
    CHECK(call(SEEK, reader, 0, 1) == TOTAL);
    const word sizes[] = { 4093, 16381, 65536, 131071 };
    for (word index = 0; index < sizeof(sizes) / sizeof(sizes[0]); index++) {
        int result = read_all(reader, sizes[index]);
        CHECK(result == 0);
    }
    int ends[2];
    CHECK(call(PIPE, (word)ends, 0, 0) == 0);
    CHECK(call(SEEK, reader, 0, 0) == 0);
    long child = call(FORK, 0, 0, 0);
    CHECK(child >= 0);
    if (child == 0) {
        call(CLOSE, ends[1], 0, 0);
        int status = pipe_reader(ends[0]);
        call(EXIT, status, 0, 0);
        return 255;
    }
    CHECK(call(CLOSE, ends[0], 0, 0) == 0);
    position = 0;
    while (position < TOTAL) {
        long count = call(READ, reader, (word)(input + 1), 65536);
        CHECK(count > 0 && (word)count <= TOTAL - position);
        word written = 0;
        while (written < (word)count) {
            long done = call(WRITE, ends[1], (word)(input + 1 + written), count - written);
            CHECK(done > 0 && (word)done <= (word)count - written);
            written += done;
        }
        position += count;
    }
    CHECK(call(CLOSE, ends[1], 0, 0) == 0);
    unsigned int status = 0;
    CHECK(call(WAIT, child, (word)&status, 0) == child && status == 0);
    CHECK(call(CLOSE, reader, 0, 0) == 0);
    CHECK(call(UNLINK, (word)BASE "/data", 0, 0) == 0);
    CHECK(call(RMDIR, (word)BASE, 0, 0) == 0);
    static const char passed[] = "FILE-INTEGRITY-PASS\n";
    CHECK(call(WRITE, 1, (word)passed, sizeof(passed) - 1) == sizeof(passed) - 1);
    return 0;
}
