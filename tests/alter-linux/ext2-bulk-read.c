/* Run on a disposable ext2 volume. Leave the file for offline verification. */
#define _POSIX_C_SOURCE 200809L
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

enum { PAGE = 4096, PAGES = 3072, CHUNK = 64 * PAGE, PATCH = 16 * PAGE - 37 };
static unsigned char expected[PAGES * PAGE], observed[CHUNK];

static int transfer(int fd, size_t offset, size_t bytes, int writing) {
    while (bytes) {
        size_t n = bytes < CHUNK ? bytes : CHUNK;
        ssize_t done = writing ? pwrite(fd, expected + offset, n, offset)
                               : pread(fd, observed, n, offset);
        if (done <= 0 || (!writing && memcmp(observed, expected + offset, done))) {
            fprintf(stderr, "%s failed at %zu, result %zd\n",
                    writing ? "pwrite" : "pread", offset, done);
            return 0;
        }
        offset += done;
        bytes -= done;
    }
    return 1;
}

static int repeat_reads(int fd) {
    /* Reproduce the thirteen requests in a recurring Fastfetch read pass. */
    static const unsigned pages[] = {16,16,16,16,16,16,22,17,28,36,53,53,20};
    for (int pass = 0; pass < 5; pass++) {
        size_t offset = 0;
        for (size_t i = 0; i < sizeof pages / sizeof pages[0]; i++) {
            if (!transfer(fd, offset, pages[i] * PAGE, 0)) return 0;
            offset += pages[i] * PAGE;
        }
    }
    return 1;
}

int main(int argc, char **argv) {
    if (argc != 2) return 1;
    int fd = open(argv[1], O_RDWR | O_CREAT | O_EXCL, 0600);
    if (fd < 0) return 2;
    for (size_t i = 0; i < sizeof expected; i++)
        expected[i] = (unsigned char)(17 * i + 31 * (i / PAGE) + (i >> 20));
    if (!transfer(fd, 0, sizeof expected, 1) || fdatasync(fd)) return 3;
    if (!repeat_reads(fd)) return 4;
    /* Overwrite across both a block boundary and the first read boundary. */
    for (size_t i = PATCH; i < PATCH + 113; i++) expected[i] ^= 0xff;
    if (!transfer(fd, PATCH, 113, 1) || !repeat_reads(fd)) return 5;
    if (!transfer(fd, 0, sizeof expected, 0) || !repeat_reads(fd)) return 6;
    if (fsync(fd) || close(fd)) return 7;
    fd = open(argv[1], O_RDONLY);
    if (fd < 0 || !transfer(fd, 0, sizeof expected, 0)) return 8;
    if (pread(fd, observed, 1, sizeof expected) != 0 || close(fd)) return 9;
    puts("BULK-READ-PASS");
    return 0;
}
