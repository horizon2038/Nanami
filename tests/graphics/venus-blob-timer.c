/* Measure independent Linux timer wakeups while the render service lends
 * host-visible memory. Build with the Linux DRM UAPI headers and -pthread. */
#define _POSIX_C_SOURCE 200809L
#include <drm/drm.h>
#include <drm/virtgpu_drm.h>
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>

#define CHECK(x) do { if (!(x)) { \
    fprintf(stderr, "line %d: %s (errno %d)\n", __LINE__, #x, errno); _Exit(1); \
} } while (0)

enum { RUNS = 8, PAGE = 4096, CAPACITY = 65536 };
static int64_t wakes[CAPACITY];
static atomic_int running, done;

static int64_t now(void) {
    struct timespec t;
    CHECK(clock_gettime(CLOCK_MONOTONIC, &t) == 0);
    return (int64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

static void *poll_timer(void *output) {
    const struct timespec delay = { .tv_nsec = 750000 };
    unsigned count = 0;
    do {
        CHECK(count < CAPACITY);
        wakes[count++] = now();
        atomic_store(&running, 1);
        CHECK(clock_nanosleep(CLOCK_MONOTONIC, 0, &delay, NULL) == 0);
    } while (!atomic_load(&done));
    *(unsigned *)output = count;
    return NULL;
}

static int render_fd(void) {
    int fd = open("/dev/dri/renderD128", O_RDWR | O_CLOEXEC);
    CHECK(fd >= 0);
    struct drm_virtgpu_context_set_param params[] = {
        {VIRTGPU_CONTEXT_PARAM_CAPSET_ID, 4},
        {VIRTGPU_CONTEXT_PARAM_NUM_RINGS, 1},
    };
    struct drm_virtgpu_context_init init = {
        .num_params = 2, .ctx_set_params = (uintptr_t)params,
    };
    CHECK(ioctl(fd, DRM_IOCTL_VIRTGPU_CONTEXT_INIT, &init) == 0);
    return fd;
}

int main(void) {
    static const unsigned kib[] = {64, 256, 1024, 2048, 8192};
    enum { TRIALS = RUNS * sizeof(kib) / sizeof(kib[0]) };
    struct trial { int64_t start, created; size_t bytes; } trials[TRIALS];
    pthread_t watcher;
    int fd = render_fd();
    unsigned count;
    CHECK(pthread_create(&watcher, NULL, poll_timer, &count) == 0);
    while (!atomic_load(&running)) sched_yield();
    for (unsigned i = 0; i < TRIALS; i++) {
        size_t bytes = kib[i % (TRIALS / RUNS)] * 1024;
        struct drm_virtgpu_resource_create_blob blob = {
            .blob_mem = VIRTGPU_BLOB_MEM_HOST3D,
            .blob_flags = VIRTGPU_BLOB_FLAG_USE_MAPPABLE, .size = bytes,
        };
        int64_t start = now();
        CHECK(ioctl(fd, DRM_IOCTL_VIRTGPU_RESOURCE_CREATE_BLOB, &blob) == 0);
        trials[i] = (struct trial){start, now(), bytes};
        CHECK(blob.bo_handle != 0 && blob.res_handle != 0);
        struct drm_virtgpu_map map = {.handle = blob.bo_handle};
        CHECK(ioctl(fd, DRM_IOCTL_VIRTGPU_MAP, &map) == 0);
        volatile uint32_t *data = mmap(NULL, bytes, PROT_READ | PROT_WRITE, MAP_SHARED, fd, map.offset);
        CHECK(data != MAP_FAILED);
        for (size_t j = 0; j < bytes / PAGE; j++) data[j * PAGE / sizeof(*data)] = 1 + j + i * 4096;
        for (size_t j = 0; j < bytes / PAGE; j++) CHECK(data[j * PAGE / sizeof(*data)] == 1 + j + i * 4096);
        CHECK(munmap((void *)data, bytes) == 0);
        struct drm_gem_close drop = {.handle = blob.bo_handle};
        CHECK(ioctl(fd, DRM_IOCTL_GEM_CLOSE, &drop) == 0);
    }
    atomic_store(&done, 1);
    CHECK(pthread_join(watcher, NULL) == 0);
    CHECK(close(fd) == 0);
    puts("KiB create-ns wakeups longest-gap-ns");
    unsigned index = 0;
    for (unsigned i = 0; i < TRIALS; ++i) {
        int64_t last = trials[i].start, end = trials[i].created, gap = 0;
        CHECK(end >= last);
        while (index < count && wakes[index] <= last) index++;
        unsigned first = index;
        while (index < count && wakes[index] < end) {
            int64_t tick = wakes[index++];
            CHECK(tick >= last);
            if (tick - last > gap) gap = tick - last;
            last = tick;
        }
        if (end - last > gap) gap = end - last;
        printf("%zu %" PRId64 " %u %" PRId64 "\n", trials[i].bytes / 1024,
               end - trials[i].start, index - first, gap);
    }
    printf("BLOB-TIMER-PASS allocations=%u samples=%u\n", (unsigned)TRIALS, count);
    return 0;
}
