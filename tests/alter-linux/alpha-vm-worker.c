/* x86-64 Linux and Alter/Linux. A private reservation survives a run of
 * identity calls that hands the fault route to the stackless UtD receiver.
 * Cross both an ownership handoff and a page-table boundary. */
#define _GNU_SOURCE
#include <stdint.h>
#include <stdio.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(test) do { if (!(test)) { \
    fprintf(stderr, "vm-worker: failed at %d: %s\n", __LINE__, #test); return 1; \
} } while (0)

enum { PAGE = 4096, RW = PROT_READ | PROT_WRITE, FLAGS = MAP_PRIVATE | MAP_ANONYMOUS };

int main(void) {
    long pid = syscall(SYS_getpid);
    for (int trial = 0; trial < 24; ++trial) {
        void *p = mmap(NULL, PAGE, RW, FLAGS, -1, 0);
        CHECK(p != MAP_FAILED);
        volatile uint8_t *data = p;
        for (int i = 0; i < 32; ++i) CHECK(syscall(SYS_getpid) == pid);
        if (trial & 1) CHECK(data[0] == 0);
        data[17] = 0x55;
        CHECK(data[0] == 0 && data[17] == 0x55 && data[PAGE-1] == 0);
        CHECK(mprotect(p, PAGE, PROT_READ) == 0);
        CHECK(data[17] == 0x55 && mprotect(p, PAGE, RW) == 0);
        data[PAGE-1] = 0xab;
        pid_t child = fork();
        CHECK(child >= 0);
        if (child == 0) {
            if (data[17] != 0x55 || data[PAGE-1] != 0xab) _exit(2);
            data[17] = 8;
            _exit(data[17] == 8 ? 0 : 3);
        }
        int status;
        CHECK(waitpid(child, &status, 0) == child && status == 0);
        CHECK(data[17] == 0x55 && munmap(p, PAGE) == 0);
    }
    enum { N = 531 };
    void *p = mmap(NULL, N * PAGE, RW, FLAGS | MAP_NORESERVE, -1, 0);
    CHECK(p != MAP_FAILED);
    volatile uint8_t *data = p;
    for (int i = 0; i < N; ++i) {
        CHECK(data[i*PAGE] == 0);
        data[i*PAGE] = (uint8_t)(1+i);
    }
    CHECK(munmap((char *)p + 7*PAGE, 3*PAGE) == 0);
    void *hole = (char *)p + 7*PAGE;
    CHECK(mmap(hole, 3*PAGE, RW, FLAGS | MAP_FIXED, -1, 0) == hole);
    for (int i = 0; i < N; ++i)
        CHECK(data[i*PAGE] == (i >= 7 && i < 10 ? 0 : (uint8_t)(1+i)));
    CHECK(munmap(p, N * PAGE) == 0);
    puts("ALPHA-VM-WORKER-PASS");
    return 0;
}
