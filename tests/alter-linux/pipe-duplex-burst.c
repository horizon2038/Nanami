/* Linux-default pipe capacity for bidirectional request/reply bursts. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
static long call(long number, word a, word b, word c) {
    return linux_call(number, a, b, c, 0, 0, 0);
}
static unsigned char requests[64 * 70];
static unsigned char replies[6784];
static unsigned char received[6784];
static int transfer(int fd, unsigned char *bytes, word length, int write) {
    word done = 0;
    while (done < length) {
        long result = call(write ? 1 : 0, fd, (word)(bytes + done), length - done);
        if (result <= 0 || (word)result > length - done) {
            return 0;
        }
        done += result;
    }
    return 1;
}
int test_main(void) {
    static const char begin[] = "PIPE-DUPLEX-BURST-BEGIN\n";
    call(1, 1, (word)begin, sizeof(begin) - 1);
    // A regression must fail in bounded time, not leave the test session hung.
    if (call(37, 5, 0, 0) < 0) {
        return 1;
    }
    for (word i = 0; i < sizeof(requests); ++i) {
        requests[i] = i % 251;
    }
    for (word i = 0; i < sizeof(replies); ++i) {
        replies[i] = i % 239;
    }
    int request[2], reply[2];
    if (call(22, (word)request, 0, 0) != 0 || call(22, (word)reply, 0, 0) != 0) {
        return 2;
    }
    long child = call(57, 0, 0, 0);
    if (child < 0) {
        return 3;
    }
    if (child == 0) {
        call(3, request[1], 0, 0);
        call(3, reply[0], 0, 0);
        int good = transfer(request[0], received, 70, 0);
        for (word i = 0; good && i < 70; ++i) {
            good = received[i] == requests[i];
        }
        good = good && transfer(reply[1], replies, sizeof(replies), 1);
        good = good && transfer(request[0], received + 70, sizeof(requests) - 70, 0);
        for (word i = 70; good && i < sizeof(requests); ++i) {
            good = received[i] == requests[i];
        }
        call(3, request[0], 0, 0);
        call(3, reply[1], 0, 0);
        call(60, good ? 0 : 4, 0, 0);
        return 5;
    }
    call(3, request[0], 0, 0);
    call(3, reply[1], 0, 0);
    if (!transfer(request[1], requests, sizeof(requests), 1)
        || !transfer(reply[0], received, sizeof(replies), 0)) {
        return 6;
    }
    for (word i = 0; i < sizeof(replies); ++i) {
        if (received[i] != replies[i]) {
            return 7;
        }
    }
    int status = -1;
    if (linux_call(61, child, (word)&status, 0, 0, 0, 0) != child || status != 0) {
        return 8;
    }
    call(37, 0, 0, 0);
    call(3, request[1], 0, 0);
    call(3, reply[0], 0, 0);
    static const char pass[] = "PIPE-DUPLEX-BURST-PASS\n";
    return call(1, 1, (word)pass, sizeof(pass) - 1) == sizeof(pass) - 1 ? 0 : 9;
}
