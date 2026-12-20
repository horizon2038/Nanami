/* Build as a dynamically linked x86-64 ELF. Time complete mapping lifetimes,
 * with one sample per stage. Use VM_TRACE only on separate diagnostic boots. */
#define _GNU_SOURCE
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

enum { PAGE = 4096, MAX_PAGES = 512, WARM = 2, ROUNDS = 12 };
enum access { UNTOUCHED, READ, FIRST_WRITE, SEQUENTIAL, RANDOM_ORDER, CASES };
static const char *const names[] = {"map", "read", "first", "seq", "random"};
static const unsigned pages[] = {1, 16, MAX_PAGES, 16};
enum { SIZES = sizeof(pages) / sizeof(*pages) };
struct timing { uint64_t map, access, release; };
static struct timing samples[ROUNDS][SIZES][CASES];
static uint64_t forks[ROUNDS], execs[ROUNDS];
static unsigned order[MAX_PAGES];
static unsigned char expected[PAGE];

#ifdef VM_TRACE
#include <sys/sysinfo.h>
/* Eight-byte NOP with the displacement "NVM" followed by the interval ID. */
#define MARK(n) __asm__ volatile(".byte 0x0f,0x1f,0x84,0x00,0x4e,0x56,0x4d," #n ::: "memory")
static int check_ram;

static long free_pages(void) {
    struct sysinfo info;
    if (sysinfo(&info)) exit(23);
    return (long)info.freeram * info.mem_unit / PAGE;
}

static unsigned resident(void *address, size_t length) {
    unsigned char v[MAX_PAGES];
    if (mincore(address, length, v)) exit(24);
    unsigned n = 0;
    for (size_t i = 0; i < length / PAGE; i++) n += v[i] & 1;
    return n;
}
#else
#define MARK(n) ((void)0)
#endif

static inline uint64_t stamp(void) {
    unsigned lo, hi;
    __asm__ volatile("lfence; rdtsc; lfence" : "=a"(lo), "=d"(hi) :: "memory");
    return ((uint64_t)hi << 32) | lo;
}

