/* Real shared-file sparse protection/unmap and retained-description lifetime. */
typedef unsigned long word;
extern int open(const char *, int, ...);
extern int close(int);
extern int unlink(const char *);
extern int ftruncate(int, long);
extern long pwrite(int, const void *, word, long);
extern void *mmap(void *, word, int, int, int, long);
extern int mprotect(void *, word, int);
extern int munmap(void *, word);
extern int fork(void);
extern int waitpid(int, int *, int);
extern void _exit(int);
extern int printf(const char *, ...);
extern int *__errno_location(void);
extern int pipe(int *);
extern long read(int, void *, word);
extern long write(int, const void *, word);
struct timespec { long sec, nsec; };
extern int clock_gettime(int, struct timespec *);
enum { PAGE = 4096, BYTES = 32 * PAGE };
static word stamp(struct timespec time) { return (word)time.sec * 1000000000UL + time.nsec; }
static int benchmark(void) {
    enum { PAGES = 128, CYCLES = 16, MAPPED = PAGES * PAGE };
    const char *path = "/tmp/file-page-ranges-perf";
    for (int trial = 0; trial < 3; ++trial) {
        int fd = open(path, 01102, 0600);
        if (fd < 0 || ftruncate(fd, MAPPED) != 0) { return 11; }
        volatile unsigned char *memory = mmap((void *)0, MAPPED, 1, 1, fd, 0);
        if (memory == (void *)-1 || close(fd) != 0 || unlink(path) != 0) { return 12; }
        for (word page = 0; page < PAGES; ++page) {
            if (memory[page * PAGE] != 0) { return 13; }
        }
        struct timespec before, after;
        if (clock_gettime(1, &before) != 0) { return 14; }
        for (int cycle = 0; cycle < CYCLES; ++cycle) {
            if (mprotect((void *)memory, MAPPED, 0) != 0 || mprotect((void *)memory, MAPPED, 1) != 0) { return 15; }
        }
        if (clock_gettime(1, &after) != 0) { return 16; }
        word protect_ns = stamp(after) - stamp(before);
        int gate[2];
        if (pipe(gate) != 0) { return 17; }
        int child = fork();
        if (child < 0) { return 18; }
        if (child == 0) {
            close(gate[1]); char byte;
            _exit(read(gate[0], &byte, 1) == 1 && memory[0] == 0 ? 0 : 19);
        }
        close(gate[0]);
        /* Keep another VM alias alive so local unmap excludes source-lease
           collection. Warm the post-fork clock output before its start sample. */
        if (clock_gettime(1, &before) != 0 || clock_gettime(1, &before) != 0
            || munmap((void *)memory, MAPPED) != 0 || clock_gettime(1, &after) != 0) { return 20; }
        word unmap_ns = stamp(after) - stamp(before);
        int status = -1;
        if (write(gate[1], "x", 1) != 1 || close(gate[1]) != 0
            || waitpid(child, &status, 0) != child || status != 0) { return 21; }
        printf("FILE-PAGE-RANGES-PERF trial=%d pages=%d cycles=%d protect-ns=%lu unmap-ns=%lu\n",
            trial, PAGES, CYCLES, protect_ns, unmap_ns);
    }
    printf("FILE-PAGE-RANGES-PERFORMANCE-PASS\n");
    return 0;
}
static int faults(volatile unsigned char *pointer) {
    int child = fork(), status = -1;
    if (child == 0) { _exit(*pointer); }
    int waited = child > 0 ? waitpid(child, &status, 0) : -1;
    printf("FILE-PAGE-FAULT-CHECK child=%d waited=%d status=%d\n", child, waited, status);
    return child > 0 && waited == child && status == 11;
}
int main(int argc, char **argv) {
    (void)argv;
    if (argc > 1) { return benchmark(); }
    const char *path = "/tmp/file-page-ranges";
    int fd = open(path, 01102, 0600);
    if (fd < 0 || ftruncate(fd, BYTES) != 0) { return 1; }
    unsigned char page[PAGE];
    for (word index = 0; index < 20; ++index) {
        if (index >= 8 && index < 16) { continue; }
        for (word byte = 0; byte < PAGE; ++byte) { page[byte] = 0x41 + index; }
        if (pwrite(fd, page, PAGE, index * PAGE) != PAGE) { return 2; }
    }
    volatile unsigned char *memory = mmap((void *)0, BYTES, 1, 1, fd, 0);
    if (memory == (void *)-1 || close(fd) != 0 || unlink(path) != 0) { return 3; }
    for (word index = 0; index < 20; ++index) {
        if (index >= 8 && index < 16) { continue; }
        if (memory[index * PAGE] != 0x41 + index) { return 4; }
    }
    if (mprotect((void *)memory, BYTES, 0) != 0 || !faults(memory + PAGE)
        || mprotect((void *)memory, BYTES, 1) != 0 || memory[12 * PAGE] != 0) { return 5; }
    int removed = munmap((void *)(memory + 4 * PAGE), 8 * PAGE);
    int error = *__errno_location();
    int hole = removed == 0 && faults(memory + 5 * PAGE);
    printf("FILE-PAGE-PARTIAL removed=%d errno=%d hole=%d left=%u right=%u\n", removed, error, hole, memory[0], memory[16 * PAGE]);
    if (removed != 0 || !hole || memory[0] != 0x41 || memory[16 * PAGE] != 0x51) { return 6; }
    if (munmap((void *)memory, BYTES) != 0) { return 7; }
    printf("FILE-PAGE-RANGES-PASS\n");
    return 0;
}
