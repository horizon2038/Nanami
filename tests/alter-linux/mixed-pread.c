/* Revisit the oldest part of a 1 MiB working set with a one-page gap.
 * The guest opens the patterned fixture read-only and checks every byte.
 * The only file created is the exclusive result file after timing ends. */
#define _GNU_SOURCE
#include <fcntl.h>
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

enum { PAGE = 4096, LENGTH = 512 * 1024, ROUNDS = 12 };
static unsigned char actual[LENGTH + 1], expected[4 * 1024 * 1024];
static struct sample {
    uint64_t fill, revisit, repeat, elapsed;
} samples[ROUNDS];

static uint64_t tick(void) {
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t)) _exit(90);
    return (uint64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

static uint64_t fetch(int fd, unsigned offset) {
    actual[LENGTH] = 0xca;
    uint64_t start = tick();
    ssize_t bytes = pread(fd, actual, LENGTH, offset);
    uint64_t elapsed = tick() - start;
    if (bytes != LENGTH || actual[LENGTH] != 0xca || memcmp(actual, expected + offset, LENGTH))
        _exit(91);
    return elapsed;
}

int main(int argc, char **argv) {
    if (argc > 3) return 1;
    int fd = open(argc > 1 ? argv[1] : "/usr/share/nanami-bulk-pattern", O_RDONLY);
    struct stat st;
    if (fd < 0 || fstat(fd, &st) || !S_ISREG(st.st_mode) || st.st_size != 4194321) return 2;
    for (unsigned p = 0; p < sizeof(expected); ++p)
        expected[p] = (uint8_t)(p + (p >> 8) + 17 * (p >> 12));

    uint64_t start = tick();
    for (unsigned i = 0; i < ROUNDS; ++i) {
        unsigned base = 128 * 1024 + (i % 3) * 2 * LENGTH;
        uint64_t fill = fetch(fd, base + PAGE);
        fill += fetch(fd, base + PAGE + LENGTH);
        uint64_t revisit = fetch(fd, base);
        uint64_t repeat = fetch(fd, base);
        samples[i] = (struct sample){fill, revisit, repeat, tick() - start};
    }
    if (lseek(fd, 0, SEEK_CUR) || close(fd)) return 3;
    FILE *report = fopen(argc > 2 ? argv[2] : "/tmp/nanami-mmap-result", "wx");
    if (!report) return 4;
    for (unsigned i = 0; i < ROUNDS; ++i) {
        struct sample s = samples[i];
        fprintf(report, "MIXED round=%u fill=%" PRIu64 " revisit=%" PRIu64
                " repeat=%" PRIu64 " elapsed=%" PRIu64 "\n",
                i, s.fill, s.revisit, s.repeat, s.elapsed);
    }
    fprintf(report, "MIXED-PREAD-PASS\n");
    return ferror(report) || fflush(report) || fsync(fileno(report)) || fclose(report);
}