static uint64_t now(void) {
    struct timespec t;
    if (syscall(SYS_clock_gettime, CLOCK_MONOTONIC, &t)) exit(20);
    return (uint64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

static int measure(struct timing *out, unsigned count, enum access mode, int fd, unsigned seed) {
    const size_t size = (size_t)count * PAGE;
    const int flags = MAP_PRIVATE | (fd == -1 ? MAP_ANONYMOUS : 0);
    const unsigned char initial = fd == -1 ? 0 : 'N';
    for (unsigned j = 0; j < count; ++j) order[j] = j;
    if (mode == RANDOM_ORDER) {
        for (unsigned j = count; j > 1; --j) {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            unsigned k = seed % j, temp = order[k];
            order[k] = order[j-1];
            order[j-1] = temp;
        }
    }
#ifdef VM_TRACE
    long initial_free = check_ram ? free_pages() : 0;
#endif
    MARK(1);
    uint64_t a = stamp();
    unsigned char *p = mmap(NULL, size, PROT_READ | PROT_WRITE, flags, fd, 0);
    uint64_t b = stamp();
    MARK(0);
    if (p == MAP_FAILED) return 2;
#ifdef VM_TRACE
    long map_free = check_ram ? free_pages() : 0;
    unsigned map_ram = check_ram ? resident(p, size) : 0;
#endif
    MARK(2);
    volatile unsigned char *v = p;
    unsigned char seen = initial;
    if (mode == READ) seen = v[0];
    if (mode == FIRST_WRITE) v[0] = 0xa5;
    if (mode == SEQUENTIAL || mode == RANDOM_ORDER) {
        for (unsigned i = 0; i < count; ++i)
            memset(p + order[i] * PAGE, 1 + order[i] % 251, PAGE);
    }
    uint64_t c = stamp();
    MARK(0);
#ifdef VM_TRACE
    long access_free = check_ram ? free_pages() : 0;
    unsigned access_ram = check_ram ? resident(p, size) : 0;
#endif
    if (seen != initial) return 3;
    if (mode == FIRST_WRITE && (v[0] != 0xa5 || v[PAGE-1] != initial)) return 4;
    if (mode == SEQUENTIAL || mode == RANDOM_ORDER) {
        for (unsigned i = 0; i < count; ++i) {
            memset(expected, 1 + i % 251, PAGE);
            if (memcmp(p + i * PAGE, expected, PAGE)) return 5;
        }
    }
    MARK(3);
    uint64_t d = stamp();
    int rc = munmap(p, size);
    uint64_t e = stamp();
    MARK(0);
#ifdef VM_TRACE
    if (check_ram) {
        printf("RAM %s %u %s %u %u %ld %ld %ld\n", fd == -1 ? "anon" : "file",
               count, names[mode], map_ram, access_ram, initial_free - map_free,
               initial_free - access_free, initial_free - free_pages());
    }
#endif
    if (rc || b < a || c < b || e < d) return 6;
    *out = (struct timing){b-a, c-b, e-d};
    return 0;
}

static int start_child(const char *path, uint64_t *fork_time, uint64_t *exec_time) {
    int channel[2];
    if (pipe(channel)) return 7;
    uint64_t a = stamp();
    pid_t child = fork();
    uint64_t b = stamp();
    if (child < 0) return 8;
    if (!child) {
        close(channel[0]);
        if (dup2(channel[1], 1) != 1) _exit(9);
        close(channel[1]);
        // Carry the start TSC through exec without timing a pipe transfer.
        char digits[17];
        char *const args[] = {(char *)path, "--child", digits, NULL};
        digits[16] = 0;
        uint64_t before = stamp();
        for (int i = 15; i >= 0; --i) {
            digits[i] = "0123456789abcdef"[before & 15];
            before >>= 4;
        }
        execv(path, args);
        _exit(11);
    }
    close(channel[1]);
    uint64_t t[2];
    ssize_t n = read(channel[0], t, sizeof(t));
    close(channel[0]);
    int status = 0;
    if (waitpid(child, &status, 0) != child || status || n != sizeof(t)
        || !t[0] || t[1] < t[0] || b < a) return 13;
    *fork_time = b-a;
    *exec_time = t[1]-t[0];
    return 0;
}

int main(int argc, char **argv) {
    uint64_t entry = stamp();
    if (argc == 3 && !strcmp(argv[1], "--child")) {
        uint64_t t[2] = {strtoull(argv[2], NULL, 16), entry};
        return write(1, t, sizeof(t)) == sizeof(t) ? 0 : 14;
    }
#ifdef VM_TRACE
    check_ram = argc == 3 && !strcmp(argv[2], "ram");
    if (argc != 2 && !check_ram) return 15;
    setvbuf(stdout, NULL, _IOFBF, 65536);
    for (int r = 0; r < 4; r++) {
        for (int i = 0; i < 10; i++) syscall(SYS_getpid);
        MARK(5);
        for (int i = 0; i < 128; i++) syscall(SYS_getpid);
        MARK(0);
    }
    if (check_ram) free_pages();
#else
    if (argc != 2) return 15;
#endif
    int fd = open(argv[1], O_RDONLY | O_CLOEXEC);
    if (fd < 0) return 16;
    uint64_t start = now(), begin = stamp();
    for (unsigned r = 0; r < WARM + ROUNDS; ++r) {
        unsigned slot = r < WARM ? 0 : r - WARM;
        for (unsigned j = 0; j < SIZES; ++j) {
            unsigned s = (j+r) % SIZES;
            for (unsigned i = 0; i < CASES; ++i) {
                unsigned m = (i+r) % CASES;
                int rc = measure(&samples[slot][s][m], pages[s], m,
                                 s == SIZES-1 ? fd : -1, 0xd315a1u + r);
                if (rc) return rc;
            }
        }
        MARK(4);
        int rc = start_child(argv[0], &forks[slot], &execs[slot]);
        MARK(0);
        if (rc) return rc;
    }
    uint64_t end = stamp(), finish = now();
    memset(expected, 'N', PAGE);
    unsigned char block[PAGE];
    for (unsigned i = 0; i < 16; ++i)
        if (pread(fd, block, PAGE, i * PAGE) != PAGE || memcmp(block, expected, PAGE)) return 17;
    if (close(fd) || end <= begin || finish <= start) return 18;
    for (unsigned r = 0; r < ROUNDS; ++r) {
        for (unsigned s = 0; s < SIZES; ++s) {
            for (unsigned m = 0; m < CASES; ++m) {
                struct timing t = samples[r][s][m];
                printf("LIFE %u %s %u %s %lu %lu %lu\n", r, s == SIZES-1 ? "file" : "anon",
                       pages[s], names[m], t.map, t.access, t.release);
            }
        }
        printf("CHILD %u %lu %lu\n", r, forks[r], execs[r]);
    }
    printf("LIFE-CAL %lu %lu\n", end-begin, finish-start);
    puts("LIFE-PASS");
    return 0;
}
