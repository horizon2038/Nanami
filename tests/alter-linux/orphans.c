/* Real glibc/Alter orphan adoption, pidfd lifetime and private-VM reclamation.
 * No browser flags, package workarounds or Kernel extensions are involved. */
typedef unsigned long word;
struct pollfd { int fd; short events, revents; };
struct message { int phase, pid, parent, error; };
struct system_info {
    long uptime;
    word loads[3], totalram, freeram, sharedram, bufferram, totalswap, freeswap;
    unsigned short processes, pad;
    word totalhigh, freehigh;
    unsigned int unit;
};
_Static_assert(sizeof(struct system_info) == 112, "Linux x86-64 sysinfo layout");
extern int pipe(int *);
extern int close(int);
extern long read(int, void *, word);
extern long write(int, const void *, word);
extern int fork(void);
extern int getpid(void);
extern int getppid(void);
extern int kill(int, int);
extern int waitpid(int, int *, int);
extern int poll(struct pollfd *, word, int);
extern long syscall(long, ...);
extern int prctl(int, ...);
extern int execl(const char *, const char *, ...);
extern int open(const char *, int, ...);
extern int snprintf(char *, word, const char *, ...);
extern int printf(const char *, ...);
extern int *__errno_location(void);
extern void *mmap(void *, word, int, int, int, long);
extern void _exit(int);
extern int sysinfo(struct system_info *);

static word free_kib(void) {
    struct system_info info;
    if (sysinfo(&info) != 0 || info.unit == 0) { return 0; }
    return info.freeram * info.unit / 1024;
}

static int equal(const char *left, const char *right) {
    while (*left != 0 && *left == *right) { ++left; ++right; }
    return *left == *right;
}

static int fail(const char *stage, int value) {
    printf("ORPHAN-FAIL stage=%s value=%d errno=%d\n", stage, value, *__errno_location());
    return 1;
}

static int receive(int fd, struct message *message) {
    struct pollfd event = {fd, 1, 0};
    int result;
    do { result = poll(&event, 1, 30000); } while (result < 0 && *__errno_location() == 4);
    if (result != 1) { return 0; }
    return read(fd, message, sizeof(*message)) == sizeof(*message);
}

static int exited(int descriptor, short expected) {
    struct pollfd event = {descriptor, 1, 0};
    int result;
    do { result = poll(&event, 1, 30000); } while (result < 0 && *__errno_location() == 4);
    return result == 1 && (event.revents & expected) == expected;
}

static int reap_parent(int parent) {
    if (kill(parent, 15) != 0) { return 0; }
    int status = -1, result;
    do { result = waitpid(parent, &status, 0); } while (result < 0 && *__errno_location() == 4);
    return result == parent && (status & 127) == 15;
}

static void grandchild(int output, int gate, int subreaper) {
    enum { BYTES = 16 << 20 };
    struct message message = {1, getpid(), getppid(), 0};
    volatile unsigned char *memory = mmap((void *)0, BYTES, 3, 0x22, -1, 0);
    if (memory == (void *)-1) { message.error = 1; }
    else {
        for (word offset = 0; offset < BYTES; offset += 4096) { memory[offset] = (unsigned char)(offset / 4096); }
    }
    if (subreaper) {
        int setting = -1;
        if (prctl(37, &setting, 0UL, 0UL, 0UL) != 0 || setting != 0) { message.error = 2; }
    }
    if (write(output, &message, sizeof(message)) != sizeof(message)) { _exit(81); }
    char byte;
    if (read(gate, &byte, 1) != 1) { _exit(82); }
    message.phase = 2;
    message.parent = getppid();
    if (write(output, &message, sizeof(message)) != sizeof(message)) { _exit(83); }
    /* Intentionally leave the private 16-MiB mapping to exit/reap. */
    _exit(37);
}

