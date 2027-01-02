#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/auxv.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "rooted-create line %d failed %s (errno %d)\n", __LINE__, #expr, errno); \
    return 1; \
} } while (0)

int main(void) {
    char dir[] = "rooted-create.XXXXXX";
    struct stat st;
    uid_t uid, euid, suid;
    gid_t gid, egid, sgid;
    CHECK(getresuid(&uid, &euid, &suid) == 0 && getresgid(&gid, &egid, &sgid) == 0);
    CHECK(uid == getuid() && euid == geteuid() && suid == euid);
    CHECK(gid == getgid() && egid == getegid() && sgid == egid);
    errno = 0;
    CHECK(getauxval(AT_UID) == uid && getauxval(AT_EUID) == euid && !errno);
    CHECK(getauxval(AT_GID) == gid && getauxval(AT_EGID) == egid && !errno);
    CHECK(setresuid(-1, euid, -1) == 0 && setresgid(-1, egid, -1) == 0);
    umask(0027);
    CHECK(mkdtemp(dir));
    int parent = open(dir, O_RDONLY | O_DIRECTORY);
    CHECK(parent >= 0);
    CHECK(mkdirat(parent, "profile", 0777) == 0);
    CHECK(mkdirat(parent, "profile", 0700) == -1 && errno == EEXIST);
    int profile = openat(parent, "profile", O_RDONLY | O_DIRECTORY);
    CHECK(profile >= 0);
    CHECK(fstat(profile, &st) == 0 && (st.st_mode & 07777) == 0750);
    CHECK(mknodat(profile, "node", S_IFREG | 0666, 0) == 0);
    CHECK(fstatat(profile, "node", &st, 0) == 0 && S_ISREG(st.st_mode));
    CHECK(st.st_uid == euid && st.st_gid == egid && (st.st_mode & 07777) == 0640);
    CHECK(mknodat(profile, "node", 0600, 0) == -1 && errno == EEXIST);
    CHECK(unlinkat(profile, "node", 0) == 0);
    CHECK(mknodat(parent, "profile", 0600, 0) == -1 && errno == EEXIST);
    if (euid != 0) {
        CHECK(fchmod(profile, 0500) == 0);
        CHECK(mknodat(profile, "denied", 0600, 0) == -1 && errno == EACCES);
        CHECK(fchmod(profile, 0750) == 0);
        CHECK(fstatat(profile, "denied", &st, 0) == -1 && errno == ENOENT);
    }
    /* O_TRUNC requires write access even when the resulting fd is read-only. */
    int input = openat(profile, "input", O_CREAT | O_RDONLY, 0666);
    CHECK(input >= 0 && fstat(input, &st) == 0);
    CHECK(st.st_uid == euid && st.st_gid == egid && (st.st_mode & 07777) == 0640);
    CHECK(write(input, "x", 1) == -1 && errno == EBADF && close(input) == 0);
    /* cp probes an existing destination as a directory before overwriting it. */
    CHECK(openat(profile, "input", O_PATH | O_DIRECTORY) == -1 && errno == ENOTDIR);
    CHECK(openat(profile, "input", O_RDONLY | O_DIRECTORY) == -1 && errno == ENOTDIR);
    CHECK(openat(profile, "absent", O_PATH | O_DIRECTORY) == -1 && errno == ENOENT);
    input = openat(profile, "input", O_WRONLY);
    CHECK(input >= 0 && write(input, "yes", 3) == 3 && fchmod(input, 0400) == 0 && close(input) == 0);
    if (euid != 0) {
        CHECK(openat(profile, "input", O_RDONLY | O_TRUNC) == -1 && errno == EACCES);
    }
    input = openat(profile, "input", O_RDONLY | O_CREAT, 0);
    CHECK(input >= 0 && fstat(input, &st) == 0 && st.st_size == 3);
    CHECK(fchmod(input, 0600) == 0 && close(input) == 0);
    input = openat(profile, "input", O_RDONLY | O_TRUNC);
    CHECK(input >= 0 && fstat(input, &st) == 0 && st.st_size == 0);
    CHECK(write(input, "x", 1) == -1 && errno == EBADF && close(input) == 0);
    CHECK(unlinkat(profile, "input", 0) == 0);
    int output = openat(profile, "output", O_CREAT | O_WRONLY, 0200);
    CHECK(output >= 0 && write(output, "saved", 5) == 5);
    char scratch;
    CHECK(read(output, &scratch, 1) == -1 && errno == EBADF);
    CHECK(fstat(output, &st) == 0 && st.st_uid == euid && st.st_gid == egid);
    CHECK(close(output) == 0);
    if (euid != 0) {
        CHECK(openat(profile, "output", O_RDWR | O_TRUNC) == -1 && errno == EACCES);
        CHECK(fstatat(profile, "output", &st, 0) == 0 && st.st_size == 5);
    }
    output = openat(profile, "output", O_WRONLY | O_TRUNC);
    CHECK(output >= 0 && fstat(output, &st) == 0 && st.st_size == 0);
    CHECK(fchmod(output, 0400) == 0 && close(output) == 0);
    if (euid != 0) {
        CHECK(openat(profile, "output", O_WRONLY | O_TRUNC) == -1 && errno == EACCES);
    }
    CHECK(unlinkat(profile, "output", 0) == 0);
    int flags = O_CREAT | O_EXCL | O_RDWR | O_CLOEXEC;
    int fd = openat(profile, "lock", flags, 0666);
    CHECK(fd >= 0);
    CHECK(fcntl(fd, F_GETFD) == FD_CLOEXEC);
    CHECK(write(fd, "test", 4) == 4);
    CHECK(openat(profile, "lock", flags | O_TRUNC, 0600) == -1 && errno == EEXIST);
    CHECK(fstat(fd, &st) == 0 && st.st_size == 4 && (st.st_mode & 07777) == 0640);
    CHECK(st.st_uid == geteuid() && st.st_gid == getegid());
    CHECK(fchmod(fd, 0600) == 0);
    CHECK(fstatat(profile, "lock", &st, 0) == 0 && (st.st_mode & 07777) == 0600);
    CHECK(fchown(fd, -1, egid) == 0);
    if (euid != 0) {
        CHECK(setuid(0) == -1 && errno == EPERM);
        CHECK(fchown(fd, 0, -1) == -1 && errno == EPERM);
        CHECK(fchownat(profile, "lock", 0, -1, 0) == -1 && errno == EPERM);
    }
    CHECK(fchmodat(profile, "lock", 0640, 0) == 0);
    CHECK(fstat(fd, &st) == 0 && st.st_uid == euid && st.st_gid == egid);
    char data[4];
    CHECK(pread(fd, data, sizeof(data), 0) == 4 && !memcmp(data, "test", 4));
    CHECK(close(fd) == 0);
    CHECK(unlinkat(parent, "profile", 0) == -1 && errno == EISDIR);
    CHECK(unlinkat(parent, "profile/.", AT_REMOVEDIR) == -1 && errno == EINVAL);
    CHECK(unlinkat(parent, "profile", AT_REMOVEDIR) == -1 && errno == ENOTEMPTY);
    CHECK(unlinkat(profile, "lock", AT_REMOVEDIR) == -1 && errno == ENOTDIR);
    CHECK(unlinkat(profile, "lock/", 0) == -1 && errno == ENOTDIR);
    CHECK(symlinkat("profile", parent, "alias") == 0);
    CHECK(unlinkat(parent, "alias/", AT_REMOVEDIR) == -1 && errno == ENOTDIR);
    CHECK(unlinkat(parent, "alias", 0) == 0);
    CHECK(fstatat(parent, "profile", &st, 0) == 0 && S_ISDIR(st.st_mode));
    CHECK(symlinkat("lock", profile, "link") == 0);
    CHECK(mknodat(profile, "lock", 0600, 0) == -1 && errno == EEXIST);
    CHECK(mknodat(profile, "link", S_IFREG | 0600, 0) == -1 && errno == EEXIST);
    CHECK(fstatat(profile, "lock", &st, 0) == 0 && st.st_size == 4);
    /* A hard link to a symlink and one to its referent are distinct. */
    struct stat source;
    CHECK(fstatat(profile, "link", &source, AT_SYMLINK_NOFOLLOW) == 0);
    CHECK(linkat(profile, "link", parent, "hard", 0) == 0);
    CHECK(fstatat(parent, "hard", &st, AT_SYMLINK_NOFOLLOW) == 0 && S_ISLNK(st.st_mode));
    CHECK(st.st_ino == source.st_ino && st.st_nlink == 2);
    CHECK(linkat(profile, "lock", parent, "hard", 0) == -1 && errno == EEXIST);
    CHECK(unlinkat(parent, "hard", 0) == 0);
    CHECK(linkat(profile, "link", parent, "hard", AT_SYMLINK_FOLLOW) == 0);
    CHECK(fstatat(profile, "lock", &source, 0) == 0 && source.st_nlink == 2);
    CHECK(fstatat(parent, "hard", &st, AT_SYMLINK_NOFOLLOW) == 0 && S_ISREG(st.st_mode));
    CHECK(st.st_ino == source.st_ino && st.st_uid == euid);
    CHECK(unlinkat(parent, "hard", 0) == 0);
    CHECK(linkat(profile, "absent", parent, "hard", 0) == -1 && errno == ENOENT);
    CHECK(linkat(profile, "lock", parent, "hard/", 0) == -1 && errno == ENOENT);
    CHECK(linkat(profile, "lock", parent, "profile/", 0) == -1 && errno == EEXIST);
    CHECK(linkat(parent, "profile", parent, "hard", 0) == -1 && errno == EPERM);
    CHECK(mknodat(profile, "link", 0644, 0) == -1 && errno == EEXIST);
    CHECK(openat(profile, "link", flags, 0600) == -1 && errno == EEXIST);
    CHECK(openat(profile, "link", O_NOFOLLOW | O_RDWR | O_TRUNC) == -1 && errno == ELOOP);
    CHECK(openat(profile, ".", O_RDWR) == -1 && errno == EISDIR);
    fd = openat(profile, "link", O_RDWR | O_CREAT, 0600);
    CHECK(fd >= 0 && read(fd, data, sizeof(data)) == 4 && !memcmp(data, "test", 4));
    CHECK(fstat(fd, &st) == 0 && (st.st_mode & 07777) == 0640);
    int second = openat(profile, "lock", O_RDWR | O_TRUNC);
    CHECK(second >= 0 && close(second) == 0);
    CHECK(fstat(fd, &st) == 0 && st.st_size == 0 && close(fd) == 0);
    CHECK(openat(profile, "missing", O_RDWR) == -1 && errno == ENOENT);
    second = openat(profile, "missing", O_RDWR | O_CREAT, 0666);
    CHECK(second >= 0 && fstat(second, &st) == 0 && (st.st_mode & 07777) == 0640);
    CHECK(close(second) == 0 && unlinkat(profile, "missing", 0) == 0);
    /* Save a new profile under a temporary name, replacing a live file. */
    int old = openat(profile, "lock", O_RDONLY);
    CHECK(old >= 0);
    int saved = openat(parent, "tmp", flags, 0600);
    CHECK(saved >= 0 && write(saved, "data", 4) == 4 && close(saved) == 0);
    CHECK(renameat(parent, "tmp/", profile, "lock") == -1 && errno == ENOTDIR);
    CHECK(renameat(parent, "tmp", parent, "profile") == -1 && errno == EISDIR);
    CHECK(syscall(SYS_renameat2, parent, "tmp", profile, "lock", RENAME_NOREPLACE) == -1 && errno == EEXIST);
    CHECK(syscall(SYS_renameat2, parent, "tmp", profile, "link", RENAME_NOREPLACE) == -1 && errno == EEXIST);
    CHECK(syscall(SYS_renameat2, parent, "tmp", profile, "new", RENAME_NOREPLACE) == 0);
    CHECK(syscall(SYS_renameat2, profile, "new", parent, "tmp", 0) == 0);
    CHECK(renameat(parent, "tmp", profile, "lock") == 0);
    CHECK(fstat(old, &st) == 0 && st.st_size == 0 && close(old) == 0);
    CHECK(renameat(parent, "tmp", profile, "lock") == -1 && errno == ENOENT);
    CHECK(renameat(profile, "lock", profile, "lock") == 0);
    CHECK(renameat(profile, "link", profile, "alias") == 0);
    CHECK(fstatat(profile, "alias", &st, AT_SYMLINK_NOFOLLOW) == 0 && S_ISLNK(st.st_mode));
    CHECK(renameat(profile, "alias", profile, "link") == 0);
    saved = openat(profile, "link", O_RDONLY);
    CHECK(saved >= 0 && read(saved, data, 4) == 4 && !memcmp(data, "data", 4));
    CHECK(close(saved) == 0);
    CHECK(unlinkat(profile, "lock", 0) == 0);
    CHECK(mknodat(profile, "link", 0644, 0) == -1 && errno == EEXIST);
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
