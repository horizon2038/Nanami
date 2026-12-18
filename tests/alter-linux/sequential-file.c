/* Create the input on the host and install it on the test volume before boot.
 * Running the reader opens only the specified input. With 4 KiB ext2 blocks
 * it crosses direct, single and double indirect boundaries and sparse holes. */
#define _POSIX_C_SOURCE 200809L
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

enum { PAGE = 4096, PAGES = 1103, SIZE = PAGES * PAGE + 73 };
#define CHECK(expr) do { if (!(expr)) { fprintf(stderr, "sequential-file line %d\n", __LINE__); return 1; } } while (0)

static int hole(size_t page) {
    return page == 5 || page == 17 || (page >= 1027 && page < 1032) || page == 1087;
}

static uint8_t pattern(size_t offset) {
    if (hole(offset / PAGE)) return 0;
    uint32_t mixed = (uint32_t)offset * UINT32_C(0x9e3779b1);
    return (uint8_t)(mixed ^ (mixed >> 16) ^ (offset / PAGE));
}

static int create(const char *path) {
    int fd = open(path, O_WRONLY | O_CREAT | O_EXCL, 0600);
    CHECK(fd >= 0);
    uint8_t block[PAGE];
    for (size_t i = 0; i < SIZE; i += PAGE) {
        if (hole(i / PAGE)) continue;
        size_t n = SIZE - i < PAGE ? SIZE - i : PAGE;
        for (size_t j = 0; j < n; ++j) block[j] = pattern(i + j);
        CHECK(pwrite(fd, block, n, i) == (ssize_t)n);
    }
    CHECK(close(fd) == 0);
    return 0;
}

int main(int argc, char **argv) {
    if (argc == 3 && !strcmp(argv[1], "--create")) return create(argv[2]);
    int unaligned = argc == 3 && !strcmp(argv[1], "--unaligned");
    CHECK(argc == 2 || unaligned);
    int fd = open(argv[argc - 1], O_RDONLY);
    CHECK(fd >= 0);
    int alias = dup(fd);
    CHECK(alias >= 0);
    uint8_t buf[2 * PAGE + 2];
    size_t offset = 0;
    for (size_t i = 0; offset < SIZE; ++i) {
        size_t n = i % 3 ? 2 * PAGE : PAGE;
        if (unaligned) n = 2 * PAGE - 1;
        size_t expected = SIZE - offset < n ? SIZE - offset : n;
        memset(buf, 0xcd, sizeof(buf));
        CHECK(read(i % 2 ? fd : alias, buf + 1, n) == (ssize_t)expected);
        for (size_t j = 0; j < expected; ++j) CHECK(buf[j + 1] == pattern(offset + j));
        CHECK(buf[0] == 0xcd);
        for (size_t j = expected + 1; j < sizeof(buf); ++j) CHECK(buf[j] == 0xcd);
        offset += expected;
        if (i % 8 == 0) {
            CHECK(pread(fd, buf, PAGE, offset - PAGE) == PAGE);
            for (size_t j = 0; j < PAGE; ++j) CHECK(buf[j] == pattern(offset - PAGE + j));
        }
        CHECK(lseek(alias, 0, SEEK_CUR) == (off_t)offset);
    }
    CHECK(read(fd, buf, PAGE) == 0);
    CHECK(close(alias) == 0);
    CHECK(close(fd) == 0);
    puts(unaligned ? "UNALIGNED-FILE-PASS" : "SEQUENTIAL-FILE-PASS");
    return 0;
}
