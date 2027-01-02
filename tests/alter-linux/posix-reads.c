/* The same binary runs on Linux and in Alter's isolated and UtD modes. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "posix-reads line %d errno %d\n", __LINE__, errno); \
    return 1; \
} } while (0)

enum { PAGE = 4096 };

static int read_at(int fd, off_t offset, int expected) {
    unsigned char ch;
    return pread(fd, &ch, 1, offset) == 1 && ch == expected;
}

int main(void) {
    char path[] = "reads-XXXXXX";
    CHECK(mkdtemp(path));
    int dir = open(path, O_DIRECTORY | O_RDONLY);
    CHECK(dir >= 0);
    int writer = openat(dir, "data", O_RDWR | O_CREAT | O_EXCL, 0600);
    CHECK(writer >= 0);
    unsigned char source[PAGE * 2], output[PAGE];
    for (unsigned i = 0; i < sizeof source; ++i) source[i] = (unsigned char)(i * 7 + 11);
    CHECK(write(writer, source, sizeof source) == sizeof source);
    CHECK(linkat(dir, "data", dir, "alias", 0) == 0);
    int reader = openat(dir, "alias", O_RDONLY);
    CHECK(reader >= 0);
    int copy = dup(reader);
    CHECK(copy >= 0);
    CHECK(read(reader, output, PAGE) == PAGE && !memcmp(source, output, PAGE));
    CHECK(lseek(copy, 32, SEEK_SET) == 32);
    CHECK(read(reader, output, 64) == 64 && !memcmp(source + 32, output, 64));
    for (off_t i = 0; i < 1024; ++i) {
        CHECK(pread(copy, output, 128, i) == 128);
        CHECK(!memcmp(output, source + i, 128));
    }
    CHECK(lseek(reader, 0, SEEK_CUR) == 96);
    CHECK(pread(copy, output, PAGE, PAGE - 13) == PAGE);
    CHECK(!memcmp(output, source + PAGE - 13, PAGE));
    CHECK(read_at(reader, 96, source[96]));
    pid_t child = fork();
    CHECK(child >= 0);
    if (!child) {
        if (read(copy, output, 11) != 11 || memcmp(output, source + 96, 11)) _exit(2);
        if (pwrite(writer, "Z", 1, 96) != 1) _exit(3);
        _exit(0);
    }
    int status;
    CHECK(waitpid(child, &status, 0) == child && WIFEXITED(status) && !WEXITSTATUS(status));
    CHECK(lseek(reader, 0, SEEK_CUR) == 107);
    CHECK(read_at(reader, 96, 'Z'));
    CHECK(close(copy) == 0);

    // A shared mapping may change repeatedly without a write syscall.
    volatile unsigned char *view = mmap(NULL, PAGE, PROT_READ | PROT_WRITE, MAP_SHARED, writer, 0);
    CHECK(view != MAP_FAILED);
    for (unsigned i = 0; i < 64; ++i) {
        view[96] = i;
        CHECK(read_at(reader, 96, i));
    }
    CHECK(msync((void *)view, PAGE, MS_SYNC) == 0);
    view[96] = 'V';
    CHECK(read_at(reader, 96, 'V'));
    CHECK(munmap((void *)view, PAGE) == 0);
    CHECK(read_at(reader, 96, 'V'));

    CHECK(ftruncate(writer, 97) == 0);
    CHECK(pread(reader, output, 8, 96) == 1 && output[0] == 'V');
    CHECK(pread(reader, output, 1, 97) == 0);
    CHECK(ftruncate(writer, PAGE) == 0);
    CHECK(pread(reader, output, 8, 96) == 8 && output[0] == 'V');
    for (int i = 1; i < 8; ++i) CHECK(output[i] == 0);
    CHECK(close(writer) == 0);
    CHECK(unlinkat(dir, "alias", 0) == 0);
    CHECK(unlinkat(dir, "data", 0) == 0);
    CHECK(read_at(reader, 96, 'V'));
    CHECK(close(reader) == 0);
    int replacement = openat(dir, "alias", O_RDWR | O_CREAT | O_EXCL, 0600);
    CHECK(replacement >= 0);
    CHECK(pwrite(replacement, "B", 1, 96) == 1);
    CHECK(read_at(replacement, 96, 'B'));
    CHECK(close(replacement) == 0);
    CHECK(unlinkat(dir, "alias", 0) == 0);
    CHECK(close(dir) == 0 && rmdir(path) == 0);
    puts("POSIX-READS-PASS");
    return 0;
}
