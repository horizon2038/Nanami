/* Linux DRM syncobj ABI check. Run with a graphics-enabled Alter process. */
#define _POSIX_C_SOURCE 200809L
#include <drm/drm.h>
#include <drm/virtgpu_drm.h>
#include <poll.h>
#include <linux/sync_file.h>
#include <linux/dma-buf.h>
#include <sys/socket.h>
#include <sys/eventfd.h>
#include <sys/epoll.h>
#include <string.h>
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

// Submit a real Venus control fence, without a Vulkan workload. Import
// the returned sync_file and check that a snapshot survives reset.
static void send_merged_fence(int fence) {
    int pair[2];
    CHECK(socketpair(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0, pair) == 0);
    union {
        struct cmsghdr alignment;
        unsigned char data[CMSG_SPACE(sizeof(int))];
    } control = {0};
    char byte = 'F';
    struct iovec iov = {&byte, 1};
    struct msghdr msg = {
        .msg_iov = &iov, .msg_iovlen = 1, .msg_control = control.data,
        .msg_controllen = sizeof(control.data),
    };
    pid_t pid = fork();
    CHECK(pid >= 0);
    if (!pid) {
        CHECK(close(pair[0]) == 0 && close(fence) == 0);
        byte = 0;
        CHECK(recvmsg(pair[1], &msg, MSG_CMSG_CLOEXEC) == 1 && byte == 'F');
        struct cmsghdr *cmsg = CMSG_FIRSTHDR(&msg);
        CHECK(cmsg && !(msg.msg_flags & MSG_CTRUNC) && cmsg->cmsg_level == SOL_SOCKET);
        CHECK(cmsg->cmsg_type == SCM_RIGHTS && cmsg->cmsg_len == CMSG_LEN(sizeof(int)));
        int received;
        memcpy(&received, CMSG_DATA(cmsg), sizeof(received));
        CHECK(fcntl(received, F_GETFD) == FD_CLOEXEC);
        struct pollfd poller = {.fd = received, .events = POLLIN};
        CHECK(poll(&poller, 1, 3000) == 1 && poller.revents == POLLIN);
        struct sync_file_info info = {0};
        CHECK(ioctl(received, SYNC_IOC_FILE_INFO, &info) == 0);
        CHECK(!strcmp(info.name, "two controls") && info.status == 1);
        CHECK(info.num_fences > 0 && info.num_fences <= 2);
        struct sync_fence_info detail[2] = {0};
        info.sync_fence_info = (uintptr_t)detail;
        CHECK(ioctl(received, SYNC_IOC_FILE_INFO, &info) == 0);
        for (uint32_t i = 0; i < info.num_fences; i++) {
            CHECK(detail[i].status == 1 && detail[i].timestamp_ns > 0);
            CHECK(detail[i].obj_name[0] && detail[i].driver_name[0]);
        }
        CHECK(close(received) == 0 && close(pair[1]) == 0);
        _exit(0);
    }
    CHECK(close(pair[1]) == 0);
    struct cmsghdr *cmsg = CMSG_FIRSTHDR(&msg);
    cmsg->cmsg_level = SOL_SOCKET;
    cmsg->cmsg_type = SCM_RIGHTS;
    cmsg->cmsg_len = CMSG_LEN(sizeof(int));
    memcpy(CMSG_DATA(cmsg), &fence, sizeof(fence));
    CHECK(sendmsg(pair[0], &msg, 0) == 1);
    CHECK(close(fence) == 0 && close(pair[0]) == 0);
    int status;
    CHECK(waitpid(pid, &status, 0) == pid && WIFEXITED(status) && WEXITSTATUS(status) == 0);
    puts("PASS merged sync_file transferred over SCM_RIGHTS");
}

static int arm_event(int fd, uint32_t handle, uint64_t target, uint32_t flags) {
    int counter = eventfd(0, EFD_NONBLOCK | EFD_CLOEXEC);
    CHECK(counter >= 0);
    struct drm_syncobj_eventfd arm = {
        .handle = handle, .flags = flags, .point = target, .fd = counter,
    };
    CHECK(ioctl(fd, DRM_IOCTL_SYNCOBJ_EVENTFD, &arm) == 0);
    return counter;
}

static void consume_event(int counter) {
    struct pollfd poller = {.fd = counter, .events = POLLIN};
    CHECK(poll(&poller, 1, 3000) == 1 && poller.revents == POLLIN);
    uint64_t value;
    CHECK(eventfd_read(counter, &value) == 0 && value == 1);
    CHECK(eventfd_read(counter, &value) == -1 && errno == EAGAIN);
    CHECK(close(counter) == 0);
}

