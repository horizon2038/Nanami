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
extern int fork(void);
extern int waitpid(int, int *, int);
extern void _exit(int);
extern int execve(const char *, char *const [], char *const []);
extern word getauxval(word);
extern int *__errno_location(void);
extern char **environ;
#define CHECK(test) do { if (!(test)) { return __LINE__; } } while (0)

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
