/* dpkg cleanup and replacement of the reported ALSA pathname; no libc. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);

enum {
    SYS_READ = 0, SYS_WRITE = 1, SYS_OPEN = 2, SYS_CLOSE = 3, SYS_STAT = 4,
    SYS_LSEEK = 8, SYS_FSYNC = 74, SYS_RENAME = 82, SYS_MKDIR = 83,
    SYS_RMDIR = 84, SYS_LINK = 86, SYS_UNLINK = 87, SYS_UNLINKAT = 263,
    O_RDWR = 2, O_CREAT = 64, O_EXCL = 128,
};
#define CHECK(condition) do { if (!(condition)) { return __LINE__; } } while (0)
#define BASE "/tmp/alsa-unpack-regression"
#define ALSA BASE "/usr/share/alsa/ucm2/MediaTek/mt8183/mt8183_mt6358_ts3a227_max98357/mt8183_mt6358_ts3a227_max98357.conf"

static long call(long number, word a, word b, word c, word d) {
    return linux_call(number, a, b, c, d, 0, 0);
}

static int read_matches(const char *path, const char *expected) {
    char data[3];
    long fd = call(SYS_OPEN, (word)path, 0, 0, 0);
    if (fd < 0) {
        return 0;
    }
    long bytes = call(SYS_READ, fd, (word)data, sizeof(data), 0);
    call(SYS_CLOSE, fd, 0, 0, 0);
    return bytes == sizeof(data) && data[0] == expected[0]
        && data[1] == expected[1] && data[2] == expected[2];
}

int test_main(void) {
    static char path[] = ALSA;
    for (word index = sizeof(BASE) - 1; index < sizeof(path) - 1; index++) {
        if (path[index] == '/') {
            path[index] = 0;
            CHECK(call(SYS_MKDIR, (word)path, 0700, 0, 0) == 0);
            path[index] = '/';
        }
    }
    /* secure_remove must see ENOENT, not EINVAL, for absent dpkg suffixes. */
    CHECK(call(SYS_UNLINK, (word)ALSA ".dpkg-new", 0, 0, 0) == -2);
    CHECK(call(SYS_UNLINKAT, (word)-100, (word)ALSA ".dpkg-tmp", 0, 0) == -2);
    long original = call(SYS_OPEN, (word)ALSA, O_RDWR | O_CREAT | O_EXCL, 0600, 0);
    CHECK(original >= 0 && call(SYS_WRITE, original, (word)"old", 3, 0) == 3);
    CHECK(call(SYS_CLOSE, original, 0, 0, 0) == 0);
    long fresh = call(SYS_OPEN, (word)ALSA ".dpkg-new", O_RDWR | O_CREAT | O_EXCL, 0600, 0);
    CHECK(fresh >= 0 && call(SYS_WRITE, fresh, (word)"new", 3, 0) == 3);
    CHECK(call(SYS_FSYNC, fresh, 0, 0, 0) == 0);
    CHECK(call(SYS_CLOSE, fresh, 0, 0, 0) == 0);
    CHECK(call(SYS_RENAME, (word)ALSA, (word)ALSA ".dpkg-tmp", 0, 0) == 0);
    CHECK(call(SYS_RENAME, (word)ALSA ".dpkg-new", (word)ALSA, 0, 0) == 0);
    CHECK(read_matches(ALSA, "new") && read_matches(ALSA ".dpkg-tmp", "old"));
    CHECK(call(SYS_LINK, (word)ALSA, (word)ALSA ".dpkg-old", 0, 0) == 0);
    CHECK(read_matches(ALSA ".dpkg-old", "new"));
    _Alignas(8) unsigned char stat[144];
    CHECK(call(SYS_STAT, (word)ALSA, (word)stat, 0, 0) == 0);
    CHECK(*(word *)(stat + 16) == 2);
    CHECK(call(SYS_UNLINK, (word)ALSA ".dpkg-old", 0, 0, 0) == 0);
    CHECK(call(SYS_UNLINK, (word)ALSA ".dpkg-tmp", 0, 0, 0) == 0);
    CHECK(call(SYS_UNLINK, (word)ALSA, 0, 0, 0) == 0);
    CHECK(call(SYS_UNLINK, (word)ALSA ".dpkg-new", 0, 0, 0) == -2);
    /* Remove every directory created above, deepest first. */
    for (word index = sizeof(path) - 1; index > sizeof(BASE) - 2; index--) {
        if (path[index] == '/') {
            path[index] = 0;
            CHECK(call(SYS_RMDIR, (word)path, 0, 0, 0) == 0);
        }
    }
    static const char pass[] = "LONG-PATHS-PASS\n";
    CHECK(call(SYS_WRITE, 1, (word)pass, sizeof(pass) - 1, 0) == sizeof(pass) - 1);
    return 0;
}
