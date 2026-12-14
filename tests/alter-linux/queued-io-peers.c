/* Exercise regular-file copyout into COW pages while a sibling changes
 * unrelated VMAs. Run with queued I/O and vectors enabled in Alter. */
#define _GNU_SOURCE
#include <pthread.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/uio.h>
#include <sys/wait.h>
#include <unistd.h>

enum { PAGE = 4096, ROUNDS = 64 };
static atomic_uint edits;
static atomic_int done;
static unsigned char pattern[PAGE];

static void *edit_ranges(void *unused) {
    (void)unused;
    while (!atomic_load(&done)) {
        void *p = mmap(NULL, PAGE, PROT_READ | PROT_WRITE,
                       MAP_ANONYMOUS | MAP_PRIVATE, -1, 0);
        if (p == MAP_FAILED || mprotect(p, PAGE, PROT_READ) || munmap(p, PAGE))
            _exit(10);
        atomic_fetch_add(&edits, 1);
    }
    return NULL;
}

static int verify_reads(int fd, unsigned char *pages) {
    pthread_t thread;
    if (pthread_create(&thread, NULL, edit_ranges, NULL)) return 11;
    for (int i = 0; i < 1000 && atomic_load(&edits) == 0; ++i) usleep(1000);
    unsigned int before = atomic_load(&edits);
    if (!before) return 16;
    for (unsigned i = 0; i < ROUNDS; ++i) {
        unsigned char *p = pages + i * PAGE;
        struct iovec v[] = {{p, 37}, {p + 37, PAGE - 37}};
        if (lseek(fd, 0, SEEK_SET) != 0) return 12;
        ssize_t n = i % 3 == 0 ? pread(fd, p, PAGE, 0)
                  : i % 3 == 1 ? read(fd, p, PAGE) : readv(fd, v, 2);
        if (n != PAGE || memcmp(p, pattern, PAGE)) return 13;
        if (lseek(fd, 0, SEEK_CUR) != (i % 3 == 0 ? 0 : PAGE)) return 14;
    }
    atomic_store(&done, 1);
    if (pthread_join(thread, NULL) || atomic_load(&edits) == before) return 15;
    return 0;
}

int main(void) {
    char name[] = "nanami-peer-XXXXXX";
    int fd = mkstemp(name);
    if (fd < 0 || unlink(name)) return 1;
    for (size_t i = 0; i < PAGE; ++i) pattern[i] = (unsigned char)(i * 37 + 11);
    if (write(fd, pattern, PAGE) != PAGE) return 2;
    unsigned char *pages = mmap(NULL, ROUNDS * PAGE, PROT_READ | PROT_WRITE,
                                MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (pages == MAP_FAILED) return 3;
    memset(pages, 0xa5, ROUNDS * PAGE);
    pid_t child = fork();
    if (child < 0) return 4;
    if (!child) _exit(verify_reads(fd, pages));
    int status = 0;
    if (waitpid(child, &status, 0) != child || !WIFEXITED(status)) return 5;
    if (WEXITSTATUS(status)) return WEXITSTATUS(status);
    for (size_t i = 0; i < ROUNDS * PAGE; ++i)
        if (pages[i] != 0xa5) return 6;
    if (munmap(pages, ROUNDS * PAGE) || close(fd)) return 7;
    puts("QUEUED-IO-PEERS-PASS");
    return 0;
}
