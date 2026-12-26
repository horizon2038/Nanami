/* Linux DRM syncobj ABI check. Run with a graphics-enabled Alter process. */
#define _POSIX_C_SOURCE 200809L
#include <drm/drm.h>
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/ioctl.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define CHECK(expr) do { if (!(expr)) { perror(#expr); exit(EXIT_FAILURE); } } while (0)

static int64_t now(void) {
    struct timespec t;
    CHECK(clock_gettime(CLOCK_MONOTONIC, &t) == 0);
    return (int64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

static void destroy(int fd, uint32_t handle) {
    struct drm_syncobj_destroy d = {.handle = handle};
    CHECK(ioctl(fd, DRM_IOCTL_SYNCOBJ_DESTROY, &d) == 0);
}

int main(void) {
    int fd = open("/dev/dri/card0", O_RDWR | O_CLOEXEC);
    CHECK(fd >= 0);
    struct drm_get_cap cap = {.capability = DRM_CAP_SYNCOBJ_TIMELINE};
    CHECK(ioctl(fd, DRM_IOCTL_GET_CAP, &cap) == 0 && cap.value == 1);
    struct drm_syncobj_create sync = {.flags = DRM_SYNCOBJ_CREATE_SIGNALED};
    CHECK(ioctl(fd, DRM_IOCTL_SYNCOBJ_CREATE, &sync) == 0);
    uint32_t handle = sync.handle;
    struct drm_syncobj_array array = {.handles = (uintptr_t)&handle, .count_handles = 1};
    struct drm_syncobj_wait wait = {
        .handles = array.handles, .count_handles = 1, .flags = DRM_SYNCOBJ_WAIT_FLAGS_WAIT_FOR_SUBMIT,
    };
    CHECK(ioctl(fd, DRM_IOCTL_SYNCOBJ_WAIT, &wait) == 0);
    CHECK(ioctl(fd, DRM_IOCTL_SYNCOBJ_RESET, &array) == 0);
    int64_t started = now();
    wait.timeout_nsec = started + 10000000;
    CHECK(ioctl(fd, DRM_IOCTL_SYNCOBJ_WAIT, &wait) == -1 && errno == ETIME);
    int64_t elapsed = now() - started;
    CHECK(elapsed >= 10000000);
    CHECK(ioctl(fd, DRM_IOCTL_SYNCOBJ_SIGNAL, &array) == 0);
    wait.timeout_nsec = 0;
    CHECK(ioctl(fd, DRM_IOCTL_SYNCOBJ_WAIT, &wait) == 0);
    CHECK(ioctl(fd, DRM_IOCTL_SYNCOBJ_RESET, &array) == 0);

    struct drm_syncobj_handle share = {.handle = handle};
    CHECK(ioctl(fd, DRM_IOCTL_SYNCOBJ_HANDLE_TO_FD, &share) == 0);
    int pipefd[2];
    CHECK(pipe(pipefd) == 0);
    pid_t child = fork();
    CHECK(child >= 0);
    if (!child) {
        close(fd);
        close(pipefd[1]);
        int receiver = open("/dev/dri/card0", O_RDWR | O_CLOEXEC);
        CHECK(receiver >= 0);
        CHECK(ioctl(receiver, DRM_IOCTL_SYNCOBJ_FD_TO_HANDLE, &share) == 0);
        close(share.fd);
        char start;
        CHECK(read(pipefd[0], &start, 1) == 1);
        close(pipefd[0]);
        struct timespec delay = {.tv_nsec = 20000000};
        CHECK(nanosleep(&delay, NULL) == 0);
        uint64_t point = 19;
        struct drm_syncobj_timeline_array signal = {
            .handles = (uintptr_t)&share.handle, .points = (uintptr_t)&point, .count_handles = 1,
        };
        CHECK(ioctl(receiver, DRM_IOCTL_SYNCOBJ_TIMELINE_SIGNAL, &signal) == 0);
        destroy(receiver, share.handle);
        close(receiver);
        _exit(0);
    }
    close(share.fd);
    close(pipefd[0]);
    uint64_t point = 18;
    struct drm_syncobj_timeline_wait timeline = {
        .handles = array.handles, .points = (uintptr_t)&point, .count_handles = 1,
        .timeout_nsec = now() + 3000000000, .flags = DRM_SYNCOBJ_WAIT_FLAGS_WAIT_FOR_SUBMIT,
        .first_signaled = UINT32_MAX,
    };
    CHECK(write(pipefd[1], "s", 1) == 1);
    close(pipefd[1]);
    CHECK(ioctl(fd, DRM_IOCTL_SYNCOBJ_TIMELINE_WAIT, &timeline) == 0 && timeline.first_signaled == 0);
    struct drm_syncobj_timeline_array query = {
        .handles = array.handles, .points = (uintptr_t)&point, .count_handles = 1,
    };
    CHECK(ioctl(fd, DRM_IOCTL_SYNCOBJ_QUERY, &query) == 0 && point == 19);
    int status;
    CHECK(waitpid(child, &status, 0) == child && WIFEXITED(status) && !WEXITSTATUS(status));
    destroy(fd, handle);
    close(fd);
    printf("PASS binary timeout-ns=%lld and child timeline point=%llu\n",
           (long long)elapsed, (unsigned long long)point);
    return 0;
}