static void timeline_fences(int fd) {
    struct drm_syncobj_create src = {0}, dst = {0};
    CHECK(ioctl(fd, DRM_IOCTL_SYNCOBJ_CREATE, &src) == 0);
    CHECK(ioctl(fd, DRM_IOCTL_SYNCOBJ_CREATE, &dst) == 0);
    const uint64_t high = (UINT64_C(1) << 40) + 17;
    int available = arm_event(fd, src.handle, high - 1, DRM_SYNCOBJ_WAIT_FLAGS_WAIT_AVAILABLE);
    int complete = arm_event(fd, src.handle, high, 0);
    struct drm_virtgpu_execbuffer_syncobj output = {.handle = src.handle, .point = 5};
    struct drm_virtgpu_execbuffer submit = {
        .flags = VIRTGPU_EXECBUF_RING_IDX, .syncobj_stride = sizeof(output),
        .num_out_syncobjs = 1, .out_syncobjs = (uintptr_t)&output,
    };
    CHECK(ioctl(fd, DRM_IOCTL_VIRTGPU_EXECBUFFER, &submit) == 0);
    struct drm_virtgpu_execbuffer_syncobj input = {.handle = src.handle, .point = 4};
    uint64_t value;
    CHECK(eventfd_read(available, &value) == -1 && errno == EAGAIN);
    output.point = high;
    submit.num_in_syncobjs = 1;
    submit.in_syncobjs = (uintptr_t)&input;
    CHECK(ioctl(fd, DRM_IOCTL_VIRTGPU_EXECBUFFER, &submit) == 0);
    uint64_t point = 0;
    struct drm_syncobj_timeline_array query = {
        .handles = (uintptr_t)&src.handle, .points = (uintptr_t)&point, .count_handles = 1,
        .flags = DRM_SYNCOBJ_QUERY_FLAGS_LAST_SUBMITTED,
    };
    CHECK(ioctl(fd, DRM_IOCTL_SYNCOBJ_QUERY, &query) == 0 && point == high);
    struct drm_syncobj_transfer transfer = {
        .src_handle = src.handle, .dst_handle = dst.handle,
        .src_point = high - 1, .dst_point = 11,
    };
    CHECK(ioctl(fd, DRM_IOCTL_SYNCOBJ_TRANSFER, &transfer) == 0);
    struct drm_syncobj_handle snapshot = {
        .handle = src.handle, .point = high,
        .flags = DRM_SYNCOBJ_HANDLE_TO_FD_FLAGS_EXPORT_SYNC_FILE |
                 DRM_SYNCOBJ_HANDLE_TO_FD_FLAGS_TIMELINE,
    };
    CHECK(ioctl(fd, DRM_IOCTL_SYNCOBJ_HANDLE_TO_FD, &snapshot) == 0);
    consume_event(available);
    destroy(fd, src.handle);
    consume_event(complete);
    struct drm_syncobj_handle import = {
        .handle = dst.handle, .fd = snapshot.fd, .point = 23,
        .flags = DRM_SYNCOBJ_FD_TO_HANDLE_FLAGS_IMPORT_SYNC_FILE |
                 DRM_SYNCOBJ_FD_TO_HANDLE_FLAGS_TIMELINE,
    };
    CHECK(ioctl(fd, DRM_IOCTL_SYNCOBJ_FD_TO_HANDLE, &import) == 0);
    CHECK(close(snapshot.fd) == 0);
    point = 22;
    struct drm_syncobj_timeline_wait wait = {
        .handles = (uintptr_t)&dst.handle, .points = (uintptr_t)&point,
        .count_handles = 1, .timeout_nsec = now() + 3000000000,
    };
    CHECK(ioctl(fd, DRM_IOCTL_SYNCOBJ_TIMELINE_WAIT, &wait) == 0);
    query.handles = wait.handles;
    query.flags = 0;
    CHECK(ioctl(fd, DRM_IOCTL_SYNCOBJ_QUERY, &query) == 0 && point == 23);
    destroy(fd, dst.handle);
    puts("PASS VirtGPU 64-bit timeline, transfer and sync_file points");
}

