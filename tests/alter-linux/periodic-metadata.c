/* Exercise inode and indirect-block rewrites across periodic device fences.
 * Pass an unused path on a disposable ext2 image. Leave the file for an
 * independent byte comparison on the stopped image. */
#define _POSIX_C_SOURCE 200809L
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

enum { PAGE = 4096, STEPS = 640 };
static unsigned char expected[PAGE], observed[PAGE];

static void fill(unsigned value) {
    for (unsigned i = 0; i < PAGE; ++i)
        expected[i] = (unsigned char)(value + 17 * i + (value >> 8) * 31);
}

static int matches(int fd, unsigned index) {
    return pread(fd, observed, PAGE, (off_t)index * PAGE) == PAGE
        && !memcmp(observed, expected, PAGE);
}

int main(int argc, char **argv) {
    if (argc != 2) return 1;
    int fd = open(argv[1], O_RDWR | O_CREAT | O_EXCL, 0600);
    if (fd < 0) return 2;
    for (unsigned page = 0; page < STEPS; ++page) {
        fill(page);
        if (pwrite(fd, expected, PAGE, (off_t)page * PAGE) != PAGE) return 3;
        if (!matches(fd, page)) return 4;
        // Alternate an allocation with an overwrite in the same inode.
        fill(page + STEPS);
        if (pwrite(fd, expected, PAGE, 0) != PAGE || !matches(fd, 0)) return 5;
        if (page + 1 == STEPS / 2 && fdatasync(fd)) return 6;
        struct timespec delay = { .tv_nsec = 8000000 };
        while (nanosleep(&delay, &delay)) {
            if (errno != EINTR) return 7;
        }
    }
    if (fsync(fd) || close(fd)) return 8;
    fd = open(argv[1], O_RDONLY);
    struct stat st;
    if (fd < 0 || fstat(fd, &st) || st.st_size != STEPS * PAGE) return 9;
    for (unsigned page = 0; page < STEPS; ++page) {
        fill(page ? page : STEPS * 2 - 1);
        if (!matches(fd, page)) return 10;
    }
    if (close(fd)) return 11;
    puts("PERIODIC-METADATA-PASS pages=640");
    return 0;
}