static int trial(int iteration, int subreaper) {
    int info[2], gate[2], hold[2];
    if (pipe(info) != 0 || pipe(gate) != 0 || pipe(hold) != 0) { return fail("pipe", iteration); }
    int parent = fork();
    if (parent < 0) { return fail("fork-parent", iteration); }
    if (parent == 0) {
        int child = fork();
        if (child < 0) { _exit(80); }
        close(info[0]);
        if (child == 0) {
            close(gate[1]); close(hold[0]); close(hold[1]);
            grandchild(info[1], gate[0], subreaper);
        }
        close(info[1]); close(gate[0]); close(gate[1]); close(hold[1]);
        char byte;
        read(hold[0], &byte, 1);
        _exit(84);
    }
    close(info[1]); close(gate[0]); close(hold[0]);
    struct message ready;
    if (!receive(info[0], &ready) || ready.phase != 1 || ready.parent != parent || ready.error != 0) {
        return fail("child-ready", iteration);
    }
    int pidfd = (int)syscall(434, ready.pid, 0);
    if (pidfd < 0) { return fail("pidfd-open", ready.pid); }
    struct pollfd initial = {pidfd, 1, 0};
    if (poll(&initial, 1, 0) != 0) { return fail("live-pidfd", initial.revents); }
    int zombie_first = iteration & 1;
    struct message after;
    if (zombie_first) {
        if (write(gate[1], "x", 1) != 1 || !receive(info[0], &after)
            || after.phase != 2 || after.parent != parent || !exited(pidfd, 1)) {
            return fail("zombie-before-parent", iteration);
        }
        struct pollfd zombie = {pidfd, 1, 0};
        if (poll(&zombie, 1, 0) != 1 || (zombie.revents & 16) != 0) {
            return fail("ordinary-zombie-was-reaped", zombie.revents);
        }
    }
    if (!reap_parent(parent)) { return fail("wait-parent", parent); }
    if (!zombie_first) {
        if (write(gate[1], "x", 1) != 1 || !receive(info[0], &after) || after.phase != 2) {
            return fail("orphan-reply", iteration);
        }
        int expected = subreaper ? getpid() : 1;
        if (after.parent != expected) { return fail("adopted-ppid", after.parent); }
    }
    if (subreaper) {
        int status = -1, result;
        do { result = waitpid(ready.pid, &status, 0); } while (result < 0 && *__errno_location() == 4);
        if (result != ready.pid || status != (37 << 8)) { return fail("wait-adopted", status); }
    } else {
        int status;
        if (waitpid(ready.pid, &status, 1) != -1 || *__errno_location() != 10) {
            return fail("nonchild-wait", ready.pid);
        }
    }
    if (!exited(pidfd, 1 | 16)) { return fail("reaped-pidfd", ready.pid); }
    char path[64];
    snprintf(path, sizeof(path), "/proc/%d/stat", ready.pid);
    int descriptor = open(path, 0);
    if (descriptor >= 0 || *__errno_location() != 2) { return fail("reaped-procfs", ready.pid); }
    close(pidfd); close(info[0]); close(gate[1]); close(hold[1]);
    printf("ORPHAN-TRIAL iteration=%d subreaper=%d zombie-first=%d private-mib=16 free-kib=%lu PASS\n",
           iteration, subreaper, zombie_first, free_kib());
    return 0;
}

int main(int argc, char **argv) {
    int subreaper = argc > 1;
    if (subreaper) {
        if (equal(argv[1], "--subreaper")) {
            if (prctl(36, 1UL, 0UL, 0UL, 0UL) != 0) { return fail("set-subreaper", 0); }
            execl("/usr/bin/nanami-orphans", "nanami-orphans", "--exec-check", (char *)0);
            return fail("exec-subreaper", 0);
        }
        if (!equal(argv[1], "--exec-check")) { return fail("argument", argc); }
        int setting = -1;
        if (prctl(37, &setting, 0UL, 0UL, 0UL) != 0 || setting != 1) {
            return fail("exec-preserved-subreaper", setting);
        }
        printf("EXEC-SUBREAPER-PASS\n");
    }
    for (int iteration = 0; iteration < 8; ++iteration) {
        if (trial(iteration, subreaper) != 0) { return 1; }
    }
    printf("ORPHANS-PASS subreaper=%d\n", subreaper);
    return 0;
}