// Use a real host-visible Venus blob. A BO list alone requests a
// renderer completion even without an explicit output sync_file.
static void shared_blob_fences(int fd, int dependency) {
    struct drm_virtgpu_resource_create_blob blob = {
        .blob_mem = VIRTGPU_BLOB_MEM_HOST3D,
        .blob_flags = VIRTGPU_BLOB_FLAG_USE_MAPPABLE,
        .size = 4096,
    };
    CHECK(ioctl(fd, DRM_IOCTL_VIRTGPU_RESOURCE_CREATE_BLOB, &blob) == 0);
    struct drm_prime_handle prime = {.handle = blob.bo_handle, .flags = DRM_CLOEXEC | DRM_RDWR};
    CHECK(ioctl(fd, DRM_IOCTL_PRIME_HANDLE_TO_FD, &prime) == 0);
    int writer = prime.fd;
    prime.flags = DRM_CLOEXEC;
    CHECK(ioctl(fd, DRM_IOCTL_PRIME_HANDLE_TO_FD, &prime) == 0);
    int reader = prime.fd;
    struct dma_buf_import_sync_file input = {.flags = DMA_BUF_SYNC_READ, .fd = dependency};
    CHECK(ioctl(reader, DMA_BUF_IOCTL_IMPORT_SYNC_FILE, &input) == 0);
    input.flags = DMA_BUF_SYNC_WRITE;
    CHECK(ioctl(writer, DMA_BUF_IOCTL_IMPORT_SYNC_FILE, &input) == 0);
    struct dma_buf_export_sync_file output = {.flags = DMA_BUF_SYNC_RW, .fd = -1};
    CHECK(ioctl(writer, DMA_BUF_IOCTL_EXPORT_SYNC_FILE, &output) == 0);
    CHECK(fcntl(output.fd, F_GETFD) == FD_CLOEXEC);
    CHECK(close(writer) == 0);
    struct drm_virtgpu_execbuffer submit = {
        .flags = VIRTGPU_EXECBUF_RING_IDX | VIRTGPU_EXECBUF_FENCE_FD_IN,
        .num_bo_handles = 1, .bo_handles = (uintptr_t)&blob.bo_handle,
        .fence_fd = output.fd,
    };
    CHECK(ioctl(fd, DRM_IOCTL_VIRTGPU_EXECBUFFER, &submit) == 0);
    CHECK(close(output.fd) == 0);
    output.flags = DMA_BUF_SYNC_READ;
    CHECK(ioctl(reader, DMA_BUF_IOCTL_EXPORT_SYNC_FILE, &output) == 0);
    struct drm_gem_close close_bo = {.handle = blob.bo_handle};
    CHECK(ioctl(fd, DRM_IOCTL_GEM_CLOSE, &close_bo) == 0);
    struct pollfd ready = {.fd = reader, .events = POLLIN | POLLOUT};
    CHECK(poll(&ready, 1, 3000) == 1 && ready.revents == (POLLIN | POLLOUT));
    CHECK(close(reader) == 0);
    ready = (struct pollfd){.fd = output.fd, .events = POLLIN};
    CHECK(poll(&ready, 1, 3000) == 1 && ready.revents == POLLIN);
    CHECK(close(output.fd) == 0);
    puts("PASS PRIME DMA-BUF explicit and BO-list fences");
}

