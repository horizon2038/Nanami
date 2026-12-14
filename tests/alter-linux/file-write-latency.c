/* Compare isolated overwrites with the individual writes inside file-sync.c.
 * Run once per fresh test snapshot. Only the pwrite loops are timed. */
#define _GNU_SOURCE
#include <fcntl.h>
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

enum {
    SMALL = 16 * 1024, LARGE = 64 * 1024, STRIPES = 8,
    BYTES = LARGE * STRIPES, GROUPS = 12, REPEATS = 32
};
static unsigned char input[BYTES], actual[BYTES];
static uint64_t times[GROUPS][2];

static uint64_t tick(void) {
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now)) _exit(90);
    return (uint64_t)now.tv_sec * 1000000000 + now.tv_nsec;
}

static int check(int fd, size_t size) {
    if (pread(fd, actual, size, 0) != (ssize_t)size || memcmp(actual, input, size))
        return 1;
    return pread(fd, actual, 1, size) != 0 || lseek(fd, 0, SEEK_CUR) != 0;
}

int main(void) {
    const char *names[] = { SYNC_DIR "/nanami-write-small", SYNC_DIR "/nanami-write-large" };
    const size_t sizes[] = { SMALL, BYTES };
    const size_t chunk[] = { SMALL, LARGE };
    int fd[2];
    for (unsigned k = 0; k < 2; k++) {
        fd[k] = open(names[k], O_RDWR | O_CREAT | O_EXCL, 0600);
        if (fd[k] < 0 || pwrite(fd[k], input, sizes[k], 0) != (ssize_t)sizes[k]) return 1;
    }
    if (syncfs(fd[0])) return 2;

    for (unsigned group = 0; group < GROUPS; group++) {
        for (unsigned step = 0; step < 2; step++) {
            unsigned k = step ^ (group & 1);
            for (size_t i = 0; i < sizes[k]; i++)
                input[i] = (unsigned char)(i % 227 + group + k);
            uint64_t start = tick();
            for (unsigned j = 0; j < REPEATS; j++) {
                size_t offset = k ? j % STRIPES * LARGE : 0;
                /* Change the source on every use, including a repeated lease. */
                input[offset] = (unsigned char)(j + group);
                if (pwrite(fd[k], input + offset, chunk[k], offset) != (ssize_t)chunk[k]) return 3;
            }
            times[group][k] = tick() - start;
            if (check(fd[k], sizes[k]) || fsync(fd[k]) || check(fd[k], sizes[k])) return 4;
        }
    }
    if (close(fd[0]) || close(fd[1])) return 5;
    FILE *log = fopen(SYNC_REPORT, "wx");
    if (!log) return 6;
    for (unsigned group = 0; group < GROUPS; group++)
        fprintf(log, "WRITE group=%u repeats=%d small=%" PRIu64 " large=%" PRIu64 "\n",
                group, REPEATS, times[group][0], times[group][1]);
    fprintf(log, "OVERWRITE-PASS\n");
    return ferror(log) || fflush(log) || fsync(fileno(log)) || fclose(log);
}
