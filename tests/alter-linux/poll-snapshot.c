/* Exercise inline and spilled readiness snapshots with one shared description. */
#define _GNU_SOURCE
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/select.h>
#include <sys/timerfd.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "poll-snapshot line %d: %s\n", __LINE__, #expr); exit(1); \
} } while (0)

enum api { POLL, PPOLL, SELECT, PSELECT };
enum { MAX_ALIASES = 385 };
static struct pollfd items[MAX_ALIASES + 1];

static void check_snapshot(enum api call, int count, int ready) {
    int seconds = ready ? 2 : 0;
    struct timeval tv = { .tv_sec = seconds };
    struct timespec ts = { .tv_sec = seconds };
    fd_set readers;
    FD_ZERO(&readers);
    for (int i = 0; i < count; ++i) {
        items[i].revents = POLLERR;
        FD_SET(items[i].fd, &readers);
    }
    items[count].revents = POLLERR;
    int nfds = items[count - 1].fd + 1;
    int result;
    switch (call) {
    case POLL:
        result = poll(items, count, seconds * 1000);
        break;
    case PPOLL:
        result = ppoll(items, count, &ts, NULL);
        break;
    case SELECT:
        result = select(nfds, &readers, NULL, NULL, &tv);
        break;
    case PSELECT:
        result = pselect(nfds, &readers, NULL, NULL, &ts, NULL);
        break;
    default:
        abort();
    }
    if (result < 0) perror("wait");
    CHECK(result == (ready ? count : 0));
    for (int i = 0; i < count; ++i) {
        if (call == POLL || call == PPOLL) {
            CHECK(items[i].revents == (ready ? POLLIN : 0));
        } else {
            CHECK(!!FD_ISSET(items[i].fd, &readers) == ready);
        }
    }
    CHECK(items[count].revents == POLLERR);
}

int main(void) {
    const int counts[] = {1, 63, 64, 65, 127, 128, 255, 256, 257, MAX_ALIASES};
    const struct itimerspec one_shot = { .it_value = { .tv_nsec = 4000000 } };
    int timer = timerfd_create(CLOCK_MONOTONIC, TFD_NONBLOCK | TFD_CLOEXEC);
    CHECK(timer >= 0);
    for (int i = 0; i < MAX_ALIASES; ++i) {
        items[i] = (struct pollfd){ .fd = dup(timer), .events = POLLIN };
        CHECK(items[i].fd >= 0 && items[i].fd < FD_SETSIZE);
    }
    for (size_t i = 0; i < sizeof(counts) / sizeof(counts[0]); ++i) {
        int count = counts[i];
        int consume[] = {0, count / 2, count - 1, 0};
        for (enum api call = POLL; call <= PSELECT; ++call) {
            CHECK(timerfd_settime(timer, 0, &one_shot, NULL) == 0);
            check_snapshot(call, count, 1);
            uint64_t value;
            CHECK(read(items[consume[call]].fd, &value, sizeof(value)) == sizeof(value));
            CHECK(value == 1);
            check_snapshot(call, count, 0);
        }
    }
    for (int i = 0; i < MAX_ALIASES; ++i) CHECK(close(items[i].fd) == 0);
    CHECK(close(timer) == 0);
    puts("POLL-SNAPSHOT-PASS");
    return 0;
}
