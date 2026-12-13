/* Run once per fresh, private guest snapshot. See tests/native-performance/writeback.md.
 * SYNC_DIR contains the two files and the namespace fixture. SYNC_REPORT
 * receives the buffered timings once all checks have completed. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <linux/stat.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#ifndef SYNC_CHMOD
#define SYNC_CHMOD 1
#endif

_Static_assert(SYNC_CHMOD >= 0 && SYNC_CHMOD <= 2, "SYNC_CHMOD must be 0, 1 or 2");
enum {
    SMALL = 16 * 1024, LARGE = 512 * 1024, PEER_WRITE = 64 * 1024,
    GROUP = 8, PHASE = 4 * GROUP, ROUNDS = SYNC_CHMOD == 2 ? 2 * PHASE : PHASE,
    SAMPLES = ROUNDS * 256
};
static unsigned char data[LARGE], actual[LARGE];
static const char peer_path[] = SYNC_DIR "/nanami-scoped-sync-b";

struct sample { uint64_t begin, end; unsigned round; };
struct measurement {
    uint64_t write_b, write_a;
    uint64_t begin, end, other, idle, reset, cycle;
};
struct shared {
    atomic_uint ready, done, round;
    unsigned count;
    struct sample samples[SAMPLES];
};

static uint64_t tick(void) {
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now)) _exit(90);
    return (uint64_t)now.tv_sec * 1000000000 + now.tv_nsec;
}

static _Noreturn void monitor(struct shared *shared, int statfd) {
    struct timespec delay = { .tv_nsec = 1000000 };
    atomic_store_explicit(&shared->ready, 1, memory_order_release);
    while (!atomic_load_explicit(&shared->done, memory_order_acquire) && shared->count < SAMPLES) {
        if (nanosleep(&delay, NULL)) _exit(93);
        uint64_t start = tick();
        unsigned round = atomic_load_explicit(&shared->round, memory_order_acquire);
        if (round & 1) {
            struct statx info;
            if (syscall(SYS_statx, statfd, "", AT_EMPTY_PATH, STATX_SIZE, &info) || info.stx_size < LARGE) _exit(91);
        } else if (syscall(SYS_getpid) <= 0) {
            _exit(92);
        }
        shared->samples[shared->count++] = (struct sample){ start, tick(), round };
    }
    _exit(0);
}

static int match(int fd, size_t length, off_t offset) {
    return pread(fd, actual, length, offset) == (ssize_t)length && !memcmp(actual, data, length);
}

static int namespace_fixture(void) {
    const char *root = SYNC_DIR "/nanami-scoped-sync-dir";
    const char *first_dir = SYNC_DIR "/nanami-scoped-sync-dir/from";
    const char *second_dir = SYNC_DIR "/nanami-scoped-sync-dir/to";
    const char *old = SYNC_DIR "/nanami-scoped-sync-dir/from/source";
    const char *replaced = SYNC_DIR "/nanami-scoped-sync-dir/to/destination";
    const char *alias = SYNC_DIR "/nanami-scoped-sync-dir/to/alias";
    if (mkdir(root, 0700) || mkdir(first_dir, 0700) || mkdir(second_dir, 0700)) return 20;
    int from = open(first_dir, O_RDONLY | O_DIRECTORY);
    int to = open(second_dir, O_RDONLY | O_DIRECTORY);
    int file = open(old, O_WRONLY | O_CREAT | O_EXCL, 0600);
    int target = open(replaced, O_WRONLY | O_CREAT | O_EXCL, 0600);
    if (from < 0 || to < 0 || file < 0 || target < 0) return 21;
    if (write(file, "new", 3) != 3 || write(target, "old", 3) != 3 || close(target)) return 22;
    if (fsync(from) || fsync(to) || rename(old, replaced) || link(replaced, alias) ||
        fsync(from) || fsync(to)) return 23;
    struct stat moved, linked;
    if (stat(old, &moved) != -1 || errno != ENOENT ||
        stat(replaced, &moved) || stat(alias, &linked) ||
        moved.st_ino != linked.st_ino || linked.st_nlink != 2) return 24;
    if (fchmod(file, 0640) || fdatasync(file) || fsync(file)) return 25;
    if (fstat(file, &moved) || (moved.st_mode & 0777) != 0640) return 26;
    int result = open(alias, O_RDONLY);
    char bytes[3];
    if (result < 0 || read(result, bytes, sizeof(bytes)) != 3 || memcmp(bytes, "new", 3)) return 27;
    if (unlink(alias) || fsync(to) || close(result) || close(file) || close(from) || close(to)) return 28;
    return 0;
}

static int measure(struct shared *shared, int a, int b, struct measurement *rounds) {
    /* The last trial of every group includes the cost of making B durable. */
    for (unsigned round = 0; round < ROUNDS; round++) {
        const unsigned phase = round % PHASE;
        const int change_mode = SYNC_CHMOD == 1 || round >= PHASE;
        if (round == PHASE) {
            /* Reuse the same allocated blocks, starting with durable zeros. */
            memset(data, 0, sizeof(data));
            if (pwrite(a, data, SMALL * 2, 0) != SMALL * 2 ||
                pwrite(b, data, LARGE, 0) != LARGE || syncfs(a)) return 41;
        }
        uint64_t cycle_start = tick();
        const int dirty = phase >= PHASE / 2;
        const int both = phase >= GROUP && phase < 3 * GROUP;
        const mode_t mode = !change_mode || (round & 1) ? 0600 : 0640;
        if (change_mode && fchmod(b, mode)) return 12;

        uint64_t reset_end = tick();
        for (size_t i = 0; i < LARGE; i++) data[i] = (unsigned char)(i % 239 + ((round & 15) ^ 8));
        uint64_t write_begin = tick();
        for (size_t offset = 0; offset < LARGE; offset += PEER_WRITE) {
            if (pwrite(b, data + offset, PEER_WRITE, offset) != PEER_WRITE) return 5;
        }
        uint64_t write_middle = tick();
        if (dirty && pwrite(a, data, SMALL, SMALL) != SMALL) return 5;
        uint64_t write_end = tick();
        atomic_store_explicit(&shared->round, round, memory_order_release);
        uint64_t start = tick();
        if (round & 1 ? fdatasync(a) : fsync(a)) return 6;
        uint64_t end = tick();
        if ((both || (phase + 1) % GROUP == 0) && fsync(b)) return 7;
        uint64_t other = tick() - end;
        struct stat peer;
        if (!dirty) {
            static unsigned char zeros[SMALL * 2];
            if (pread(a, actual, sizeof(zeros), 0) != sizeof(zeros) || memcmp(actual, zeros, sizeof(zeros))) return 13;
        }
        if ((dirty && !match(a, SMALL, SMALL)) || !match(b, LARGE, 0) || pread(a, actual, 1, SMALL * 2) != 0 ||
            fstat(b, &peer) || peer.st_size != LARGE || (peer.st_mode & 0777) != mode) return 8;
        uint64_t idle_start = tick();
        for (unsigned i = 0; i < 16; i++) if (fsync(a)) return 9;
        uint64_t cycle_end = tick();
        rounds[round] = (struct measurement){ write_middle - write_begin, write_end - write_middle,
            start, end, other, cycle_end - idle_start, reset_end - cycle_start, cycle_end - cycle_start };
    }
    return 0;
}

