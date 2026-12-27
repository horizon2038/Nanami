/* Dedicated x86-64 QEMU guest with dense APIC IDs, one socket and one
 * thread per core. Compare the effective mask with actual execution. */
#define _GNU_SOURCE
#include <cpuid.h>
#include <errno.h>
#include <pthread.h>
#include <sched.h>
#include <stdint.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "affinity line %d cpu=%u errno=%d\n", __LINE__, cpu(), errno); \
    _exit(1); \
} } while (0)

static unsigned cpu(void) {
    unsigned a, b, c, d;
    __cpuid(1, a, b, c, d);
    return b >> 24;
}

static uint64_t get_mask(int tid) {
    uint64_t words[] = {0, UINT64_MAX};
    CHECK(syscall(SYS_sched_getaffinity, tid, sizeof words, words) == 8);
    CHECK(words[1] == UINT64_MAX);
    return words[0];
}

static void set_mask(int tid, uint64_t mask) {
    CHECK(syscall(SYS_sched_setaffinity, tid, sizeof mask, &mask) == 0);
}

static void read_self(const char *file, char *buffer, size_t capacity) {
    char path[96];
    int n = snprintf(path, sizeof path, "/proc/self/task/%ld/%s", syscall(SYS_gettid), file);
    CHECK(n > 0 && (size_t)n < sizeof path);
    FILE *stream = fopen(path, "r");
    CHECK(stream);
    size_t used = fread(buffer, 1, capacity - 1, stream);
    CHECK(used && !ferror(stream) && !fclose(stream));
    buffer[used] = 0;
}

static void check_proc(uint64_t mask) {
    char buffer[4096];
    read_self("status", buffer, sizeof buffer);
    char *row = strstr(buffer, "\nCpus_allowed:\t");
    CHECK(row);
    char *end;
    uint64_t value = strtoull(strchr(row, '\t') + 1, &end, 16);
    if (*end == ',') {
        value = (value << 32) | strtoull(end + 1, &end, 16);
    }
    CHECK(*end == '\n' && value == mask);
    read_self("stat", buffer, sizeof buffer);
    row = strrchr(buffer, ')');
    CHECK(row && row[1] == ' ');
    row += 2;
    for (int field = 3; field < 39; ++field) {
        row = strchr(row, ' ');
        CHECK(row);
        ++row;
    }
    unsigned long assigned = strtoul(row, &end, 10);
    CHECK(end != row && *end == ' ' && assigned < 64 && (mask & (UINT64_C(1) << assigned)));
}

static void check_self(uint64_t mask) {
    for (int i = 0; i < 32; i++) {
        CHECK(get_mask(0) == mask);
        unsigned id = cpu();
        CHECK(id < 64 && (mask & (UINT64_C(1) << id)));
        unsigned reported[] = {UINT32_MAX, UINT32_MAX, UINT32_MAX};
        CHECK(!syscall(SYS_getcpu, reported, reported + 1, NULL));
        CHECK(reported[0] == id && reported[1] == 0 && reported[2] == UINT32_MAX);
    }
    check_proc(mask);
}

static uint64_t last;
static atomic_int stage, peer_tid;

static void *peer(void *unused) {
    (void)unused;
    check_proc(last);
    check_self(last);
    int tid = syscall(SYS_gettid);
    CHECK(tid > 0);
    atomic_store(&peer_tid, tid);
    for (int i = 0; i < 256; ++i) CHECK(syscall(SYS_gettid) == tid);
    atomic_store(&stage, 1);
    while (atomic_load(&stage) == 1) CHECK(syscall(SYS_gettid) == tid);
    check_self(1);
    return NULL;
}

int main(int argc, char **argv) {
    long cores = sysconf(_SC_NPROCESSORS_ONLN);
    CHECK(cores == 1 || cores == 4);
    uint64_t all = (UINT64_C(1) << cores) - 1;
    last = UINT64_C(1) << (cores - 1);
    if (argc == 2 && !strcmp(argv[1], "exec")) {
        check_proc(last);
        check_self(last);
        return 0;
    }
    CHECK(argc == 1);
    check_proc(all);
    cpu_set_t cpus;
    CHECK(!sched_getaffinity(0, sizeof cpus, &cpus));
    printf("AFFINITY online=%ld available=%d\n", cores, CPU_COUNT(&cpus));
    CHECK(CPU_COUNT(&cpus) == cores);
    CHECK(!syscall(SYS_getcpu, NULL, NULL, NULL));
    CHECK(syscall(SYS_getcpu, (void *)1, NULL, NULL) == -1 && errno == EFAULT);
    check_self(all);
    uint64_t offline = UINT64_C(1) << cores;
    CHECK(syscall(SYS_sched_setaffinity, 0, sizeof offline, &offline) == -1 && errno == EINVAL);
    check_self(all);
    set_mask(0, last | offline);
    check_self(last);
    pid_t child = fork();
    CHECK(child >= 0);
    if (!child) {
        check_proc(last);
        check_self(last);
        execl(argv[0], argv[0], "exec", (char *)NULL);
        _exit(2);
    }
    int status;
    CHECK(waitpid(child, &status, 0) == child && !status);
    pthread_t thread;
    CHECK(!pthread_create(&thread, NULL, peer, NULL));
    while (!atomic_load(&stage)) CHECK(!sched_yield());
    int tid = atomic_load(&peer_tid);
    CHECK(get_mask(tid) == last);
    set_mask(tid, 1);
    CHECK(get_mask(tid) == 1);
    check_self(last);
    atomic_store(&stage, 2);
    CHECK(!pthread_join(thread, NULL));
    set_mask(0, last | 1);
    check_self(last | 1);
    set_mask(0, all);
    check_self(all);
    puts("SCHED-AFFINITY-PASS");
    return 0;
}
