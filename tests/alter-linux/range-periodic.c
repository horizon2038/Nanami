/* Use only on a disposable snapshot. RANGE_DATA names an allocated 4 MiB
 * plus 17 byte fixture. No output is written to the report during timing. */
#define _GNU_SOURCE
#include <fcntl.h>
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

enum { FIRST = 128 * 1024, ROUNDS = 6 };
#ifdef RANGE_REPEAT_PEER
#ifndef RANGE_READ_PEER
#error "RANGE_REPEAT_PEER needs RANGE_READ_PEER"
#endif
// Leave exactly two 4 KiB slots for the other file's data. Its indirect
// table competes with that data when the reader restarts a lookup.
enum { LENGTH = 508 * 1024, PEER_READS = 16 };
#else
enum { LENGTH = 512 * 1024 };
#endif
#if defined(RANGE_VERIFY_LAST) && !defined(RANGE_BURST)
#error "RANGE_VERIFY_LAST requires RANGE_BURST"
#endif
#ifdef RANGE_LEAD
enum { OFFSET = 1024 * 1024 };
#else
enum { OFFSET = FIRST };
#endif
static unsigned char payload[LENGTH], actual[LENGTH];
#ifdef RANGE_READ_DIRTY
#ifndef RANGE_LEAD
#error "RANGE_READ_DIRTY needs two disjoint writes (-DRANGE_LEAD)"
#endif
static uint64_t dirty_read[ROUNDS];
#endif
#ifdef RANGE_READ_PEER
#ifndef RANGE_READ_DIRTY
#error "RANGE_READ_PEER needs RANGE_READ_DIRTY"
#endif
// Read two blocks from the indirect region, above the one-page fast
// path, through a different open file.
static unsigned char peer_bytes[8192];
static uint64_t peer_read[ROUNDS];
#endif
#ifdef RANGE_BURST
#ifndef RANGE_LEAD
#error "RANGE_BURST needs both disjoint extents (-DRANGE_LEAD)"
#endif
static unsigned char earlier[7][LENGTH];
#endif
static struct sample {
    uint64_t write, delay, submit, wait, sync, verify, elapsed;
} samples[ROUNDS];