int main(void) {
    int a = open(SYNC_DIR "/nanami-scoped-sync-a", O_RDWR | O_CREAT | O_EXCL, 0600);
    if (a < 0) return 1;
    int b = open(peer_path, O_RDWR | O_CREAT | O_EXCL, 0600);
    if (b < 0) return 1;
    int observer = open(peer_path, O_RDONLY);
    if (observer < 0 || pwrite(a, data, SMALL * 2, 0) != SMALL * 2 ||
        pwrite(b, data, LARGE, 0) != LARGE || syncfs(a)) return 1;
    struct shared *shared = mmap(NULL, sizeof(*shared), PROT_READ | PROT_WRITE,
                                MAP_ANONYMOUS | MAP_SHARED, -1, 0);
    if (shared == MAP_FAILED) return 2;
    atomic_init(&shared->ready, 0);
    atomic_init(&shared->done, 0);
    atomic_init(&shared->round, 0);
    pid_t child = fork();
    if (child < 0) return 3;
    if (child == 0) monitor(shared, observer);
    while (!atomic_load_explicit(&shared->ready, memory_order_acquire)) {
        struct timespec delay = { .tv_nsec = 1000000 };
        nanosleep(&delay, NULL);
    }
    struct measurement rounds[ROUNDS];
    int result = measure(shared, a, b, rounds);
    atomic_store_explicit(&shared->done, 1, memory_order_release);
    int status;
    pid_t waited;
    do {
        waited = waitpid(child, &status, 0);
    } while (waited < 0 && errno == EINTR);
    if (waited != child || !WIFEXITED(status) || WEXITSTATUS(status) != 0) return 10;
    if (result) return result;
    if (shared->count == SAMPLES) return 14;
    if (lseek(a, 0, SEEK_CUR) || lseek(b, 0, SEEK_CUR)) return 15;
    static const unsigned char zeros[SMALL];
    if (pread(a, actual, SMALL, 0) != SMALL || memcmp(actual, zeros, SMALL)) return 17;
    if (close(observer) || close(a) || close(b)) return 16;
    int namespace_result = namespace_fixture();
    if (namespace_result) return namespace_result;
    FILE *report = fopen(SYNC_REPORT, "wx");
    if (!report) return 11;
    for (unsigned round = 0; round < ROUNDS; round++) {
        struct measurement m = rounds[round];
        uint64_t previous = m.begin, max_gap = 0, max_op = 0;
        unsigned calls = 0;
        for (unsigned i = 0; i < shared->count; i++) {
            struct sample s = shared->samples[i];
            if (s.round != round || s.begin < m.begin || s.end >= m.end) continue;
            if (s.end - previous > max_gap) max_gap = s.end - previous;
            previous = s.end;
            if (s.end - s.begin > max_op) max_op = s.end - s.begin;
            calls++;
        }
        if (m.end - previous > max_gap) max_gap = m.end - previous;
        fprintf(report, "SYNC round=%u statx=%u target=%" PRIu64 " other=%" PRIu64
                        " write_b=%" PRIu64 " write_a=%" PRIu64 " idle16=%" PRIu64 " gap=%" PRIu64 " max_call=%" PRIu64
                        " calls=%u reset=%" PRIu64 " cycle=%" PRIu64 "\n",
                round, round & 1, m.end - m.begin, m.other, m.write_b, m.write_a, m.idle, max_gap, max_op, calls,
                m.reset, m.cycle);
    }
    fprintf(report, "SCOPED-SYNC-NAMESPACE-PASS\n");
    fprintf(report, "SCOPED-SYNC-PASS\n");
    return ferror(report) || fflush(report) || fsync(fileno(report)) || fclose(report);
}
