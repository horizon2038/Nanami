/* Link against the guest's unmodified glibc, including the real mkdtemp. */
typedef unsigned long word;
extern long getrandom(void *, word, unsigned int);
extern char *mkdtemp(char *);
extern int mkdir(const char *, unsigned int);
extern int rmdir(const char *);
extern int memcmp(const void *, const void *, word);
extern void *memcpy(void *, const void *, word);
extern int strcmp(const char *, const char *);
extern long write(int, const void *, word);
extern long read(int, void *, word);
extern int pipe(int *);
extern int close(int);
extern int open(const char *, int, ...);
extern int fstat(int, void *);
extern long lseek(int, long, int);
extern int fork(void);
extern int waitpid(int, int *, int);
extern void _exit(int);
extern int execve(const char *, char *const [], char *const []);
extern word getauxval(word);
extern int *__errno_location(void);
extern char **environ;
#define CHECK(test) do { if (!(test)) { return __LINE__; } } while (0)

static int random_devices(void) {
    static const char *paths[] = { "/dev/random", "/dev/urandom" };
    unsigned char previous[128], bytes[128];
    CHECK(getrandom(previous, sizeof(previous), 0) == sizeof(previous));
    for (unsigned int device = 0; device < 2; device++) {
        int fd = open(paths[device], 0x80800);
        CHECK(fd >= 0);
        /* glibc's native 64-bit stat layout, not the statx wire layout. */
        unsigned long metadata[18];
        CHECK(fstat(fd, metadata) == 0);
#if defined(__x86_64__)
        CHECK((*(unsigned int *)((char *)metadata + 24) & 0170000) == 0020000);
        CHECK(metadata[5] == 0x108 + device);
#elif defined(__aarch64__)
        CHECK((*(unsigned int *)((char *)metadata + 16) & 0170000) == 0020000);
        CHECK(metadata[4] == 0x108 + device);
#else
#error unsupported native stat layout
#endif
        CHECK(read(fd, (void *)0, 0) == 0);
        CHECK(read(fd, bytes, sizeof(bytes)) == sizeof(bytes));
        CHECK(memcmp(bytes, previous, sizeof(bytes)) != 0);
        memcpy(previous, bytes, sizeof(bytes));
        CHECK(lseek(fd, 1024, 0) == 0);
        CHECK(read(fd, bytes, sizeof(bytes)) == sizeof(bytes));
        CHECK(memcmp(bytes, previous, sizeof(bytes)) != 0);
        CHECK(write(fd, bytes, sizeof(bytes)) == -1 && *__errno_location() == 9);
        CHECK(close(fd) == 0);
        CHECK(open(paths[device], 2) == -1 && *__errno_location() == 13);
    }
    return 0;
}

static int aux_random(char hex[33]) {
    const unsigned char *bytes = (const unsigned char *)getauxval(25);
    static const char digits[] = "0123456789abcdef";
    if (!bytes) { return 0; }
    for (unsigned int i = 0; i < 16; ++i) {
        hex[2 * i] = digits[bytes[i] >> 4];
        hex[2 * i + 1] = digits[bytes[i] & 15];
    }
    hex[32] = 0;
    return 1;
}

int main(int argc, char **argv) {
    char auxiliary[33];
    CHECK(aux_random(auxiliary));
    if (argc == 3 && strcmp(argv[1], "exec") == 0) {
        CHECK(strcmp(auxiliary, argv[2]) != 0);
        static const char pass[] = "RANDOM-GLIBC-MKDTEMP-FORK-EXEC-PASS\n";
        CHECK(write(1, pass, sizeof(pass) - 1) == sizeof(pass) - 1);
        return 0;
    }
    int devices = random_devices();
    if (devices != 0) { return devices; }
    unsigned char samples[64][32];
    for (unsigned int i = 0; i < 64; ++i) {
        CHECK(getrandom(samples[i], sizeof(samples[i]), i % 6) == sizeof(samples[i]));
        for (unsigned int j = 0; j < i; ++j) {
            CHECK(memcmp(samples[i], samples[j], sizeof(samples[i])) != 0);
        }
    }
    CHECK(getrandom((void *)0, 0, 0) == 0);
    CHECK(getrandom(samples[0], 1, 8) == -1 && *__errno_location() == 22);
    CHECK(getrandom(samples[0], 1, 6) == -1 && *__errno_location() == 22);
    CHECK(getrandom((void *)0, 1, 0) == -1 && *__errno_location() == 14);

    /* Force all five names from the old fixed byte stream to be occupied. */
    static const char *stale[] = {"/tmp/apt-dpkg-install-KqpSG5", "/tmp/apt-dpkg-install-DmLuKq",
        "/tmp/apt-dpkg-install-pSG5Dm", "/tmp/apt-dpkg-install-LuKqpS", "/tmp/apt-dpkg-install-G5DmLu"};
    for (unsigned int i = 0; i < 5; ++i) { CHECK(mkdir(stale[i], 0700) == 0); }
    static const char pattern[] = "/tmp/apt-dpkg-install-XXXXXX";
    char directories[64][sizeof(pattern)];
    for (unsigned int i = 0; i < 64; ++i) {
        memcpy(directories[i], pattern, sizeof(pattern));
        CHECK(mkdtemp(directories[i]) == directories[i]);
        for (unsigned int j = 0; j < i; ++j) { CHECK(strcmp(directories[i], directories[j]) != 0); }
    }
    for (unsigned int i = 0; i < 64; ++i) { CHECK(rmdir(directories[i]) == 0); }
    for (unsigned int i = 0; i < 5; ++i) { CHECK(rmdir(stale[i]) == 0); }

    int descriptors[2];
    CHECK(pipe(descriptors) == 0);
    int child = fork();
    CHECK(child >= 0);
    if (child == 0) {
        close(descriptors[0]);
        unsigned char data[32];
        if (getrandom(data, sizeof(data), 0) != sizeof(data)
            || write(descriptors[1], data, sizeof(data)) != sizeof(data)) { _exit(1); }
        _exit(0);
    }
    close(descriptors[1]);
    unsigned char parent[32], child_data[32];
    CHECK(getrandom(parent, sizeof(parent), 0) == sizeof(parent));
    CHECK(read(descriptors[0], child_data, sizeof(child_data)) == sizeof(child_data));
    CHECK(memcmp(parent, child_data, sizeof(parent)) != 0);
    CHECK(close(descriptors[0]) == 0);
    int status = 1;
    CHECK(waitpid(child, &status, 0) == child && status == 0);
    char *arguments[] = {"nanami-random", "exec", auxiliary, (char *)0};
    execve("/bin/nanami-random", arguments, environ);
    return __LINE__;
}
