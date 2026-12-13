/* Exercise cached and uncached positioned reads on a private ext2 snapshot.
 * Arguments select the input file, scratch directory and new report file.
 * See tests/native-performance/writeback.md for the input pattern. */
#define _GNU_SOURCE
#include <fcntl.h>
#include <stdint.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>

enum { PAGE = 4096, COLD = 128 * PAGE };
static unsigned char expected[2 * PAGE];

static int check(int fd, off_t offset, size_t length, const unsigned char *want, size_t n) {
    unsigned char data[PAGE + 1];
    memset(data, 0xca, sizeof(data));
    return pread(fd, data, length, offset) == (ssize_t)n &&
           !memcmp(data, want, n) && data[n] == 0xca;
}

int main(int argc, char **argv) {
    if (argc > 4) return 1;
    int src = open(argc > 1 ? argv[1] : "/usr/share/nanami-bulk-pattern", O_RDONLY);
    if (src < 0 || chdir(argc > 2 ? argv[2] : "/tmp")) return 2;
    for (unsigned i = 0; i < sizeof(expected); ++i) {
        unsigned pos = COLD + i;
        expected[i] = (uint8_t)(pos + (pos >> 8) + (pos >> 12) * 17);
    }
    /* On a cold mount the second pread can start with a cached prefix.
     * Its repeat must return exactly the same bytes. */
    if (!check(src, COLD, PAGE, expected, PAGE) ||
        !check(src, COLD + PAGE - 7, PAGE, expected + PAGE - 7, PAGE) ||
        !check(src, COLD + PAGE - 7, PAGE, expected + PAGE - 7, PAGE) ||
        lseek(src, 0, SEEK_CUR) != 0) return 3;

    int writer = open("pread-original", O_RDWR | O_CREAT | O_EXCL, 0600);
    if (writer < 0 || pwrite(writer, expected, sizeof(expected), 0) != sizeof(expected)) return 4;
    int reader = open("pread-original", O_RDONLY);
    int alias = dup(reader);
    unsigned char byte;
    if (alias < 0 || read(alias, &byte, 1) != 1 || byte != expected[0] ||
        !check(reader, 0, PAGE, expected, PAGE)) return 5;
    pid_t child = fork();
    if (child < 0) return 6;
    if (!child) {
        if (!check(reader, PAGE, PAGE, expected + PAGE, PAGE) ||
            pwrite(writer, "abcd", 4, PAGE - 2) != 4 ||
            ftruncate(writer, PAGE + 1) || lseek(alias, 0, SEEK_CUR) != 1) _exit(7);
        _exit(0);
    }
    int status;
    if (waitpid(child, &status, 0) != child || !WIFEXITED(status) || WEXITSTATUS(status)) return 8;
    unsigned char original[3];
    memcpy(original, expected + PAGE - 2, 3);
    memcpy(expected + PAGE - 2, "abc", 3);
    if (!check(alias, PAGE - 2, 32, expected + PAGE - 2, 3) ||
        !check(reader, PAGE + 1, 32, expected, 0) || lseek(reader, 0, SEEK_CUR) != 1) return 9;

    if (unlink("pread-original") || dup2(src, reader) != reader ||
        !check(alias, 0, PAGE, expected, PAGE) || lseek(alias, 0, SEEK_CUR) != 1) return 10;
    memcpy(expected + PAGE - 2, original, 3);
    /* The reused descriptor must keep the source file's contents. */
    if (!check(reader, COLD, PAGE, expected, PAGE) ||
        read(alias, &byte, 1) != 1 || byte != expected[1] ||
        lseek(src, 0, SEEK_CUR) != 0 || lseek(writer, 0, SEEK_CUR) != 0) return 11;
    if (close(alias) || close(reader) || close(src) || close(writer)) return 12;
    static const char marker[] = "GRANTED-PREAD-PASS\n";
    int out = open(argc > 3 ? argv[3] : "nanami-mmap-result", O_WRONLY | O_CREAT | O_EXCL, 0600);
    return out < 0 || write(out, marker, sizeof(marker) - 1) != sizeof(marker) - 1 ||
           fsync(out) || close(out);
}
