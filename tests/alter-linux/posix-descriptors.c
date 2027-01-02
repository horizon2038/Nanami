// Standalone scaling and reuse check for the descriptor tables on x86-64.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

#define CHECK(x) do { if (!(x)) { \
    fprintf(stderr, "descriptor line %d (%s)\n", __LINE__, strerror(errno)); \
    return 1; \
} } while (0)

static long long now(void) {
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t)) abort();
    return t.tv_sec * 1000000000LL + t.tv_nsec;
}

enum { COUNT = 4096 };
static int opens[COUNT], aliases[COUNT];

int main(void) {
    struct rlimit limit;
    CHECK(!getrlimit(RLIMIT_NOFILE, &limit));
    CHECK(limit.rlim_max > 2 * COUNT + 32);
    limit.rlim_cur = 2 * COUNT + 32;
    CHECK(!setrlimit(RLIMIT_NOFILE, &limit));
    char path[] = "descriptor-test-XXXXXX";
    int fd = mkstemp(path);
    CHECK(fd >= 0 && write(fd, "test", 4) == 4);
    for (int i = 0; i < 5; ++i) {
        long long start = now();
        for (int j = 0; j < COUNT; ++j) {
            opens[j] = open(path, O_RDWR | O_CLOEXEC);
            CHECK(opens[j] >= 0);
        }
        long long opened = now();
        for (int j = 0; j < COUNT; ++j) {
            aliases[j] = dup(opens[j]);
            CHECK(aliases[j] >= 0);
        }
        long long copied = now();
        CHECK(fcntl(opens[0], F_GETFD) == FD_CLOEXEC);
        CHECK(fcntl(aliases[0], F_GETFD) == 0);
        struct flock lock = { .l_type = F_WRLCK, .l_whence = SEEK_SET };
        CHECK(!fcntl(aliases[COUNT-1], F_OFD_SETLK, &lock));
        CHECK(!fcntl(opens[COUNT-1], F_OFD_SETLK, &lock));
        CHECK(fcntl(fd, F_OFD_SETLK, &lock) < 0 && errno == EAGAIN);
        for (int j = 0; j < COUNT; ++j) CHECK(close(opens[j]) == 0);
        long long closed = now();
        for (int j = 0; j < COUNT; ++j) {
            int copy = dup(aliases[COUNT - 1 - j]);
            CHECK(copy == opens[j]);
        }
        long long reused = now();
        for (int j = 0; j < COUNT; ++j) CHECK(close(opens[j]) == 0);
        CHECK(fcntl(fd, F_OFD_SETLK, &lock) < 0 && errno == EAGAIN);
        long long last = now();
        for (int j = 0; j < COUNT; ++j) CHECK(close(aliases[j]) == 0);
        long long ended = now();
        CHECK(!fcntl(fd, F_OFD_SETLK, &lock));
        lock.l_type = F_UNLCK;
        CHECK(!fcntl(fd, F_OFD_SETLK, &lock));
        printf("DENSE trial=%d n=%d open_ns=%lld dup_ns=%lld alias_close_ns=%lld reuse_ns=%lld close_ns=%lld\n",
               i, COUNT, opened-start, copied-opened, closed-copied, reused-closed, ended-last);
    }
    // Removing the last name must preserve all existing handles.
    char other_path[sizeof(path)+5];
    snprintf(other_path, sizeof other_path, "%s.link", path);
    CHECK(!link(path, other_path));
    int other = open(other_path, O_RDONLY);
    CHECK(other >= 0 && unlink(path) == 0);
    struct stat st;
    CHECK(!fstat(other, &st) && st.st_nlink == 1);
    CHECK(!unlink(other_path));
    CHECK(!ftruncate(fd, 2) && !close(fd));
    CHECK(!fstat(other, &st) && !st.st_nlink && st.st_size == 2);
    char data[4];
    CHECK(read(other, data, sizeof data) == 2 && !memcmp(data, "te", 2));
    CHECK(!close(other));
    // Replacing an open target also drops its final directory link.
    int old = open(path, O_CREAT | O_EXCL | O_RDWR, 0600);
    int source = open(other_path, O_CREAT | O_EXCL | O_RDWR, 0600);
    CHECK(old >= 0 && source >= 0);
    CHECK(write(old, "old", 3) == 3 && write(source, "new", 3) == 3);
    CHECK(!rename(other_path, path));
    CHECK(!fstat(old, &st) && st.st_nlink == 0);
    CHECK(pread(old, data, 3, 0) == 3 && !memcmp(data, "old", 3));
    CHECK(!close(old));
    other = open(path, O_RDONLY);
    CHECK(other >= 0 && read(other, data, 3) == 3 && !memcmp(data, "new", 3));
    CHECK(!close(source) && !close(other) && !unlink(path));
    puts("POSIX-DESCRIPTORS-PASS");
    return 0;
}
