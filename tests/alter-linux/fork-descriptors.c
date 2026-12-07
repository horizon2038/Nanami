/* Real Debian glibc: fork/exec with inherited backend files and shared offsets. */
typedef unsigned long word;
struct timespec { long seconds, nanos; };
extern int clock_gettime(int, struct timespec *);
extern int open(const char *, int, ...);
extern long read(int, void *, word);
extern long lseek(int, long, int);
extern int close(int);
extern int fork(void);
extern int execl(const char *, const char *, ...);
extern int waitpid(int, int *, int);
extern void _exit(int);
extern int printf(const char *, ...);

static word now(void) {
    struct timespec time;
    if (clock_gettime(1, &time) != 0) { return 0; }
    return time.seconds * 1000000000UL + time.nanos;
}

int main(void) {
    const int counts[] = {0, 8, 24};
    int descriptors[24];
    for (word mode = 0; mode < sizeof(counts) / sizeof(counts[0]); ++mode) {
        int count = counts[mode];
        for (int i = 0; i < count; ++i) {
            descriptors[i] = open("/usr/bin/true", 0x80000); /* O_RDONLY | O_CLOEXEC */
            if (descriptors[i] < 0) { return 1; }
        }
        for (int sample = 0; sample < 3; ++sample) {
            for (int execute = 0; execute < 2; ++execute) {
                word begin = now();
                if (begin == 0) { return 2; }
                for (int iteration = 0; iteration < 16; ++iteration) {
                    if (count != 0 && lseek(descriptors[0], 0, 0) != 0) { return 3; }
                    int child = fork();
                    if (child < 0) { return 4; }
                    if (child == 0) {
                        for (int i = 0; i < count; ++i) {
                            unsigned char magic[4];
                            if (lseek(descriptors[i], 0, 0) != 0
                                || read(descriptors[i], magic, sizeof(magic)) != sizeof(magic)
                                || magic[0] != 0x7f || magic[1] != 'E'
                                || magic[2] != 'L' || magic[3] != 'F') { _exit(5); }
                        }
                        if (execute) {
                            execl("/usr/bin/true", "true", (char *)0);
                            _exit(6);
                        }
                        _exit(0);
                    }
                    int status = -1;
                    if (waitpid(child, &status, 0) != child || status != 0) { return 7; }
                    if (count != 0 && lseek(descriptors[0], 0, 1) != 4) { return 8; }
                }
                printf("FORK-DESCRIPTOR-PERF fds=%d exec=%d sample=%d iterations=16 ns=%lu\n",
                    count, execute, sample, now() - begin);
            }
        }
        for (int i = 0; i < count; ++i) {
            if (close(descriptors[i]) != 0) { return 9; }
        }
    }
    printf("FORK-DESCRIPTORS-PASS\n");
    return 0;
}