static void render_fence(void) {
    int fd = open("/dev/dri/renderD128", O_RDWR | O_CLOEXEC);
    CHECK(fd >= 0);
    struct drm_virtgpu_context_set_param params[] = {
        {VIRTGPU_CONTEXT_PARAM_CAPSET_ID, 4}, // VIRTIO_GPU_CAPSET_VENUS
        {VIRTGPU_CONTEXT_PARAM_NUM_RINGS, 1},
    };
    struct drm_virtgpu_context_init context = {
        .num_params = 2, .ctx_set_params = (uintptr_t)params,
    };
    CHECK(ioctl(fd, DRM_IOCTL_VIRTGPU_CONTEXT_INIT, &context) == 0);
    struct drm_syncobj_create sync = {0};
    CHECK(ioctl(fd, DRM_IOCTL_SYNCOBJ_CREATE, &sync) == 0);
    struct drm_virtgpu_execbuffer submit = {
        .flags = VIRTGPU_EXECBUF_FENCE_FD_OUT | VIRTGPU_EXECBUF_RING_IDX, .fence_fd = -1,
    };
    CHECK(ioctl(fd, DRM_IOCTL_VIRTGPU_EXECBUFFER, &submit) == 0 && submit.fence_fd >= 0);
    struct drm_syncobj_handle exchange = {
        .handle = sync.handle, .flags = DRM_SYNCOBJ_FD_TO_HANDLE_FLAGS_IMPORT_SYNC_FILE,
        .fd = submit.fence_fd,
    };
    CHECK(ioctl(fd, DRM_IOCTL_SYNCOBJ_FD_TO_HANDLE, &exchange) == 0);
    // Chain a second control fence through both input mechanisms.
    // Require an output syncobj and a new fd for the same completion.
    struct drm_syncobj_create next = {0};
    CHECK(ioctl(fd, DRM_IOCTL_SYNCOBJ_CREATE, &next) == 0);
    struct drm_virtgpu_execbuffer_syncobj input = {
        .handle = sync.handle, .flags = VIRTGPU_EXECBUF_SYNCOBJ_RESET,
    };
    struct drm_virtgpu_execbuffer_syncobj output = {.handle = next.handle};
    int first = submit.fence_fd;
    submit.flags |= VIRTGPU_EXECBUF_FENCE_FD_IN;
    submit.syncobj_stride = sizeof(input);
    submit.num_in_syncobjs = submit.num_out_syncobjs = 1;
    submit.in_syncobjs = (uintptr_t)&input;
    submit.out_syncobjs = (uintptr_t)&output;
    CHECK(ioctl(fd, DRM_IOCTL_VIRTGPU_EXECBUFFER, &submit) == 0);
    CHECK(submit.fence_fd >= 0 && submit.fence_fd != first);
    struct sync_merge_data merge = {.name = "two controls", .fd2 = submit.fence_fd, .fence = -1};
    CHECK(ioctl(first, SYNC_IOC_MERGE, &merge) == 0);
    CHECK(merge.fence >= 0 && merge.fence != first && merge.fence != submit.fence_fd);
    CHECK(fcntl(merge.fence, F_GETFD) == FD_CLOEXEC);
    shared_blob_fences(fd, merge.fence);
    CHECK(close(first) == 0);
    exchange.flags = DRM_SYNCOBJ_HANDLE_TO_FD_FLAGS_EXPORT_SYNC_FILE;
    CHECK(ioctl(fd, DRM_IOCTL_SYNCOBJ_HANDLE_TO_FD, &exchange) == -1 && errno == EINVAL);
    destroy(fd, sync.handle);
    sync = next;
    exchange.handle = sync.handle;
    CHECK(ioctl(fd, DRM_IOCTL_SYNCOBJ_HANDLE_TO_FD, &exchange) == 0);
    CHECK(fcntl(exchange.fd, F_GETFD) == FD_CLOEXEC);
    struct drm_syncobj_wait wait = {
        .handles = (uintptr_t)&sync.handle, .count_handles = 1, .timeout_nsec = now() + 3000000000,
    };
    CHECK(ioctl(fd, DRM_IOCTL_SYNCOBJ_WAIT, &wait) == 0);
    struct pollfd completed = {.fd = submit.fence_fd, .events = POLLIN};
    CHECK(poll(&completed, 1, 0) == 1 && completed.revents == POLLIN);
    CHECK(close(submit.fence_fd) == 0);
    struct drm_syncobj_array array = {.handles = wait.handles, .count_handles = 1};
    CHECK(ioctl(fd, DRM_IOCTL_SYNCOBJ_RESET, &array) == 0);
    destroy(fd, sync.handle);
    struct pollfd poller = {.fd = exchange.fd, .events = POLLIN};
    CHECK(poll(&poller, 1, 0) == 1 && poller.revents == POLLIN);
    CHECK(close(exchange.fd) == 0);
    send_merged_fence(merge.fence);
    timeline_fences(fd);
    CHECK(close(fd) == 0);
    puts("PASS VirtGPU sync_file import, completion and snapshot");
}

int main(int argc, char **argv) {
    if (argc == 2 && !strcmp(argv[1], "venus")) {
        render_fence();
        return 0;
    }
    CHECK(argc == 1);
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
    struct drm_syncobj_handle snapshot = {
        .handle = handle, .flags = DRM_SYNCOBJ_HANDLE_TO_FD_FLAGS_EXPORT_SYNC_FILE,
    };
    CHECK(ioctl(fd, DRM_IOCTL_SYNCOBJ_HANDLE_TO_FD, &snapshot) == 0);
    CHECK(ioctl(fd, DRM_IOCTL_SYNCOBJ_RESET, &array) == 0);
    struct pollfd poller = {.fd = snapshot.fd, .events = POLLIN};
    CHECK(poll(&poller, 1, 0) == 1 && poller.revents == POLLIN);
    CHECK(close(snapshot.fd) == 0);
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
    int counter = arm_event(fd, handle, point, 0);
    int ep = epoll_create1(EPOLL_CLOEXEC);
    CHECK(ep >= 0);
    struct epoll_event event = {.events = EPOLLIN | EPOLLET, .data.u64 = point};
    CHECK(epoll_ctl(ep, EPOLL_CTL_ADD, counter, &event) == 0);
    CHECK(epoll_wait(ep, &event, 1, 0) == 0);
    CHECK(write(pipefd[1], "s", 1) == 1);
    close(pipefd[1]);
    CHECK(epoll_wait(ep, &event, 1, 3000) == 1 && event.data.u64 == point && (event.events & EPOLLIN));
    consume_event(counter);
    CHECK(epoll_wait(ep, &event, 1, 0) == 0);
    CHECK(close(ep) == 0);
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
