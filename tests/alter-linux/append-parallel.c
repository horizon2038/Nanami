/* Append fixed-size records from independent file descriptions, then
 * check that each writer's records are intact and in order. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

enum { WRITERS = 4, RECORDS = 1024, SAMPLES = 5 };

struct record {
    uint32_t writer, index;
    unsigned char fill[56];
};

static uint64_t now(void) {
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t)) exit(90);
    return (uint64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

static int check_offsets(const char *path, int separate) {
    int fd = open(path, O_RDWR | O_APPEND);
    int alias = dup(fd);
    char data[6];
    if (fd < 0 || alias < 0 || write(separate, "ABCD", 4) != 4) return 1;
    if (write(fd, "a", 1) != 1 || lseek(alias, 0, SEEK_CUR) != 5) return 2;
    if (pwrite(alias, "b", 1, 0) != 1 || lseek(fd, 0, SEEK_CUR) != 5) return 3;
    if (pread(separate, data, 6, 0) != 6 || memcmp(data, "ABCDab", 6)) return 4;
    if (ftruncate(separate, 2) || write(alias, "XY", 2) != 2) return 5;
    if (lseek(fd, 0, SEEK_CUR) != 4 || lseek(separate, 0, SEEK_CUR) != 4) return 6;
    if (pread(separate, data, 6, 0) != 4 || memcmp(data, "ABXY", 4)) return 7;
    if (close(alias) || close(fd)) return 8;
    return 0;
}

static struct record make_record(unsigned writer, unsigned index) {
    struct record r = { .writer = writer, .index = index };
    memset(r.fill, (writer * 113 + index) % 251, sizeof(r.fill));
    return r;
}

static int write_records(int fd, unsigned id, unsigned writers, int append) {
    for (unsigned i = 0; i < RECORDS / writers; ++i) {
        struct record r = make_record(id, i);
        off_t off = (i * writers + id) * sizeof(r);
        ssize_t n = append ? write(fd, &r, sizeof(r)) : pwrite(fd, &r, sizeof(r), off);
        if (n != sizeof(r)) return 1;
    }
    return 0;
}

static int sample(const char *path, int reader, unsigned writers, int append, uint64_t *ns) {
    static struct record data[RECORDS];
    int fds[WRITERS], gate[2];
    pid_t pids[WRITERS];
    if (ftruncate(reader, 0) || pipe(gate)) return 10;
    for (unsigned i = 0; i < writers; ++i) {
        fds[i] = open(path, O_WRONLY | (append ? O_APPEND : 0));
        if (fds[i] < 0) return 11;
    }
    unsigned count = 0;
    for (; count < writers; ++count) {
        pid_t child = fork();
        if (child < 0) break;
        if (child == 0) {
            char go;
            close(gate[1]);
            if (read(gate[0], &go, 1) != 1) _exit(2);
            _exit(write_records(fds[count], count, writers, append));
        }
        pids[count] = child;
    }
    close(gate[0]);
    uint64_t start = now();
    char go[WRITERS] = {0};
    int failed = count != writers || write(gate[1], go, writers) != (ssize_t)writers;
    close(gate[1]);
    for (unsigned i = 0; i < count; ++i) {
        int status;
        pid_t child;
        do child = waitpid(pids[i], &status, 0); while (child < 0 && errno == EINTR);
        if (child != pids[i] || !WIFEXITED(status) || WEXITSTATUS(status)) failed = 1;
    }
    *ns = now() - start;
    for (unsigned i = 0; i < writers; ++i) if (close(fds[i])) failed = 1;
    if (failed) return 12;
    if (lseek(reader, 0, SEEK_END) != sizeof(data)) return 13;
    if (pread(reader, data, sizeof(data), 0) != sizeof(data)) return 14;
    unsigned next[WRITERS] = {0};
    for (unsigned i = 0; i < RECORDS; ++i) {
        unsigned id = data[i].writer;
        if (id >= writers || next[id] >= RECORDS / writers) return 15;
        struct record expected = make_record(id, next[id]++);
        if (memcmp(&data[i], &expected, sizeof(expected))) return 16;
        if (!append && id != i % writers) return 17;
    }
    return 0;
}

int main(void) {
    char path[] = "./nanami-append-XXXXXX";
    int reader = mkstemp(path);
    if (reader < 0) { perror("mkstemp"); return 1; }
    int rc = check_offsets(path, reader);
    for (int round = 0; !rc && round <= SAMPLES; ++round) {
        for (int j = 0; j < 4; ++j) {
            int which = (round + j) % 4;
            unsigned writers = which & 1 ? WRITERS : 1;
            int append = which >= 2;
            uint64_t ns;
            rc = sample(path, reader, writers, append, &ns);
            if (rc) break;
            if (round) printf("APPEND-PERF op=%s writers=%u records=%d ns=%" PRIu64 "\n",
                              append ? "append" : "pwrite", writers, RECORDS, ns);
        }
    }
    if (close(reader) || unlink(path)) return 20;
    if (rc) { fprintf(stderr, "failure at check %d\n", rc); return rc; }
    puts("APPEND-PERF-PASS");
    return 0;
}
