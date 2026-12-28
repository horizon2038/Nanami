/* Peers may fault on the same absent page. Every store must survive the
 * other fault replies, including when a pipe read first populates the page. */
#define _GNU_SOURCE
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <unistd.h>

enum { PAGE = 4096, BYTES = 2 << 20, WORKERS = 4, ROUNDS = 96 };
static pthread_barrier_t barrier;
static volatile unsigned char *area;
static int pipefd[2];

static void meet(void) {
    int rc = pthread_barrier_wait(&barrier);
    if (rc && rc != PTHREAD_BARRIER_SERIAL_THREAD) _exit(10);
}

static unsigned char marker(int round, int side, int id) {
    return 1 + ((round * 2 + side) * WORKERS + id) % 255;
}

static void *touch(void *arg) {
    int id = (int)(intptr_t)arg;
    for (int round = 0; round < ROUNDS; ++round) {
        for (int side = 0; side < 2; ++side) {
            // Preload the pipe before the rendezvous so the reader competes
            // with ordinary stores. No two workers access the same byte.
            unsigned char value = marker(round, side, id);
            int copy = round % 3 == 2 && id == 0;
            if (copy && write(pipefd[1], &value, 1) != 1) _exit(11);
            meet();
            volatile unsigned char *slot = area + side * (BYTES - PAGE) + id * 64;
            if (copy) {
                if (read(pipefd[0], (void *)slot, 1) != 1) _exit(12);
            } else {
                if (round % 3 == 1 && *slot != 0) _exit(13);
                *slot = value;
            }
            meet();
        }
    }
    return NULL;
}

int main(void) {
    pthread_t threads[WORKERS];
    if (pipe(pipefd) || pthread_barrier_init(&barrier, NULL, WORKERS + 1)) return 1;
    for (int i = 0; i < WORKERS; ++i)
        if (pthread_create(&threads[i], NULL, touch, (void *)(intptr_t)i)) return 2;
    for (int round = 0; round < ROUNDS; ++round) {
        area = mmap(NULL, BYTES, PROT_READ | PROT_WRITE,
                    MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
        if (area == MAP_FAILED) return 3;
        for (int side = 0; side < 2; ++side) {
            meet();
            meet();
        }
        // Defer checking the low page until the high page is present too.
        for (int side = 0; side < 2; ++side) {
            for (int i = 0; i < PAGE; ++i) {
                unsigned char expected = i % 64 == 0 && i / 64 < WORKERS
                    ? marker(round, side, i / 64) : 0;
                unsigned char actual = area[side * (BYTES - PAGE) + i];
                if (actual != expected) {
                    fprintf(stderr, "round=%d side=%d byte=%d got=%u expected=%u\n",
                            round, side, i, (unsigned)actual, (unsigned)expected);
                    return 4;
                }
            }
        }
        if (munmap((void *)area, BYTES)) return 5;
    }
    for (int i = 0; i < WORKERS; ++i)
        if (pthread_join(threads[i], NULL)) return 6;
    if (pthread_barrier_destroy(&barrier) || close(pipefd[0]) || close(pipefd[1])) return 7;
    puts("ANONYMOUS-PEERS-PASS");
    return 0;
}
