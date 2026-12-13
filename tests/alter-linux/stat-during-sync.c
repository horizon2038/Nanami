/* Run in a private directory. The first argument selects the directory,
 * the second the results file. See tests/native-performance/writeback.md. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <stdatomic.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

enum { ROUNDS = 32, LIMIT = 32768, BYTES = 65536 };
struct sample { uint64_t begin, end; };
struct monitor {
    atomic_int ready, done;
    unsigned count;
    struct sample samples[LIMIT];
};

static uint64_t now(void) {
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t)) _exit(80);
    return (uint64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

static void delay(void) {
    const struct timespec pause = { .tv_nsec = 1000000 };
    if (nanosleep(&pause, NULL)) _exit(81);
}

static int check(int fd, ino_t inode) {
    struct statx st;
    unsigned fields = STATX_TYPE | STATX_MODE | STATX_INO | STATX_SIZE | STATX_NLINK;
    return !syscall(SYS_statx, fd, "", AT_EMPTY_PATH, fields, &st) &&
           (st.stx_mask & fields) == fields && st.stx_ino == inode &&
           st.stx_mode == (S_IFREG | 0600) && st.stx_nlink == 1 && st.stx_size == 1;
}

static _Noreturn void observe(struct monitor *m, int fd, ino_t inode) {
    atomic_store_explicit(&m->ready, check(fd, inode) ? 1 : -1, memory_order_release);
    while (!atomic_load_explicit(&m->done, memory_order_acquire)) {
        delay();
        uint64_t begin = now();
        if (!check(fd, inode)) _exit(82);
        uint64_t end = now();
        if (m->count == LIMIT) _exit(83);
        m->samples[m->count++] = (struct sample){ begin, end };
    }
    _exit(0);
}

int main(int argc, char **argv) {
    if (argc > 3 || chdir(argc > 1 ? argv[1] : "/tmp")) return 1;
    int file = open("observed", O_RDWR | O_CREAT | O_EXCL, 0600);
    int writer = open("synchronous", O_RDWR | O_CREAT | O_EXCL | O_SYNC, 0600);
    struct stat st;
    static unsigned char data[BYTES], readback[BYTES];
    if (file < 0 || writer < 0 || write(file, "x", 1) != 1 || fstat(file, &st) ||
        pwrite(writer, data, BYTES, 0) != BYTES || syncfs(writer)) return 2;
    int reader = open("observed", O_RDONLY);
    if (reader < 0 || !check(reader, st.st_ino)) return 3;
    struct monitor *m = mmap(NULL, sizeof(*m), PROT_READ | PROT_WRITE,
                             MAP_SHARED | MAP_ANONYMOUS, -1, 0);
    if (m == MAP_FAILED) return 4;
    atomic_init(&m->ready, 0);
    atomic_init(&m->done, 0);
    pid_t child = fork();
    if (child < 0) return 5;
    if (!child) observe(m, reader, st.st_ino);
    while (!atomic_load_explicit(&m->ready, memory_order_acquire)) delay();
    int failed = atomic_load(&m->ready) != 1;
    struct sample writes[ROUNDS];
    for (unsigned i = 0; i < ROUNDS && !failed; ++i) {
        memset(data, 32 + i, BYTES);
        uint64_t begin = now();
        ssize_t n = pwrite(writer, data, BYTES, 0);
        uint64_t end = now();
        writes[i] = (struct sample){ begin, end };
        failed = n != BYTES || end <= begin || pread(writer, readback, BYTES, 0) != BYTES ||
                 memcmp(data, readback, BYTES);
    }
    atomic_store_explicit(&m->done, 1, memory_order_release);
    int status;
    pid_t waited;
    do {
        waited = waitpid(child, &status, 0);
    } while (waited < 0 && errno == EINTR);
    if (failed || waited != child || !WIFEXITED(status) || WEXITSTATUS(status) ||
        !m->count || m->count > LIMIT) return 6;
    if (lseek(writer, 0, SEEK_CUR) || lseek(reader, 0, SEEK_CUR) ||
        close(writer) || close(reader) || close(file)) return 7;

    FILE *out = fopen(argc > 2 ? argv[2] : "nanami-mmap-result", "wx");
    if (!out) return 8;
    for (unsigned i = 0; i < ROUNDS; ++i) {
        const struct sample w = writes[i];
        uint64_t last = w.begin, gap = 0, longest = 0;
        unsigned count = 0;
        for (unsigned j = 0; j < m->count; ++j) {
            const struct sample s = m->samples[j];
            if (s.end < w.begin || s.begin >= w.end) continue;
            if (s.end - s.begin > longest) longest = s.end - s.begin;
            if (s.begin < w.begin || s.end >= w.end) continue;
            if (s.end - last > gap) gap = s.end - last;
            last = s.end;
            ++count;
        }
        if (w.end - last > gap) gap = w.end - last;
        fprintf(out, "SYNC round=%u write=%" PRIu64 " gap=%" PRIu64 " longest=%" PRIu64 " calls=%u\n",
                i, w.end - w.begin, gap, longest, count);
    }
    fprintf(out, "SYNC-STAT-PASS\n");
    return ferror(out) || fflush(out) || fsync(fileno(out)) || fclose(out);
}
