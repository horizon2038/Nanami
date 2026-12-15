/* x86-64 guest fixture for statx's result mask and traditional vs OFD locks. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);

enum {
    SYS_WRITE = 1, SYS_CLOSE = 3, SYS_PWRITE64 = 18, SYS_FCNTL = 72,
    SYS_UNLINK = 87, SYS_OPENAT = 257, SYS_STATX = 332,
    F_GETFD = 1, F_SETLK = 6, F_OFD_GETLK = 36, UNKNOWN_FCNTL = 0x7fff,
    AT_EMPTY_PATH = 0x1000, STATX_BASIC_STATS = 0x7ff,
    AT_FDCWD = -100,
    O_RDWR = 2, O_CREAT = 64, O_TRUNC = 512,
    EBADF = 9, EINVAL = 22
};

static const char object[] = "/tmp/nanami-metadata-abi.data";
static const char marker[] = "METADATA-ABI-PASS\n";

static word field(const unsigned char *bytes, unsigned count) {
    word result = 0;
    for (unsigned i = 0; i < count; ++i) {
        result |= (word)bytes[i] << (i * 8);
    }
    return result;
}

static int check(long fd) {
    const char last = 'x';
    unsigned char stat[256];
    const short write_lock = 1;
    unsigned char flock[32] = {0};
    flock[0] = write_lock;
    if (linux_call(SYS_PWRITE64, fd, (word)&last, 1, 8192, 0, 0) != 1) {
        return 2;
    }
    if (linux_call(SYS_STATX, fd, (word)"", AT_EMPTY_PATH, STATX_BASIC_STATS,
                   (word)stat, 0) != 0) {
        return 3;
    }
    if (field(stat, 4) != STATX_BASIC_STATS || field(stat + 16, 4) != 1
        || (field(stat + 28, 2) & 0170000) != 0100000
        || field(stat + 32, 8) == 0 || field(stat + 40, 8) != 8193) {
        return 4;
    }
    if (linux_call(SYS_FCNTL, fd, F_SETLK, (word)flock, 0, 0, 0) != 0
        || linux_call(SYS_FCNTL, fd, F_OFD_GETLK, (word)flock, 0, 0, 0) != 0
        || field(flock, 2) != 1 || field(flock + 24, 4) == 0
        || linux_call(SYS_FCNTL, fd, UNKNOWN_FCNTL, 0, 0, 0, 0) != -EINVAL
        || linux_call(SYS_FCNTL, 0x100000, UNKNOWN_FCNTL, 0, 0, 0, 0) != -EBADF
        || linux_call(SYS_FCNTL, fd, F_GETFD, 0, 0, 0, 0) != 0) {
        return 5;
    }
    return 0;
}

int test_main(void) {
    long fd = linux_call(SYS_OPENAT, AT_FDCWD, (word)object,
                         O_RDWR | O_CREAT | O_TRUNC, 0600, 0, 0);
    if (fd < 0) {
        return 1;
    }
    int result = check(fd);
    long closed = linux_call(SYS_CLOSE, fd, 0, 0, 0, 0, 0);
    long unlinked = linux_call(SYS_UNLINK, (word)object, 0, 0, 0, 0, 0);
    if (result != 0) {
        return result;
    }
    if (closed != 0 || unlinked != 0) {
        return 6;
    }
    return linux_call(SYS_WRITE, 1, (word)marker, sizeof(marker) - 1, 0, 0, 0)
        == sizeof(marker) - 1 ? 0 : 7;
}
