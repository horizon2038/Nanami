/* Run on a disposable 4 KiB ext2 image. The report is written after timing. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

enum {
    PAGE_BYTES = 4096, PREFIX = 128 * 1024, BYTES = 512 * 1024,
    TOTAL = PREFIX + BYTES, ROUNDS = 48, READS = 32
};
static unsigned char expected[TOTAL], actual[TOTAL];
static struct sample { uint64_t write, submit, work, wait; } samples[ROUNDS];

static uint64_t tick(void) {
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now)) _exit(90);
    return (uint64_t)now.tv_sec * 1000000000 + now.tv_nsec;
}

static long range(int fd, off_t start, off_t length, unsigned flags) {
    return syscall(SYS_sync_file_range, fd, start, length, flags);
}

int main(void) {
    const char *path = RANGE_DIR "/nanami-range-data";
    int fd = open(path, O_RDWR | O_CREAT | O_EXCL, 0600);
    if (fd < 0) return 1;
    int alias = dup(fd), reader = open(path, O_RDONLY);
    for (int i = 0; i < PREFIX; i++) expected[i] = (unsigned char)(i ^ (i >> 8));
    if (alias < 0 || reader < 0 || pwrite(fd, expected, TOTAL, 0) != TOTAL || syncfs(fd)) return 2;
    if (range(fd, 0, BYTES, 8) != -1 || errno != EINVAL ||
        range(fd, -1, BYTES, SYNC_FILE_RANGE_WRITE) != -1 || errno != EINVAL) return 3;
    if (lseek(alias, 17, SEEK_SET) != 17) return 4;
    const unsigned wait = SYNC_FILE_RANGE_WAIT_BEFORE | SYNC_FILE_RANGE_WAIT_AFTER;
    for (unsigned i = 0; i < ROUNDS; i++) {
        memset(expected + PREFIX, i + 1, BYTES);
        uint64_t start = tick();
        if (pwrite(fd, expected + PREFIX, BYTES, PREFIX) != BYTES) return 5;
        uint64_t written = tick();
        if (range(alias, PREFIX, BYTES, SYNC_FILE_RANGE_WRITE)) return 6;
        uint64_t submitted = tick();
        // Alternate an immediate wait with independent cached reads.
        if (i & 1) {
            for (unsigned j = 0; j < READS; j++) {
                off_t offset = j * PAGE_BYTES;
                if (pread(reader, actual, PAGE_BYTES, offset) != PAGE_BYTES ||
                    memcmp(actual, expected + offset, PAGE_BYTES)) return 7;
            }
        }
        uint64_t worked = tick();
        if (range(fd, PREFIX, BYTES, wait)) return 8;
        samples[i] = (struct sample){ written - start, submitted - written,
                                      worked - submitted, tick() - worked };
    }
    // Redirty a page while the previous submission can still be in flight.
    memset(expected + PREFIX, 0xc7, BYTES);
    if (pwrite(fd, expected + PREFIX, BYTES, PREFIX) != BYTES ||
        range(fd, PREFIX, 0, SYNC_FILE_RANGE_WRITE)) return 9;
    memset(expected + PREFIX, 0x5b, PAGE_BYTES);
    if (pwrite(alias, expected + PREFIX, PAGE_BYTES, PREFIX) != PAGE_BYTES ||
        range(fd, PREFIX + 1, 1, wait | SYNC_FILE_RANGE_WRITE) ||
        range(alias, PREFIX, 0, wait) || fsync(alias)) return 10;
    if (lseek(fd, 0, SEEK_CUR) != 17 || pread(reader, actual, TOTAL, 0) != TOTAL ||
        memcmp(actual, expected, TOTAL)) return 11;
    if (close(reader) || close(fd) || close(alias)) return 12;
    FILE *report = fopen(RANGE_REPORT, "wx");
    if (!report) return 13;
    for (unsigned i = 0; i < ROUNDS; i++) {
        struct sample s = samples[i];
        fprintf(report, "RANGE round=%u reads=%u write=%" PRIu64 " submit=%" PRIu64
                " work=%" PRIu64 " wait=%" PRIu64 " cycle=%" PRIu64 "\n",
                i, (i & 1) * READS, s.write, s.submit, s.work, s.wait,
                s.write + s.submit + s.work + s.wait);
    }
    fprintf(report, "RANGE-WRITE-PASS\n");
    return ferror(report) || fflush(report) || fsync(fileno(report)) || fclose(report);
}
