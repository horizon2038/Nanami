// Exercise data limits without committing the reserved virtual pages.
#define _GNU_SOURCE
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/resource.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "data-limit failed at %d %s errno=%d\n", __LINE__, #expr, errno); \
    exit(1); \
} } while (0)

enum { PAGE = 4096, MIB = 1024 * 1024, RW = PROT_READ | PROT_WRITE };
static const int flags = MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE;

static void check_inheritance(const char *path)
{
    pid_t child = fork();
    CHECK(child >= 0);
    if (!child) {
        struct rlimit limit;
        CHECK(getrlimit(RLIMIT_DATA, &limit) == 0);
        CHECK(limit.rlim_cur == MIB && limit.rlim_max == 8UL * 1024 * MIB);
        limit.rlim_max = limit.rlim_cur;
        CHECK(setrlimit(RLIMIT_DATA, &limit) == 0);
        limit.rlim_max++;
        CHECK(setrlimit(RLIMIT_DATA, &limit) == -1 && errno == EPERM);
        CHECK(mmap(NULL, 2 * MIB, RW, flags, -1, 0) == MAP_FAILED && errno == ENOMEM);
        execl(path, path, "child", (char *)NULL);
        _exit(1);
    }
    int status;
    CHECK(waitpid(child, &status, 0) == child && WIFEXITED(status) && WEXITSTATUS(status) == 0);
}

int main(int argc, char **argv)
{
    setbuf(stdout, NULL);
    if (argc == 2 && !strcmp(argv[1], "child")) {
        struct rlimit inherited;
        CHECK(getrlimit(RLIMIT_DATA, &inherited) == 0);
        CHECK(inherited.rlim_cur == MIB && inherited.rlim_max == MIB);
        CHECK(mmap(NULL, 2 * MIB, RW, flags, -1, 0) == MAP_FAILED && errno == ENOMEM);
        return 0;
    }
    struct rlimit old, saved, limit = {8UL * 1024 * MIB, 8UL * 1024 * MIB};
    CHECK(getrlimit(RLIMIT_DATA, &saved) == 0);
    CHECK(prlimit(0, RLIMIT_DATA, &limit, &old) == 0);
    CHECK(old.rlim_cur == saved.rlim_cur && old.rlim_max == saved.rlim_max);
    CHECK(getrlimit(RLIMIT_DATA, &old) == 0 && old.rlim_cur == limit.rlim_cur && old.rlim_max == limit.rlim_max);
    puts("limit 8 GiB accepted");
    unsigned char *p = mmap(NULL, 2 * MIB, PROT_NONE, flags, -1, 0);
    CHECK(p != MAP_FAILED);
    CHECK(mprotect(p, PAGE, RW) == 0);
    *p = 42;
    limit.rlim_cur = MIB;
    CHECK(setrlimit(RLIMIT_DATA, &limit) == 0);
    check_inheritance(argv[0]);
    CHECK(mmap(NULL, 2 * MIB, RW, flags, -1, 0) == MAP_FAILED && errno == ENOMEM);
    CHECK(mprotect(p, 2 * MIB, RW) == -1 && errno == ENOMEM);
    CHECK(*p == 42);
    CHECK(mremap(p, PAGE, 2 * MIB, MREMAP_MAYMOVE) == MAP_FAILED && errno == ENOMEM);
    CHECK(*p == 42);
    long brk = syscall(SYS_brk, 0);
    CHECK(brk > 0 && syscall(SYS_brk, brk + 2 * MIB) == brk);
    void *ro = mmap(NULL, 2 * MIB, PROT_READ, flags, -1, 0);
    CHECK(ro != MAP_FAILED && munmap(ro, 2 * MIB) == 0);
    limit.rlim_cur = PAGE;
    CHECK(setrlimit(RLIMIT_DATA, &limit) == 0);
    void *shared = mmap(NULL, PAGE, RW, MAP_SHARED | MAP_ANONYMOUS, -1, 0);
    CHECK(shared != MAP_FAILED);
    CHECK(mprotect(shared, PAGE, PROT_READ) == 0 && mprotect(shared, PAGE, RW) == 0);
    CHECK(munmap(shared, PAGE) == 0);
    CHECK(mmap(NULL, PAGE, RW, flags, -1, 0) == MAP_FAILED && errno == ENOMEM);
    limit.rlim_cur = 3 * MIB;
    CHECK(setrlimit(RLIMIT_DATA, &limit) == 0);
    CHECK(mprotect(p, 2 * MIB, RW) == 0 && *p == 42);
    CHECK(mmap(NULL, 2 * MIB, RW, flags, -1, 0) == MAP_FAILED && errno == ENOMEM);
    CHECK(munmap(p, 2 * MIB) == 0);
    p = mmap(NULL, 2 * MIB, RW, flags, -1, 0);
    CHECK(p != MAP_FAILED && munmap(p, 2 * MIB) == 0);
    puts("DATA-LIMIT-PASS");
    return 0;
}
