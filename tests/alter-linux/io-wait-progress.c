/* Give the reader a cold 4 MiB file of 0x5a and throttle the test disk.
 * Count only peer calls wholly inside the middle half of one pread. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdatomic.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

enum { BYTES = 4 * 1024 * 1024, SAMPLES = 8192 };
struct interval { uint64_t start, pid_done, stat_done; };
struct progress {
    atomic_int ready, done;
    size_t count;
    struct interval times[SAMPLES];
};

static uint64_t now(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts)) _exit(10);
    return (uint64_t)ts.tv_sec * 1000000000 + ts.tv_nsec;
}

static int peer(struct progress *p) {
    int fd = open("/etc/passwd", O_RDONLY);
    struct statx initial, current;
    pid_t pid = getpid();
    if (fd < 0 || statx(fd, "", AT_EMPTY_PATH, STATX_BASIC_STATS, &initial)) return 11;
    atomic_store(&p->ready, 1);
    while (!atomic_load(&p->done)) {
        if (p->count == SAMPLES) return 12;
        struct interval *i = &p->times[p->count++];
        i->start = now();
        if (syscall(SYS_getpid) != pid) return 13;
        i->pid_done = now();
        if (statx(fd, "", AT_EMPTY_PATH, STATX_BASIC_STATS, &current)
            || current.stx_ino != initial.stx_ino || current.stx_size != initial.stx_size) return 14;
        i->stat_done = now();
        usleep(5000);
    }
    return 0;
}

int main(int argc, char **argv) {
    if (argc != 2) return 1;
    int fd = open(argv[1], O_RDONLY);
    struct progress *p = mmap(NULL, sizeof(*p), PROT_READ | PROT_WRITE,
                               MAP_SHARED | MAP_ANONYMOUS, -1, 0);
    if (fd < 0 || p == MAP_FAILED) return 2;
    atomic_init(&p->ready, 0);
    atomic_init(&p->done, 0);
    pid_t child = fork();
    if (child < 0) return 3;
    if (!child) _exit(peer(p));
    unsigned char *buf = malloc(BYTES);
    if (!buf) return 4;
    for (int j = 0; j < BYTES; j += 4096) ((volatile unsigned char *)buf)[j] = 0;
    for (int j = 0; j < 3000 && !atomic_load(&p->ready); ++j) usleep(1000);
    if (!atomic_load(&p->ready)) return 5;
    usleep(20000);
    uint64_t begin = now();
    ssize_t n = pread(fd, buf, BYTES, 0);
    uint64_t end = now();
    atomic_store(&p->done, 1);
    int status;
    if (waitpid(child, &status, 0) != child || !WIFEXITED(status) || WEXITSTATUS(status)) return 6;
    if (n != BYTES || lseek(fd, 0, SEEK_CUR) != 0 || end <= begin) return 7;
    for (int j = 0; j < BYTES; ++j) if (buf[j] != 0x5a) return 8;
    uint64_t lo = begin + (end - begin) / 4, hi = end - (end - begin) / 4;
    size_t ids = 0, stats = 0;
    for (size_t j = 0; j < p->count; ++j) {
        struct interval *i = &p->times[j];
        ids += i->start >= lo && i->pid_done <= hi;
        stats += i->pid_done >= lo && i->stat_done <= hi;
    }
    printf("IO-WAIT bytes=%zd elapsed_us=%llu middle_getpid=%zu middle_statx=%zu samples=%zu\n",
           n, (unsigned long long)((end - begin) / 1000), ids, stats, p->count);
    return 0;
}
