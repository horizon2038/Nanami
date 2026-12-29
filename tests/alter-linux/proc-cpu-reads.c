/* Run in a dedicated Debian guest with dense CPU IDs. */
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <sched.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/statfs.h>
#include <time.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "proc-cpu-reads line %d: %s\n", __LINE__, #expr); \
    exit(1); \
} } while (0)

static char reference[65536], sample[65536];
static const char cpuinfo[] = "/proc/cpuinfo";
static const char stat_file[] = "/proc/stat";

static size_t snapshot(const char *path, size_t chunk) {
    int fd = open(path, O_RDONLY | O_CLOEXEC);
    CHECK(fd >= 0);
    size_t used = 0;
    for (;;) {
        CHECK(chunk <= sizeof sample - used);
        ssize_t n = read(fd, sample + used, chunk);
        CHECK(n >= 0);
        if (!n) break;
        used += (size_t)n;
    }
    CHECK(used && !close(fd));
    sample[used] = 0;
    return used;
}

static void check_rows(const char *prefix, int cpus) {
    int rows = 0;
    size_t n = strlen(prefix);
    for (const char *p = sample; *p; ) {
        if (!strncmp(p, prefix, n) && p[n] >= '0' && p[n] <= '9') {
            CHECK(strtol(p + n, NULL, 10) == rows);
            ++rows;
        }
        p = strchr(p, '\n');
        CHECK(p);
        ++p;
    }
    CHECK(rows == cpus);
}

static uint64_t now(void) {
    struct timespec t;
    CHECK(!clock_gettime(CLOCK_MONOTONIC, &t));
    return (uint64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

static void check_clocksource(void) {
    DIR *dir = opendir("/sys/devices/system/clocksource/clocksource0");
    CHECK(dir);
    const char *names[] = {"current_clocksource", "available_clocksource"};
    char current[32] = {0};
    for (size_t i = 0; i < 2; ++i) {
        int fd = openat(dirfd(dir), names[i], O_RDONLY | O_CLOEXEC);
        CHECK(fd >= 0);
        struct statfs fs;
        struct stat info;
        CHECK(!fstatfs(fd, &fs) && fs.f_type == 0x62656572);
        CHECK(!fstat(fd, &info) && S_ISREG(info.st_mode) && (info.st_mode & 0777) == 0444);
        ssize_t n = read(fd, sample, sizeof current - 1);
        CHECK(n > 0 && read(fd, sample + n, 1) == 0);
        sample[n] = 0;
        CHECK(!strcmp(sample, "tsc\n") || !strcmp(sample, "hpet\n") || !strcmp(sample, "timer-server\n"));
        if (!i) memcpy(current, sample, n + 1);
        CHECK(!strcmp(current, sample));
        CHECK(pread(fd, sample, sizeof current, 1) == n - 1);
        CHECK(!memcmp(sample, current + 1, n - 1));
        CHECK(!close(fd));
        CHECK(openat(dirfd(dir), names[i], O_WRONLY) == -1 && errno == EROFS);
    }
    CHECK(!closedir(dir));
    printf("clocksource %s", current);
}

static void check_sets(int cpus) {
    char expected[32] = "0\n";
    if (cpus > 1) snprintf(expected, sizeof expected, "0-%d\n", cpus - 1);
    const char *names[] = {"online", "possible", "present", "offline"};
    DIR *dir = opendir("/sys/devices/system/cpu");
    CHECK(dir);
    unsigned seen = 0;
    struct dirent *entry;
    while ((entry = readdir(dir))) {
        for (size_t i = 0; i < 4; ++i) {
            if (strcmp(entry->d_name, names[i])) continue;
            CHECK(!(seen & (1u << i)));
            seen |= 1u << i;
            int fd = openat(dirfd(dir), names[i], O_RDONLY | O_CLOEXEC);
            CHECK(fd >= 0);
            struct statfs fs;
            CHECK(!fstatfs(fd, &fs) && fs.f_type == 0x62656572);
            const char *want = i == 3 ? "\n" : expected;
            CHECK(pread(fd, sample, sizeof sample, 1) == (ssize_t)strlen(want) - 1);
            CHECK(!memcmp(sample, want + 1, strlen(want) - 1));
            for (const char *p = want; *p; ++p) CHECK(read(fd, sample, 1) == 1 && sample[0] == *p);
            CHECK(read(fd, sample, 1) == 0 && !close(fd));
            CHECK(openat(dirfd(dir), names[i], O_WRONLY) == -1 && errno == EROFS);
        }
    }
    CHECK(seen == 15 && !closedir(dir));
}

int main(int argc, char **argv) {
    CHECK(argc == 1 || (argc == 2 && !strcmp(argv[1], "--sysfs")));
    cpu_set_t all, one;
    CHECK(!sched_getaffinity(0, sizeof all, &all));
    int cpus = CPU_COUNT(&all);
    CHECK(cpus > 0 && cpus <= 64 && CPU_ISSET(cpus - 1, &all));
    CHECK(sysconf(_SC_NPROCESSORS_ONLN) == cpus);
    size_t len = snapshot(cpuinfo, 4096);
    check_rows("processor\t: ", cpus);
    memcpy(reference, sample, len);
    snapshot(stat_file, 4096);
    check_rows("cpu", cpus);
    printf("online=%d bytes=%zu\n", cpus, len);

    for (int round = 0; round < 9; ++round) {
        uint64_t start = now();
        for (int i = 0; i < 128; ++i) {
            CHECK(sysconf(_SC_NPROCESSORS_ONLN) == cpus);
            CHECK(sysconf(_SC_NPROCESSORS_CONF) == cpus);
        }
        uint64_t elapsed = now() - start;
        CHECK(elapsed);
        printf("sysconf 0 %d 128 %" PRIu64 "\n", round, elapsed);
    }

    const struct { const char *file; size_t chunk; int reps; } cases[] = {
        {stat_file, 4096, 128}, {cpuinfo, 4096, 128}, {cpuinfo, 37, 32}, {cpuinfo, 1, 1},
    };
    for (size_t i = 0; i < sizeof cases / sizeof cases[0]; ++i) {
        for (int round = 0; round < 9; ++round) {
            uint64_t start = now();
            for (int j = 0; j < cases[i].reps; ++j) {
                size_t n = snapshot(cases[i].file, cases[i].chunk);
                if (cases[i].file == cpuinfo) CHECK(n == len && !memcmp(sample, reference, len));
                else check_rows("cpu", cpus);
            }
            uint64_t elapsed = now() - start;
            CHECK(elapsed);
            printf("%s %zu %d %d %" PRIu64 "\n", cases[i].file, cases[i].chunk,
                   round, cases[i].reps, elapsed);
        }
    }

    // Restrict just this task. The machine still has the same online CPUs.
    CPU_ZERO(&one);
    CPU_SET(cpus - 1, &one);
    CHECK(!sched_setaffinity(0, sizeof one, &one));
    CHECK(!sched_getaffinity(0, sizeof all, &all));
    CHECK(CPU_EQUAL(&all, &one));
    CHECK(sysconf(_SC_NPROCESSORS_ONLN) == cpus);
    CHECK(sysconf(_SC_NPROCESSORS_CONF) == cpus);
    CHECK(snapshot(cpuinfo, 7) == len && !memcmp(sample, reference, len));
    snapshot(stat_file, 37);
    check_rows("cpu", cpus);
    if (argc == 2) {
        check_sets(cpus);
        check_clocksource();
    }
    puts("PROC-CPU-PASS");
    return 0;
}
