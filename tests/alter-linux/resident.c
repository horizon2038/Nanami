/* Measure a cached pread during periodic writeback on a private test image.
 * RESIDENT_DATA and RESIDENT_REPORT will be overwritten. See writeback.md
 * in tests/native-performance for the build flags and output format. */
#define _GNU_SOURCE
#include <fcntl.h>
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
enum { rounds = 6, count = 1024, warm = 256 };
static unsigned char original[4096], page[4096], dirty[512 * 1024], check[sizeof(dirty)];
static uint64_t elapsed[rounds][count], start[rounds][count], before[warm];
static struct measurement {
    unsigned n;
    uint64_t write, sync, window;
} stats[rounds];
static uint64_t now(void) {
    struct timespec tm;
    if (clock_gettime(CLOCK_MONOTONIC, &tm)) _exit(2);
    return tm.tv_sec * UINT64_C(1000000000) + tm.tv_nsec;
}
#define CHECK(x) do { if (!(x)) return __LINE__; } while (0)
int main(void) {
    int writer = open(RESIDENT_DATA, O_RDWR), reader = open(RESIDENT_ELF, O_RDONLY);
    CHECK(writer >= 0 && reader >= 0);
    CHECK(pread(reader, original, sizeof(original), 0) == sizeof(original));
    CHECK(!memcmp(original, "\177ELF", 4));
    for (int i = 0; i < warm; ++i) {
        uint64_t t = now();
        ssize_t bytes = pread(reader, page, sizeof(page), 0);
        before[i] = now() - t;
        CHECK(bytes == sizeof(page) && !memcmp(page, original, sizeof(page)));
    }
    for (unsigned r = 0; r < rounds; ++r) {
        memset(dirty, 0x40 + r, sizeof(dirty));
        uint64_t t = now();
        ssize_t wrote = pwrite(writer, dirty, sizeof(dirty), 0);
        stats[r].write = now() - t;
        CHECK(wrote == sizeof(dirty));
        CHECK(pread(reader, page, sizeof(page), 0) == sizeof(page));
        CHECK(!memcmp(page, original, sizeof(page)));
        t = now();
        while (now() - t < UINT64_C(1650000000)) {
            const struct timespec delay = { .tv_nsec = 5000000 };
            CHECK(nanosleep(&delay, NULL) == 0);
            unsigned i = stats[r].n++;
            CHECK(i < count);
            uint64_t a = now();
            ssize_t bytes = pread(reader, page, sizeof(page), 0);
            uint64_t b = now();
            start[r][i] = a - t;
            elapsed[r][i] = b - a;
            CHECK(bytes == sizeof(page) && !memcmp(page, original, sizeof(page)));
        }
        stats[r].window = now() - t;
        t = now();
        CHECK(fsync(writer) == 0);
        stats[r].sync = now() - t;
        CHECK(pread(writer, check, sizeof(check), 0) == sizeof(check));
        CHECK(!memcmp(check, dirty, sizeof(check)));
    }
    CHECK(lseek(reader, 0, SEEK_CUR) == 0 && lseek(writer, 0, SEEK_CUR) == 0);
    CHECK(close(writer) == 0 && close(reader) == 0);
    FILE *f = fopen(RESIDENT_REPORT, "w");
    CHECK(f);
    for (int i = 0; i < warm; ++i) fprintf(f, "%" PRIu64 " ", before[i]);
    fputs("\n", f);
    for (unsigned r = 0; r < rounds; ++r) {
        fprintf(f, "%u %u %" PRIu64 " %" PRIu64 " %" PRIu64 "\n",
            r, stats[r].n, stats[r].write, stats[r].sync, stats[r].window);
        for (unsigned i = 0; i < stats[r].n; ++i) {
            fprintf(f, "%" PRIu64 " %" PRIu64 "\n", start[r][i], elapsed[r][i]);
        }
    }
    fputs("RESIDENT-PASS\n", f);
    return fflush(f) || fsync(fileno(f)) || fclose(f);
}
