/* Fixed-work end-to-end process construction, with the same guest in both runs. */
typedef unsigned long word;
struct timespec { long seconds, nanos; };
extern int clock_gettime(int, struct timespec *);
extern int fork(void);
extern int execl(const char *, const char *, ...);
extern int waitpid(int, int *, int);
extern void _exit(int);
extern int getpid(void);
extern int printf(const char *, ...);
static word now(void) {
    struct timespec time;
    if (clock_gettime(1, &time) != 0) { return 0; }
    return time.seconds * 1000000000UL + time.nanos;
}
int main(void) {
    for (int run = 0; run < 3; ++run) {
        word start = now();
        for (int i = 0; i < 2048; ++i) { if (getpid() <= 0) { return 1; } }
        printf("DEBIAN-PERF getpid-2048-ns=%lu\n", now() - start);
        for (int exec = 0; exec < 2; ++exec) {
            start = now();
            for (int i = 0; i < 16; ++i) {
                int child = fork();
                if (child < 0) { return 2; }
                if (child == 0) {
                    if (exec) { execl("/usr/bin/true", "true", (char *)0); _exit(3); }
                    _exit(0);
                }
                int status = -1;
                if (waitpid(child, &status, 0) != child || status != 0) { return 4; }
            }
            printf("DEBIAN-PERF %s-16-ns=%lu\n", exec ? "fork-exec" : "fork", now() - start);
        }
    }
    printf("DEBIAN-PERFORMANCE-PASS\n");
    return 0;
}
