/* Hard-link identity, live stat metadata and open-unlinked lifetime; no libc. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);

enum {
    SYS_READ = 0, SYS_WRITE = 1, SYS_OPEN = 2, SYS_CLOSE = 3,
    SYS_STAT = 4, SYS_FSTAT = 5, SYS_LSTAT = 6, SYS_LSEEK = 8,
    SYS_MKDIR = 83, SYS_RMDIR = 84, SYS_LINK = 86, SYS_UNLINK = 87,
    SYS_NEWFSTATAT = 262, SYS_UNLINKAT = 263, SYS_LINKAT = 265,
    SYS_STATX = 332,
    O_RDWR = 2, O_CREAT = 64, O_EXCL = 128, O_DIRECTORY = 65536,
    AT_EMPTY_PATH = 0x1000, STATX_BASIC_STATS = 0x7ff,
};

#define BASE "/tmp/hard-link-test"
#define CHECK(condition) do { if (!(condition)) { return __LINE__; } } while (0)

static long call(long number, word a, word b, word c, word d) {
    return linux_call(number, a, b, c, d, 0, 0);
}

static int matches(const unsigned char *stat, word inode, word links) {
    return *(const word *)(stat + 8) == inode
        && *(const word *)(stat + 16) == links
        && (*(const unsigned int *)(stat + 24) & 0170000) == 0100000
        && *(const word *)(stat + 48) == 6;
}

static int matches_statx(const unsigned char *stat, word inode, word links) {
    return *(const word *)(stat + 32) == inode
        && *(const unsigned int *)(stat + 16) == links
        && (*(const unsigned short *)(stat + 28) & 0170000) == 0100000
        && *(const word *)(stat + 40) == 6;
}

static int check_fd(long fd, word inode, word links) {
    _Alignas(8) unsigned char stat[144];
    _Alignas(8) unsigned char statx[256];
    return call(SYS_FSTAT, fd, (word)stat, 0, 0) == 0
        && matches(stat, inode, links)
        && call(SYS_NEWFSTATAT, fd, (word)"", (word)stat, AT_EMPTY_PATH) == 0
        && matches(stat, inode, links)
        && linux_call(SYS_STATX, fd, (word)"", AT_EMPTY_PATH,
                      STATX_BASIC_STATS, (word)statx, 0) == 0
        && matches_statx(statx, inode, links);
}

static int check_path(const char *path, word inode, word links) {
    _Alignas(8) unsigned char stat[144];
    _Alignas(8) unsigned char statx[256];
    return call(SYS_STAT, (word)path, (word)stat, 0, 0) == 0
        && matches(stat, inode, links)
        && call(SYS_LSTAT, (word)path, (word)stat, 0, 0) == 0
        && matches(stat, inode, links)
        && call(SYS_NEWFSTATAT, (word)-100, (word)path, (word)stat, 0) == 0
        && matches(stat, inode, links)
        && linux_call(SYS_STATX, (word)-100, (word)path, 0,
                      STATX_BASIC_STATS, (word)statx, 0) == 0
        && matches_statx(statx, inode, links);
}

static int read_matches(long fd, const char *expected) {
    char bytes[6];
    if (call(SYS_LSEEK, fd, 0, 0, 0) != 0
        || call(SYS_READ, fd, (word)bytes, sizeof(bytes), 0) != sizeof(bytes)) {
        return 0;
    }
    for (word index = 0; index < sizeof(bytes); index++) {
        if (bytes[index] != expected[index]) {
            return 0;
        }
    }
    return 1;
}

int test_main(void) {
    CHECK(call(SYS_MKDIR, (word)BASE, 0700, 0, 0) == 0);
    long directory = call(SYS_OPEN, (word)BASE, O_DIRECTORY, 0, 0);
    CHECK(directory >= 0);
    long writer = call(SYS_OPEN, (word)BASE "/a", O_RDWR | O_CREAT | O_EXCL, 0600, 0);
    CHECK(writer >= 0 && call(SYS_WRITE, writer, (word)"hello\n", 6, 0) == 6);
    _Alignas(8) unsigned char stat[144];
    CHECK(call(SYS_FSTAT, writer, (word)stat, 0, 0) == 0);
    word inode = *(word *)(stat + 8);
    CHECK(inode != 0 && check_fd(writer, inode, 1) && check_path(BASE "/a", inode, 1));

    /* Warm the read-only/granted stat path before changing the link count. */
    long reader = call(SYS_OPEN, (word)BASE "/a", 0, 0, 0);
    CHECK(reader >= 0 && check_fd(reader, inode, 1));
    CHECK(call(SYS_LINK, (word)BASE "/a", (word)BASE "/b", 0, 0) == 0);
    CHECK(check_path(BASE "/a", inode, 2) && check_path(BASE "/b", inode, 2));
    CHECK(check_fd(writer, inode, 2) && check_fd(reader, inode, 2));
    CHECK(call(SYS_LINK, (word)BASE "/a", (word)BASE "/b", 0, 0) == -17);
    CHECK(check_path(BASE "/a", inode, 2) && check_path(BASE "/b", inode, 2));
    CHECK(linux_call(SYS_LINKAT, directory, (word)"b", directory, (word)"c", 0, 0) == 0);
    CHECK(linux_call(SYS_LINKAT, directory, (word)"a", directory, (word)"c", 0, 0) == -17);
    CHECK(check_path(BASE "/a", inode, 3) && check_path(BASE "/b", inode, 3));
    CHECK(check_path(BASE "/c", inode, 3) && check_fd(reader, inode, 3));

    long alias = call(SYS_OPEN, (word)BASE "/b", O_RDWR, 0, 0);
    CHECK(alias >= 0 && read_matches(alias, "hello\n"));
    CHECK(call(SYS_LSEEK, alias, 0, 0, 0) == 0);
    CHECK(call(SYS_WRITE, alias, (word)"shared", 6, 0) == 6);
    CHECK(read_matches(writer, "shared") && read_matches(reader, "shared"));
    CHECK(call(SYS_UNLINK, (word)BASE "/b", 0, 0, 0) == 0);
    CHECK(check_path(BASE "/a", inode, 2) && check_fd(alias, inode, 2));
    CHECK(call(SYS_UNLINKAT, directory, (word)"c", 0, 0) == 0);
    CHECK(check_path(BASE "/a", inode, 1) && check_fd(reader, inode, 1));

    /* shadow-utils commonio: temporary file -> exclusive lock, verify nlink=2. */
    CHECK(linux_call(SYS_LINKAT, 0xffffff9cUL, (word)BASE "/a",
                     0xffffff9cUL, (word)BASE "/lock", 0, 0) == 0);
    CHECK(check_path(BASE "/a", inode, 2) && check_fd(writer, inode, 2));
    CHECK(call(SYS_UNLINK, (word)BASE "/lock", 0, 0, 0) == 0);
    CHECK(check_path(BASE "/a", inode, 1));

    CHECK(call(SYS_UNLINK, (word)BASE "/a", 0, 0, 0) == 0);
    CHECK(call(SYS_STAT, (word)BASE "/a", (word)stat, 0, 0) == -2);
    CHECK(check_fd(writer, inode, 0) && check_fd(reader, inode, 0));
    CHECK(check_fd(alias, inode, 0) && read_matches(reader, "shared"));
    long replacement = call(SYS_OPEN, (word)BASE "/a", O_RDWR | O_CREAT | O_EXCL, 0600, 0);
    CHECK(replacement >= 0 && call(SYS_WRITE, replacement, (word)"newest", 6, 0) == 6);
    CHECK(call(SYS_FSTAT, replacement, (word)stat, 0, 0) == 0);
    word new_inode = *(word *)(stat + 8);
    CHECK(new_inode != inode && check_path(BASE "/a", new_inode, 1));
    CHECK(read_matches(writer, "shared") && read_matches(replacement, "newest"));
    CHECK(call(SYS_CLOSE, writer, 0, 0, 0) == 0);
    CHECK(call(SYS_CLOSE, alias, 0, 0, 0) == 0);
    CHECK(check_fd(reader, inode, 0) && read_matches(reader, "shared"));
    CHECK(call(SYS_CLOSE, reader, 0, 0, 0) == 0);
    CHECK(check_fd(replacement, new_inode, 1));
    CHECK(call(SYS_CLOSE, replacement, 0, 0, 0) == 0);
    CHECK(call(SYS_UNLINK, (word)BASE "/a", 0, 0, 0) == 0);
    CHECK(call(SYS_CLOSE, directory, 0, 0, 0) == 0);
    CHECK(call(SYS_RMDIR, (word)BASE, 0, 0, 0) == 0);
    static const char pass[] = "HARD-LINKS-PASS\n";
    CHECK(call(SYS_WRITE, 1, (word)pass, sizeof(pass) - 1, 0) == sizeof(pass) - 1);
    return 0;
}
