/* Chromium's block cache grows a file while the header is still mapped. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "%s:%d: %s (errno %d)\n", __FILE__, __LINE__, #expr, errno); \
    return 1; \
} } while (0)

enum { PAGE = 4096, HEADER = 2 * PAGE, CACHE = 66 * PAGE };

int main(void)
{
    char path[] = "/tmp/cache-resize-XXXXXX";
    int fd = mkstemp(path);
    CHECK(fd >= 0);
    int peer = open(path, O_RDWR);
    CHECK(peer >= 0);
    CHECK(ftruncate(fd, HEADER) == 0);
    unsigned char *head = mmap(NULL, HEADER, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    CHECK(head != MAP_FAILED);
    head[0] = 0xab;
    head[HEADER - 1] = 0xcd;
    CHECK(ftruncate(peer, CACHE) == 0);
    struct stat st;
    CHECK(fstat(fd, &st) == 0 && st.st_size == CACHE);
    CHECK(head[0] == 0xab && head[HEADER - 1] == 0xcd);
    unsigned char pair[2];
    CHECK(pread(peer, pair, 2, HEADER - 1) == 2 && pair[0] == 0xcd && pair[1] == 0);
    CHECK(ftruncate(fd, PAGE) == -1 && errno == EBUSY);

    /* The last cache page faults only after a second increase in size. */
    unsigned char *all = mmap(NULL, CACHE, PROT_READ | PROT_WRITE, MAP_SHARED, peer, 0);
    CHECK(all != MAP_FAILED && all[0] == 0xab);
    CHECK(unlink(path) == 0);
    CHECK(fallocate(fd, 0, CACHE, PAGE) == 0);
    CHECK(pwrite(fd, "Z", 1, CACHE + PAGE + 8) == 1);
    CHECK(all[CACHE - 1] == 0);
    all[CACHE - 1] = 0xef;
    all[HEADER - 1] = 0x35;
    CHECK(head[HEADER - 1] == 0x35);
    CHECK(pread(fd, pair, 2, CACHE - 1) == 2 && pair[0] == 0xef && pair[1] == 0);
    CHECK(pread(fd, pair, 2, CACHE + PAGE + 7) == 2 && pair[0] == 0 && pair[1] == 'Z');
    CHECK(munmap(all, CACHE) == 0 && munmap(head, HEADER) == 0);
    CHECK(fsync(peer) == 0);
    CHECK(pread(fd, pair, 2, CACHE - 1) == 2 && pair[0] == 0xef && pair[1] == 0);

    /* Dirty bytes in EOF padding must never be exposed by file growth. */
    CHECK(ftruncate(peer, PAGE + 19) == 0);
    unsigned char *tail = mmap(NULL, 19, PROT_READ | PROT_WRITE, MAP_SHARED, fd, PAGE);
    CHECK(tail != MAP_FAILED);
    tail[18] = 0x67;
    tail[19] = 0x89;
    CHECK(ftruncate(peer, 2 * PAGE) == -1 && errno == EBUSY);
    CHECK(fallocate(peer, 0, PAGE + 19, PAGE) == -1 && errno == EBUSY);
    CHECK(pwrite(peer, "x", 1, PAGE + 20) == -1 && errno == EBUSY);
    CHECK(fstat(fd, &st) == 0 && st.st_size == PAGE + 19);
    CHECK(munmap(tail, 19) == 0);
    CHECK(ftruncate(peer, 2 * PAGE) == 0);
    CHECK(pread(fd, pair, 2, PAGE + 18) == 2 && pair[0] == 0x67 && pair[1] == 0);
    CHECK(close(fd) == 0 && close(peer) == 0);
    puts("SHARED-RESIZE-PASS");
    return 0;
}
