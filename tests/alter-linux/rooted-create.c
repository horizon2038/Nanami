#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "rooted-create line %d failed %s (errno %d)\n", __LINE__, #expr, errno); \
    return 1; \
} } while (0)

int main(void) {
    char dir[] = "rooted-create.XXXXXX";
    struct stat st;
    umask(0027);
    CHECK(mkdtemp(dir));
    int parent = open(dir, O_RDONLY | O_DIRECTORY);
    CHECK(parent >= 0);
    CHECK(mkdirat(parent, "profile", 0777) == 0);
    CHECK(mkdirat(parent, "profile", 0700) == -1 && errno == EEXIST);
    int profile = openat(parent, "profile", O_RDONLY | O_DIRECTORY);
    CHECK(profile >= 0);
    CHECK(fstat(profile, &st) == 0 && (st.st_mode & 07777) == 0750);
    int flags = O_CREAT | O_EXCL | O_RDWR | O_CLOEXEC;
    int fd = openat(profile, "lock", flags, 0666);
    CHECK(fd >= 0);
    CHECK(fcntl(fd, F_GETFD) == FD_CLOEXEC);
    CHECK(write(fd, "test", 4) == 4);
    CHECK(openat(profile, "lock", flags | O_TRUNC, 0600) == -1 && errno == EEXIST);
    CHECK(fstat(fd, &st) == 0 && st.st_size == 4 && (st.st_mode & 07777) == 0640);
    CHECK(st.st_uid == geteuid() && st.st_gid == getegid());
    char data[4];
    CHECK(pread(fd, data, sizeof(data), 0) == 4 && !memcmp(data, "test", 4));
    CHECK(close(fd) == 0);
    CHECK(symlinkat("lock", profile, "link") == 0);
    CHECK(openat(profile, "link", flags, 0600) == -1 && errno == EEXIST);
    CHECK(unlinkat(profile, "lock", 0) == 0);
    CHECK(openat(profile, "link", flags, 0600) == -1 && errno == EEXIST);
    CHECK(openat(profile, "lock", O_RDONLY) == -1 && errno == ENOENT);
    CHECK(unlinkat(profile, "link", 0) == 0);
    CHECK(close(profile) == 0);
    CHECK(unlinkat(parent, "profile", AT_REMOVEDIR) == 0);
    CHECK(close(parent) == 0);
    CHECK(rmdir(dir) == 0);
    puts("ROOTED-CREATE-PASS");
    return 0;
}
