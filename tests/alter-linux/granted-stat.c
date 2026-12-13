/* Run on an empty, private test directory on the guest's ext2 mount.
 * Build with gcc -O2 -static -Wall -Wextra -Werror granted-stat.c -o granted-stat
 * Optional arguments are a directory and the path for the results file. */
#define _GNU_SOURCE
#include <fcntl.h>
#include <inttypes.h>
#include <stdio.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

enum { N = 256, BATCHES = 32 };
static const unsigned fields = STATX_INO | STATX_SIZE | STATX_MODE | STATX_TYPE | STATX_NLINK;

static uint64_t now(void) {
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t)) _exit(80);
    return (uint64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

static int check(int fd, ino_t inode, size_t size, unsigned mode, unsigned links) {
    struct statx s;
    return !syscall(SYS_statx, fd, "", AT_EMPTY_PATH, fields, &s) &&
           (s.stx_mask & fields) == fields && s.stx_ino == inode &&
           s.stx_size == size && s.stx_mode == (S_IFREG | mode) && s.stx_nlink == links;
}

int main(int argc, char **argv) {
    if (argc > 3 || chdir(argc > 1 ? argv[1] : "/tmp")) return 1;
    int writer = open("grant-original", O_RDWR | O_CREAT | O_EXCL, 0600);
    int fd = open("grant-original", O_RDONLY);
    struct stat s;
    if (writer < 0 || fd < 0 || fstat(writer, &s) || !s.st_ino ||
        !check(fd, s.st_ino, 0, 0600, 1)) return 2;
    int alias = dup(fd);
    if (alias < 0 || pwrite(writer, "z", 1, 8192) != 1 ||
        !check(alias, s.st_ino, 8193, 0600, 1)) return 3;
    pid_t child = fork();
    if (child < 0) return 4;
    if (!child) {
        if (ftruncate(writer, 7) || fchmod(writer, 0640) ||
            link("grant-original", "grant-link") ||
            !check(fd, s.st_ino, 7, 0640, 2)) _exit(81);
        _exit(0);
    }
    int status;
    if (waitpid(child, &status, 0) != child || !WIFEXITED(status) || WEXITSTATUS(status) ||
        !check(alias, s.st_ino, 7, 0640, 2)) return 5;
    if (rename("grant-link", "grant-moved") || unlink("grant-original") ||
        !check(fd, s.st_ino, 7, 0640, 1) || unlink("grant-moved") ||
        !check(fd, s.st_ino, 7, 0640, 0)) return 6;

    /* Force reuse of the exact descriptor while the unlinked file is live. */
    int other = open("grant-new", O_RDWR | O_CREAT | O_EXCL, 0600);
    struct stat t;
    if (other < 0 || fstat(other, &t) || !t.st_ino || t.st_ino == s.st_ino ||
        close(fd) || open("grant-new", O_RDONLY) != fd ||
        !check(fd, t.st_ino, 0, 0600, 1) || !check(alias, s.st_ino, 7, 0640, 0)) return 7;

    uint64_t once[BATCHES], pair[BATCHES];
    for (int j = 0; j < BATCHES; ++j) {
        uint64_t start = now();
        for (int i = 0; i < N; ++i)
            if (!check(fd, t.st_ino, 0, 0600, 1)) return 8;
        uint64_t middle = now();
        for (int i = 0; i < N; ++i)
            if (!(i & 1 ? check(alias, s.st_ino, 7, 0640, 0) :
                         check(fd, t.st_ino, 0, 0600, 1))) return 9;
        uint64_t end = now();
        if (middle <= start || end <= middle) return 10;
        once[j] = middle - start;
        pair[j] = end - middle;
    }

    if (fchmod(other, 0644) || ftruncate(other, 12) ||
        !check(fd, t.st_ino, 12, 0644, 1) || lseek(fd, 0, SEEK_CUR) ||
        lseek(alias, 0, SEEK_CUR) || close(alias) || close(writer) ||
        close(fd) || close(other) || unlink("grant-new")) return 11;
    FILE *out = fopen(argc > 2 ? argv[2] : "nanami-mmap-result", "wx");
    if (!out) return 12;
    for (int i = 0; i < BATCHES; ++i)
        fprintf(out, "STAT batch=%d count=%d single=%" PRIu64 " pair=%" PRIu64 "\n",
                i, N, once[i], pair[i]);
    fprintf(out, "GRANTED-STAT-PASS\n");
    return ferror(out) || fflush(out) || fsync(fileno(out)) || fclose(out);
}
