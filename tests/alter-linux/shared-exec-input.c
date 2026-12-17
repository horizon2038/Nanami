// Check execve's first read of argv, envp and strings in a shared file.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "shared-exec-input line %d failed %s (errno %d)\n", __LINE__, #expr, errno); \
    return 1; \
} } while (0)

int main(int argc, char **argv) {
    static const char arg[] = "fresh-argument";
    static const char env[] = "NANAMI_EXEC=live";
    char path[96];
    snprintf(path, sizeof(path), "/tmp/nanami-exec-%ld", (long)getpid());
    if (argc == 2) {
        CHECK(unlink(path) == 0);
        CHECK(strcmp(argv[0], "new-name") == 0 && strcmp(argv[1], arg) == 0);
        CHECK(getenv("NANAMI_EXEC") && strcmp(getenv("NANAMI_EXEC"), "live") == 0);
        int fd = open("/proc/self/cmdline", O_RDONLY);
        CHECK(fd >= 0);
        char line[64];
        static const char expected[] = "new-name\0fresh-argument";
        CHECK(read(fd, line, sizeof(line)) == (ssize_t)sizeof(expected));
        CHECK(memcmp(line, expected, sizeof(expected)) == 0);
        CHECK(close(fd) == 0);
        puts("SHARED-EXEC-INPUT-PASS");
        return 0;
    }

    CHECK(argc == 1);
    long page = sysconf(_SC_PAGESIZE);
    CHECK(page > 0);
    int fd = open(path, O_CREAT | O_EXCL | O_RDWR | O_CLOEXEC, 0600);
    CHECK(fd >= 0);
    size_t length = 129 * page;
    CHECK(ftruncate(fd, length) == 0);
    CHECK(pwrite(fd, arg, sizeof(arg), 101 * page - 3) == (ssize_t)sizeof(arg));
    CHECK(pwrite(fd, env, sizeof(env), 108 * page) == (ssize_t)sizeof(env));

    // First reserve the address range to encode the two pointer arrays.
    // Write only through the descriptor. The new mapping is never touched
    // by userspace before the syscall.
    char *base = mmap(NULL, length, PROT_READ, MAP_SHARED, fd, 0);
    CHECK(base != MAP_FAILED);
    char *args[] = {"new-name", base + 101 * page - 3, NULL};
    char *vars[] = {base + 108 * page, NULL};
    CHECK(pwrite(fd, args, sizeof(args), 90 * page) == (ssize_t)sizeof(args));
    CHECK(pwrite(fd, vars, sizeof(vars), 94 * page) == (ssize_t)sizeof(vars));
    execve(argv[0], (char **)(base + 90 * page), (char **)(base + 94 * page));
    int saved = errno;
    unlink(path);
    errno = saved;
    perror("shared-exec-input execve");
    return 1;
}
