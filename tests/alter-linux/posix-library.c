/* Exercise the file interfaces common to both launch modes. The timings
 * use a hot file, single-process access and no filesystem cache flushes. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/file.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "posix-library line %d errno %d\n", __LINE__, errno); \
    return 1; \
} } while (0)

static int64_t now(void) {
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t)) return -1;
    return (int64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

static int lock_test(int dir, int fd) {
    int other = openat(dir, "body", O_RDONLY);
    CHECK(other >= 0);
    CHECK(flock(fd, LOCK_EX) == 0);
    CHECK(flock(other, LOCK_SH | LOCK_NB) < 0 && errno == EWOULDBLOCK);
    int ready[2];
    CHECK(pipe(ready) == 0);
    pid_t pid = fork();
    CHECK(pid >= 0);
    if (!pid) {
        close(ready[0]);
        if (write(ready[1], "a", 1) != 1 || flock(other, LOCK_SH) != 0) _exit(2);
        char byte;
        if (read(fd, &byte, 1) != 1 || byte != 3) _exit(3);
        _exit(0);
    }
    char byte;
    close(ready[1]);
    CHECK(read(ready[0], &byte, 1) == 1);
    close(ready[0]);
    usleep(20000);
    int status;
    CHECK(waitpid(pid, &status, WNOHANG) == 0);
    CHECK(flock(fd, LOCK_UN) == 0);
    CHECK(waitpid(pid, &status, 0) == pid && WIFEXITED(status) && !WEXITSTATUS(status));
    CHECK(lseek(fd, 0, SEEK_CUR) == 4);
    CHECK(close(other) == 0);
    return 0;
}

static int metadata_test(const char *path, int dir, int fd) {
    char link[128];
    int bytes = snprintf(link, sizeof link, "%s/alias", path);
    CHECK(bytes > 0 && (size_t)bytes < sizeof link);
    CHECK(symlinkat("body", dir, "alias") == 0);
    struct stat before, st;
    CHECK(fstat(fd, &before) == 0);
    for (int i = 0; i < 16; ++i) {
        CHECK(stat(link, &st) == 0 && st.st_ino == before.st_ino && st.st_size == 4096);
    }
    CHECK(lstat(link, &st) == 0 && S_ISLNK(st.st_mode));
    CHECK(stat(link, &st) == 0 && st.st_ino == before.st_ino);

    // Replace the symlink, change the inode reached by the old target
    // and leave the parent's open description intact.
    pid_t child = fork();
    CHECK(child >= 0);
    if (!child) {
        int next = openat(dir, "next", O_WRONLY | O_CREAT | O_EXCL, 0600);
        if (next < 0 || write(next, "new", 3) != 3 || close(next)
            || fchmod(fd, 0640) || symlinkat("next", dir, "pending")
            || renameat(dir, "pending", dir, "alias")) _exit(8);
        _exit(0);
    }
    int status;
    CHECK(waitpid(child, &status, 0) == child && WIFEXITED(status) && !WEXITSTATUS(status));
    CHECK(stat(link, &st) == 0 && st.st_ino != before.st_ino && st.st_size == 3);
    CHECK(fstat(fd, &st) == 0 && st.st_ino == before.st_ino && (st.st_mode & 0777) == 0640);
    CHECK(unlinkat(dir, "next", 0) == 0);
    CHECK(stat(link, &st) < 0 && errno == ENOENT);
    CHECK(lstat(link, &st) == 0 && S_ISLNK(st.st_mode));
    CHECK(unlinkat(dir, "alias", 0) == 0);
    return 0;
}

int main(void) {
    char path[] = "posix-test-XXXXXX";
    CHECK(mkdtemp(path) != NULL);
    int dir = open(path, O_RDONLY | O_DIRECTORY);
    CHECK(dir >= 0);
    int fd = openat(dir, "body", O_RDWR | O_CREAT | O_EXCL, 0600);
    CHECK(fd >= 0);
    unsigned char input[4096], output[4096];
    for (int i = 0; i < 4096; ++i) input[i] = (unsigned char)i;
    CHECK(write(fd, input, sizeof input) == sizeof input);
    CHECK(fsync(fd) == 0);
    CHECK(lseek(fd, 0, SEEK_SET) == 0);
    int alias = dup(fd);
    CHECK(alias >= 0);
    CHECK(read(alias, output, 3) == 3 && !memcmp(input, output, 3));
    CHECK(pread(fd, output, 8, 127) == 8 && !memcmp(input + 127, output, 8));
    CHECK(lseek(fd, 0, SEEK_CUR) == 3);
    CHECK(fcntl(alias, F_SETFD, FD_CLOEXEC) == 0);
    CHECK(fcntl(fd, F_GETFD) == 0);
    CHECK(lock_test(dir, alias) == 0);
    CHECK(close(alias) == 0);
    CHECK(lseek(fd, 0, SEEK_CUR) == 4);

    struct stat st, file;
    CHECK(fstat(fd, &file) == 0);
    for (int trial = 0; trial < 5; ++trial) {
        int64_t start = now();
        for (int i = 0; i < 1024; ++i) {
            int copy = dup(fd);
            CHECK(copy >= 0 && close(copy) == 0);
        }
        int64_t copies = now();
        for (int i = 0; i < 1024; ++i) CHECK(lseek(fd, 0, SEEK_CUR) == 4);
        int64_t seeks = now();
        for (int i = 0; i < 512; ++i)
            CHECK(fstat(fd, &st) == 0 && st.st_size == 4096);
        int64_t stats = now();
        for (int i = 0; i < 512; ++i) {
            CHECK(pread(fd, output, sizeof output, 0) == sizeof output);
            CHECK(!memcmp(input, output, sizeof input));
        }
        int64_t reads = now();
        for (int i = 0; i < 256; ++i) {
            int f = openat(dir, "body", O_RDWR);
            CHECK(f >= 0 && close(f) == 0);
        }
        int64_t opens = now();
        for (int i = 0; i < 512; ++i) {
            int f = openat(dir, "body", O_RDONLY);
            CHECK(f >= 0 && fstat(f, &st) == 0);
            CHECK(st.st_ino == file.st_ino && st.st_size == file.st_size && st.st_mode == file.st_mode);
            CHECK(st.st_uid == file.st_uid && st.st_gid == file.st_gid && st.st_nlink == file.st_nlink);
            CHECK(st.st_blocks == file.st_blocks && st.st_blksize == file.st_blksize);
            CHECK(close(f) == 0);
        }
        int64_t opened_stats = now();
        printf("POSIX trial=%d dup_ns=%lld seek_ns=%lld stat_ns=%lld pread_ns=%lld open_ns=%lld openstat_ns=%lld\n",
               trial, (long long)(copies - start), (long long)(seeks - copies),
               (long long)(stats - seeks), (long long)(reads - stats), (long long)(opens - reads),
               (long long)(opened_stats - opens));
    }
    CHECK(metadata_test(path, dir, fd) == 0);
    CHECK(renameat(dir, "body", dir, "renamed") == 0);
    CHECK(ftruncate(fd, 11) == 0);
    CHECK(fdatasync(fd) == 0);
    CHECK(fstatat(dir, "renamed", &st, 0) == 0 && st.st_size == 11);
    CHECK(unlinkat(dir, "renamed", 0) == 0);
    CHECK(pread(fd, output, sizeof output, 0) == 11 && !memcmp(input, output, 11));
    CHECK(!close(fd) && !close(dir) && !rmdir(path));
    puts("POSIX-LIBRARY-PASS");
    return 0;
}
