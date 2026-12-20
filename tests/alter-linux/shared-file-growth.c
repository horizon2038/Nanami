// Expand a read-only MAP_SHARED view after an ordinary file grows.
#define _GNU_SOURCE
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>
#include <fcntl.h>
#include <stdlib.h>
#include <stdio.h>
#include <signal.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "mremap failed at %d %s\n", __LINE__, #expr); \
    return 1; \
} } while (0)

static void bus(int sig)
{
    _exit(sig == SIGBUS ? 77 : 78);
}

int main(void)
{
    enum { PAGE = 4096 };
    char path[] = "/tmp/shared-grow-XXXXXX";
    int fd = mkstemp(path);
    CHECK(fd >= 0);
    CHECK(unlink(path) == 0);
    CHECK(signal(SIGBUS, bus) != SIG_ERR);
    CHECK(ftruncate(fd, 2 * PAGE) == 0);
    unsigned char *p = mmap(NULL, PAGE, PROT_READ, MAP_SHARED, fd, PAGE);
    CHECK(p != MAP_FAILED);
    CHECK(pwrite(fd, "Q", 1, 2 * PAGE + 35) == 1);
    struct stat st;
    CHECK(fstat(fd, &st) == 0 && st.st_size == 2 * PAGE + 36);
    CHECK(close(fd) == 0);
    p = mremap(p, PAGE, 2 * PAGE, MREMAP_MAYMOVE);
    CHECK(p != MAP_FAILED);
    CHECK(p[PAGE + 35] == 'Q' && p[PAGE + 36] == 0);
    CHECK(munmap(p, 2 * PAGE) == 0);
    puts("SHARED-GROW-PASS");
    return 0;
}