static uint64_t tick(void) {
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t)) _exit(90);
    return (uint64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

#ifndef RANGE_BURST
static void delay(void) {
    struct timespec t = { .tv_sec = 1, .tv_nsec = 100000000 };
    if (nanosleep(&t, NULL)) _exit(91);
}
#endif

static long range(int fd, unsigned flags) {
    return syscall(SYS_sync_file_range, fd, (off_t)OFFSET, (off_t)LENGTH, flags);
}

int main(void) {
    int fd = open(RANGE_DATA, O_RDWR);
    struct stat st;
    if (fd < 0 || fstat(fd, &st) || !S_ISREG(st.st_mode) || st.st_size != 4194321) return 1;
    int alias = dup(fd);
    if (alias < 0 || syncfs(fd)) return 2;
#ifdef RANGE_READ_PEER
    int peer = open(RANGE_READ_PEER, O_RDONLY);
    struct stat other;
    if (peer < 0 || fstat(peer, &other) || !S_ISREG(other.st_mode) ||
        other.st_dev != st.st_dev || other.st_ino == st.st_ino ||
        pread(peer, peer_bytes, sizeof(peer_bytes), FIRST) != sizeof(peer_bytes)) return 11;
#endif
#ifdef RANGE_BURST
    for (unsigned j = 0; j < 7; ++j) memset(earlier[j], 0x71 + j, LENGTH);
#endif
    uint64_t first_write = 0;
    for (unsigned i = 0; i < ROUNDS; ++i) {
#ifndef RANGE_BURST
        // Leave at least one whole timer interval for any prior arm to expire.
        delay();
#endif
        memset(payload, 0x51 + i, LENGTH);
        uint64_t start_write = tick();
        if (i == 0) first_write = start_write;
#ifdef RANGE_BURST
        // Give writeback a chance to observe several generations of each
        // cache entry. Only the final generation must survive the fence.
        for (unsigned j = 0; j < 7; ++j) {
            if (pwrite(fd, earlier[j], LENGTH, FIRST) != LENGTH ||
                pwrite(fd, earlier[j], LENGTH, OFFSET) != LENGTH) return 3;
        }
#endif
#ifdef RANGE_LEAD
        // Two disjoint runs force a second device command even on an idle disk.
        if (pwrite(fd, payload, LENGTH, FIRST) != LENGTH) return 3;
#endif
        if (pwrite(fd, payload, LENGTH, OFFSET) != LENGTH) return 3;
        uint64_t written = tick();
#ifdef RANGE_READ_DIRTY
        uint64_t read_start = written;
#ifdef RANGE_READ_PEER
#ifdef RANGE_REPEAT_PEER
        for (unsigned j = 0; j < PEER_READS; ++j)
#endif
        {
            if (pread(peer, actual, sizeof(peer_bytes), FIRST) != sizeof(peer_bytes) ||
                memcmp(actual, peer_bytes, sizeof(peer_bytes))) return 12;
        }
        read_start = tick();
        peer_read[i] = read_start - written;
#endif
        // Reading through a duplicate must see both overwrites without
        // first forcing them to disk to make room for the indirect table.
        if (pread(alias, actual, LENGTH, FIRST) != LENGTH || memcmp(payload, actual, LENGTH) ||
            pread(alias, actual, LENGTH, OFFSET) != LENGTH || memcmp(payload, actual, LENGTH)) return 10;
        dirty_read[i] = tick() - read_start;
#elif !defined(RANGE_BURST)
        // Check the actual ticket state in a separate diagnostic run.
        delay();
#endif
        uint64_t start = tick();
        unsigned waits = SYNC_FILE_RANGE_WAIT_BEFORE | SYNC_FILE_RANGE_WAIT_AFTER;
        unsigned flags = SYNC_FILE_RANGE_WRITE | ((i & 1) ? waits : 0);
        if (range(alias, flags)) return 4;
        uint64_t submitted = tick();
        if (!(i & 1) && range(fd, waits)) return 5;
        uint64_t waited = tick();
        if (fsync(alias)) return 6;
        uint64_t synced = tick();
        uint64_t checked = synced;
#ifdef RANGE_VERIFY_LAST
        if (i == ROUNDS - 1)
#endif
        {
            if (pread(fd, actual, LENGTH, OFFSET) != LENGTH || memcmp(payload, actual, LENGTH)) return 7;
#ifdef RANGE_LEAD
            if (pread(fd, actual, LENGTH, FIRST) != LENGTH || memcmp(payload, actual, LENGTH)) return 7;
#endif
            checked = tick();
        }
        samples[i] = (struct sample){ written - start_write, start - written, submitted - start,
                                      waited - submitted, synced - waited, checked - synced,
                                      checked - first_write };
    }
#ifdef RANGE_READ_PEER
    if (lseek(peer, 0, SEEK_CUR) || close(peer)) return 13;
#endif
    if (lseek(fd, 0, SEEK_CUR) || close(fd) || close(alias)) return 8;
    FILE *report = fopen(RANGE_REPORT, "wx");
    if (!report) return 9;
    for (unsigned i = 0; i < ROUNDS; ++i) {
        struct sample s = samples[i];
#ifdef RANGE_READ_DIRTY
        fprintf(report, "DIRTY-READ round=%u read=%" PRIu64 "\n", i, dirty_read[i]);
        s.delay -= dirty_read[i];
#ifdef RANGE_READ_PEER
        fprintf(report, "PEER-READ round=%u read=%" PRIu64 "\n", i, peer_read[i]);
        s.delay -= peer_read[i];
#endif
#endif
        fprintf(report, "PERIODIC round=%u joined=%u write=%" PRIu64 " delay=%" PRIu64 " submit=%" PRIu64
                " wait=%" PRIu64 " sync=%" PRIu64 " cycle=%" PRIu64
                " verify=%" PRIu64 " elapsed=%" PRIu64 "\n",
                i, i & 1, s.write, s.delay, s.submit, s.wait, s.sync, s.submit + s.wait + s.sync,
                s.verify, s.elapsed);
    }
    fprintf(report, "PERIODIC-RANGE-PASS\n");
    return ferror(report) || fflush(report) || fsync(fileno(report)) || fclose(report);
}
