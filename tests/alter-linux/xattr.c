/* Alter VFS providers resolve the target but cannot persist xattrs. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <sys/xattr.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "%s:%d: %s (errno %d)\n", __FILE__, __LINE__, #expr, errno); \
    return 1; \
} } while (0)
#define FAIL(call, error) CHECK((call) == -1 && errno == (error))

int main(void)
{
    char path[] = "/tmp/xattr-XXXXXX";
    const char key[] = "user.test";
    char value[] = "untouched";
    int fd = mkstemp(path);
    CHECK(fd >= 0);
    FAIL(setxattr(path, key, value, 1, XATTR_CREATE), EOPNOTSUPP);
    FAIL(fsetxattr(fd, key, value, 1, XATTR_REPLACE), EOPNOTSUPP);
    FAIL(getxattr(path, key, NULL, 0), EOPNOTSUPP);
    FAIL(fgetxattr(fd, key, value, sizeof(value)), EOPNOTSUPP);
    FAIL(listxattr(path, NULL, 0), EOPNOTSUPP);
    FAIL(flistxattr(fd, value, sizeof(value)), EOPNOTSUPP);
    FAIL(removexattr(path, key), EOPNOTSUPP);
    FAIL(fremovexattr(fd, key), EOPNOTSUPP);
    CHECK(!strcmp(value, "untouched"));
    FAIL(fsetxattr(-1, key, NULL, 0, 0), EBADF);
    FAIL(flistxattr(-1, NULL, 0), EBADF);
    FAIL(fremovexattr(-1, key), EBADF);
    FAIL(fsetxattr(fd, key, value, 0, 4), EINVAL);
    FAIL(fsetxattr(fd, "", value, 0, 0), ERANGE);
    FAIL(syscall(SYS_fsetxattr, fd, key, NULL, 65537, 0), E2BIG);
    FAIL(syscall(SYS_fsetxattr, fd, key, NULL, 1, 0), EFAULT);
    char name[257];
    memset(name, 'x', sizeof(name) - 1);
    name[sizeof(name) - 1] = 0;
    FAIL(fremovexattr(fd, name), ERANGE);
    CHECK(unlink(path) == 0);
    FAIL(setxattr(path, key, NULL, 0, 0), ENOENT);
    FAIL(fsetxattr(fd, key, NULL, 0, 0), EOPNOTSUPP);
    CHECK(close(fd) == 0);
    CHECK(symlink("missing-target", path) == 0);
    FAIL(setxattr(path, key, value, 1, 0), ENOENT);
    FAIL(listxattr(path, NULL, 0), ENOENT);
    FAIL(removexattr(path, key), ENOENT);
    FAIL(lsetxattr(path, key, value, 1, 0), EOPNOTSUPP);
    FAIL(lgetxattr(path, key, NULL, 0), EOPNOTSUPP);
    FAIL(llistxattr(path, NULL, 0), EOPNOTSUPP);
    FAIL(lremovexattr(path, key), EOPNOTSUPP);
    CHECK(unlink(path) == 0);
    puts("XATTR-PASS");
    return 0;
}
