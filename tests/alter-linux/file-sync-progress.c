// Run on a private writable ext2 test mount. No timing output during a sample.
#define _GNU_SOURCE
#include <fcntl.h>
#include <inttypes.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

enum { ROUNDS = 6, CAPACITY = 65536 };
struct sample { uint64_t before, after; };
struct shared {
    atomic_int command, ready;
    unsigned count;
    struct sample samples[CAPACITY];
};

static uint64_t ns(void) {
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now)) _exit(50);
    return (uint64_t)now.tv_sec * 1000000000 + now.tv_nsec;
}

static int check_stat(int fd, ino_t ino) {
    struct statx st;
    unsigned mask = STATX_INO | STATX_TYPE | STATX_SIZE;
    return statx(fd, "", AT_EMPTY_PATH, mask, &st) == 0 &&
           (st.stx_mask & mask) == mask && st.stx_ino == ino &&
           S_ISREG(st.stx_mode) && st.stx_size == 1;
}

static int probe(struct shared *s, int reader) {
    // Unlike getpid or uname, getpgid needs the controller's job-control state.
    pid_t group = getpgid(0);
    if (group < 0) return 1;
    struct stat file = {0};
    if (reader >= 0 && (fstat(reader, &file) || !check_stat(reader, file.st_ino))) return 3;
    for (int i = 0; i < ROUNDS; i++) {
        atomic_store(&s->ready, i * 2 + 1);
        while (atomic_load(&s->command) == i * 3) sched_yield();
        unsigned n = 0;
        while (atomic_load(&s->command) == i * 3 + 1) {
            uint64_t a = ns();
            if (reader >= 0 ? !check_stat(reader, file.st_ino) : getpgid(0) != group) return 2;
            uint64_t b = ns();
            if (n < CAPACITY) s->samples[n++] = (struct sample){a, b};
        }
        s->count = n;
        atomic_store(&s->ready, i * 2 + 2);
        while (atomic_load(&s->command) == i * 3 + 2) sched_yield();
    }
    return 0;
}

int main(int argc, char **argv) {
    if (argc > 2 || (argc == 2 && strcmp(argv[1], "--statx"))) return 11;
    alarm(60);
    struct shared *s = mmap(NULL, sizeof(*s), PROT_READ | PROT_WRITE,
                            MAP_SHARED | MAP_ANONYMOUS, -1, 0);
    if (s == MAP_FAILED) return 1;
    atomic_init(&s->ready, 0);
    atomic_init(&s->command, 0);
    char path[] = "./sync-progress-XXXXXX";
    int file = mkstemp(path);
    if (file < 0 || unlink(path)) return 2;
    int reader = -1;
    if (argc == 2) {
        char other[] = "./sync-observed-XXXXXX";
        int writer = mkstemp(other);
        if (writer < 0 || write(writer, "x", 1) != 1 || close(writer)) return 12;
        reader = open(other, O_RDONLY);
        if (reader < 0 || unlink(other)) return 13;
    }
    pid_t child = fork();
    if (child < 0) return 3;
    if (!child) {
        alarm(59);
        int result = probe(s, reader);
        if (result) atomic_store(&s->ready, -1);
        _exit(result);
    }
    static unsigned char payload[65536];
    uint64_t duration[ROUNDS], longest_gap[ROUNDS];
    unsigned hits[ROUNDS] = {0}, total[ROUNDS];
    for (int i = 0; i < ROUNDS; i++) {
        payload[0] = i + 1;
        if (pwrite(file, payload, sizeof(payload), 0) != sizeof(payload)) return 4;
        while (atomic_load(&s->ready) != i * 2 + 1) {
            if (atomic_load(&s->ready) < 0) return 10;
            sched_yield();
        }
        uint64_t start = ns();
        atomic_store(&s->command, i * 3 + 1);
        if (i % 2 ? fdatasync(file) : fsync(file)) return 5;
        uint64_t end = ns();
        atomic_store(&s->command, i * 3 + 2);
        while (atomic_load(&s->ready) != i * 2 + 2) {
            if (atomic_load(&s->ready) < 0) return 10;
            sched_yield();
        }
        if (end < start) return 6;
        duration[i] = end - start;
        total[i] = s->count;
        // Include the edges. If the controller blocks for the entire sync,
        // the probe may only return after the parent has already resumed.
        uint64_t previous = start, gap = 0;
        for (unsigned j = 0; j < total[i]; j++) {
            struct sample x = s->samples[j];
            if (x.after < x.before || x.before < previous) return 7;
            if (x.before > start + duration[i]/4 && x.after < end - duration[i]/4) hits[i]++;
            if (x.after >= end) break;
            if (x.after - previous > gap) gap = x.after - previous;
            previous = x.after;
        }
        longest_gap[i] = end - previous > gap ? end - previous : gap;
        unsigned char check;
        if (pread(file, &check, 1, 0) != 1 || check != payload[0]) return 8;
        atomic_store(&s->command, i * 3 + 3);
    }
    int status;
    if (waitpid(child, &status, 0) != child || status || close(file)) return 9;
    if (reader >= 0 && close(reader)) return 14;
    for (int i = 0; i < ROUNDS; i++)
        printf("%s ns=%" PRIu64 " middle=%u sampled=%u gap_ns=%" PRIu64 "\n",
               i % 2 ? "fdatasync" : "fsync", duration[i], hits[i], total[i], longest_gap[i]);
    return 0;
}
