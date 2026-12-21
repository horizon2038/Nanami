/* Linux x86-64. Exercise one-page anonymous mappings across cold and hot
 * bursts. Pass "adaptive" only for the Alter/Linux placement checks. */
#define _GNU_SOURCE
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <unistd.h>

enum { PAGE = 4096, RW = PROT_READ | PROT_WRITE, PRIVATE = MAP_ANONYMOUS | MAP_PRIVATE };
static int adaptive;

#define CHECK(expr) do { if (!(expr)) { \
    fprintf(stderr, "single page failure at %d: %s\n", __LINE__, #expr); exit(1); \
} } while (0)

static unsigned char *page(int flags) {
    unsigned char *p = mmap(NULL, PAGE, RW, PRIVATE | flags, -1, 0);
    CHECK(p != MAP_FAILED);
    return p;
}

static int resident(void *p) {
    unsigned char result = 0;
    CHECK(mincore(p, PAGE, &result) == 0);
    return result & 1;
}

/* Allow any existing burst to expire before testing an untouched source. */
static unsigned char *cold(void) {
    for (int i = 0; i < 40; i++) CHECK(munmap(page(0), PAGE) == 0);
    unsigned char *p = page(0);
    if (adaptive) CHECK(!resident(p));
    return p;
}

static void bursts(void) {
    for (int write_first = 0; write_first < 2; write_first++) {
        int populated = 0;
        unsigned char *p = cold();
        for (int i = 0; i < 128; i++) {
            if (i) p = page(0);
            populated += resident(p);
            if (write_first) p[PAGE - 1] = 0x57;
            CHECK(((volatile unsigned char *)p)[0] == 0);
            CHECK(p[PAGE - 1] == (write_first ? 0x57 : 0));
            CHECK(resident(p));
            CHECK(munmap(p, PAGE) == 0);
        }
        printf("single-page %s populated=%d/128\n", write_first ? "write" : "read", populated);
        if (adaptive) CHECK(populated > 96 && populated < 128);
        p = page(MAP_NORESERVE);
        if (adaptive) CHECK(!resident(p));
        CHECK(munmap(p, PAGE) == 0);
        p = page(MAP_POPULATE);
        CHECK(resident(p));
        CHECK(munmap(p, PAGE) == 0);
    }
}

static void copies(void) {
    int fds[2];
    CHECK(pipe(fds) == 0);
    unsigned char *p = cold();
    unsigned char ch = 1;
    CHECK(write(fds[1], p + PAGE - 1, 1) == 1);
    CHECK(read(fds[0], &ch, 1) == 1 && ch == 0);
    CHECK(munmap(p, PAGE) == 0);
    p = cold();
    CHECK(write(fds[1], "a", 1) == 1);
    CHECK(read(fds[0], p + 1, 1) == 1);
    CHECK(p[0] == 0 && p[1] == 'a' && p[PAGE - 1] == 0);
    CHECK(munmap(p, PAGE) == 0);
    CHECK(close(fds[0]) == 0 && close(fds[1]) == 0);
}

static void inherit(void) {
    unsigned char *p = cold();
    pid_t pid = fork();
    CHECK(pid >= 0);
    if (!pid) {
        volatile unsigned char *child = p;
        child[1] = 0x5a;
        _exit(child[0] || child[1] != 0x5a);
    }
    int status;
    CHECK(waitpid(pid, &status, 0) == pid && WIFEXITED(status) && !WEXITSTATUS(status));
    CHECK(p[1] == 0);
    CHECK(mprotect(p, PAGE, PROT_NONE) == 0);
    CHECK(mprotect(p, PAGE, RW) == 0);
    p[0] = 1;
    CHECK(mmap(p, PAGE, RW, PRIVATE | MAP_FIXED, -1, 0) == p);
    CHECK(p[0] == 0);
    CHECK(munmap(p, PAGE) == 0);
}

static void move_page(void) {
    unsigned char *target = page(0);
    target[0] = 1;
    unsigned char *p = cold();
    CHECK(mremap(p, PAGE, PAGE, MREMAP_MAYMOVE | MREMAP_FIXED, target) == target);
    CHECK(target[0] == 0 && target[PAGE - 1] == 0);
    CHECK(munmap(target, PAGE) == 0);
}

int main(int argc, char **argv) {
    adaptive = argc == 2 && !strcmp(argv[1], "adaptive");
    CHECK(adaptive || argc == 1);
    bursts();
    copies();
    inherit();
    move_page();
    puts("SINGLE-PAGE-PASS");
    return 0;
}
