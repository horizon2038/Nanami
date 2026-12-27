// Submit a real buffer write behind a host-controlled dependency.
// The consumer must see the exported fence pending before the producer
// can release the queue. No sleeps or assumptions about renderer speed.
#include <poll.h>
#include <pthread.h>

struct shared_fences {
    VkSemaphore gate;
    VkEvent event;
    VkCommandPool pool;
    VkCommandBuffer wait_event;
    VkFence signal, wait;
    PFN_vkGetFenceFdKHR get;
    PFN_vkImportFenceFdKHR import;
};

static struct shared_fences open_fences(VkPhysicalDevice gpu) {
    const VkExternalFenceHandleTypeFlagBits type = VK_EXTERNAL_FENCE_HANDLE_TYPE_SYNC_FD_BIT;
    VkExternalFenceProperties caps = {.sType = VK_STRUCTURE_TYPE_EXTERNAL_FENCE_PROPERTIES};
    vkGetPhysicalDeviceExternalFenceProperties(gpu, &(VkPhysicalDeviceExternalFenceInfo){
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_EXTERNAL_FENCE_INFO, .handleType = type,
    }, &caps);
    const uint32_t required = VK_EXTERNAL_FENCE_FEATURE_IMPORTABLE_BIT |
                              VK_EXTERNAL_FENCE_FEATURE_EXPORTABLE_BIT;
    external_require((caps.externalFenceFeatures & required) == required, "SYNC_FD fence capabilities");
    struct shared_fences pair = {
        .get = (PFN_vkGetFenceFdKHR)vkGetDeviceProcAddr(device, "vkGetFenceFdKHR"),
        .import = (PFN_vkImportFenceFdKHR)vkGetDeviceProcAddr(device, "vkImportFenceFdKHR"),
    };
    external_require(pair.get && pair.import, "external fence dispatch");
    VkFenceCreateInfo info = {
        .sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO,
        .pNext = &(VkExportFenceCreateInfo){
            .sType = VK_STRUCTURE_TYPE_EXPORT_FENCE_CREATE_INFO, .handleTypes = type,
        },
    };
    VK(vkCreateFence(device, &info, NULL, &pair.signal));
    info.pNext = NULL;
    VK(vkCreateFence(device, &info, NULL, &pair.wait));
    VK(vkCreateSemaphore(device, &(VkSemaphoreCreateInfo){
        .sType = VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO,
        .pNext = &(VkSemaphoreTypeCreateInfo){
            .sType = VK_STRUCTURE_TYPE_SEMAPHORE_TYPE_CREATE_INFO,
            .semaphoreType = VK_SEMAPHORE_TYPE_TIMELINE,
        },
    }, NULL, &pair.gate));
    return pair;
}

static void close_fences(struct shared_fences *pair) {
    vkDestroyFence(device, pair->signal, NULL);
    vkDestroyFence(device, pair->wait, NULL);
    vkDestroySemaphore(device, pair->gate, NULL);
    if (pair->event) {
        vkDestroyCommandPool(device, pair->pool, NULL);
        vkDestroyEvent(device, pair->event, NULL);
    }
}

// Native Linux ANV may defer the kernel submission until it can import
// the timeline wait. In that case exporting a sync file would wait for
// the same CPU that is trying to export it. Put the dependency *in* the
// submitted command stream on this control path. Venus retains the
// stricter wait-before-submit test below.
static void prepare_host_event(struct shared_fences *pair, uint32_t family) {
    VK(vkCreateEvent(device, &(VkEventCreateInfo){
        .sType = VK_STRUCTURE_TYPE_EVENT_CREATE_INFO,
    }, NULL, &pair->event));
    VK(vkCreateCommandPool(device, &(VkCommandPoolCreateInfo){
        .sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, .queueFamilyIndex = family,
    }, NULL, &pair->pool));
    VK(vkAllocateCommandBuffers(device, &(VkCommandBufferAllocateInfo){
        .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = pair->pool,
        .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 1,
    }, &pair->wait_event));
    VK(vkBeginCommandBuffer(pair->wait_event, &(VkCommandBufferBeginInfo){
        .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
    }));
    vkCmdWaitEvents(pair->wait_event, 1, &pair->event, VK_PIPELINE_STAGE_HOST_BIT,
                    VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, 0, NULL, 0, NULL, 0, NULL);
    VK(vkEndCommandBuffer(pair->wait_event));
    puts("Pending fence gate: native host event");
}

struct event_ack {
    VkEvent event;
    int socket, received;
    VkResult signal;
};

static void *release_event(void *data) {
    struct event_ack *ack = data;
    struct pollfd pfd = {.fd = ack->socket, .events = POLLIN};
    // Release the GPU on timeout, failed export, or peer exit. None of
    // those outcomes counts as a successful pending fence handshake.
    ack->received = poll(&pfd, 1, 250) == 1 && pfd.revents == POLLIN;
    ack->signal = vkSetEvent(device, ack->event);
    return NULL;
}

static void send_host_fence(struct shared_fences *f, int socket, VkQueue queue, VkCommandBuffer cmd) {
    // The previous iteration's queue idle guarantees that both the
    // event and its command buffer are available for reuse.
    VK(vkResetEvent(device, f->event));
    struct event_ack ack = {.event = f->event, .socket = socket};
    pthread_t thread;
    external_require(pthread_create(&thread, NULL, release_event, &ack) == 0, "event thread");
    VkCommandBuffer commands[] = {f->wait_event, cmd};
    VkResult status = vkQueueSubmit(queue, 1, &(VkSubmitInfo){
        .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO,
        .commandBufferCount = cmd ? 2 : 1, .pCommandBuffers = commands,
    }, f->signal);
    int fd = -1;
    if (status == VK_SUCCESS) {
        status = f->get(device, &(VkFenceGetFdInfoKHR){
            .sType = VK_STRUCTURE_TYPE_FENCE_GET_FD_INFO_KHR, .fence = f->signal,
            .handleType = VK_EXTERNAL_FENCE_HANDLE_TYPE_SYNC_FD_BIT,
        }, &fd);
    }
    int sent = status == VK_SUCCESS && fd >= 0 && pass_fd(socket, fd);
    external_require(pthread_join(thread, NULL) == 0, "event join");
    VK(ack.signal);
    VK(status);
    external_require(sent && ack.received, "host event pending fence acknowledgment");
    exchange(socket, 'P', 0);
}

static void export_pending(struct shared_fences *f, int socket, VkQueue queue,
                           VkCommandBuffer cmd, uint64_t point) {
    const VkPipelineStageFlags stages = VK_PIPELINE_STAGE_ALL_COMMANDS_BIT;
    VK(vkQueueSubmit(queue, 1, &(VkSubmitInfo){
        .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = cmd != VK_NULL_HANDLE, .pCommandBuffers = &cmd,
        .pNext = &(VkTimelineSemaphoreSubmitInfo){
            .sType = VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO,
            .waitSemaphoreValueCount = 1, .pWaitSemaphoreValues = &point,
        },
        .waitSemaphoreCount = 1, .pWaitSemaphores = &f->gate, .pWaitDstStageMask = &stages,
    }, f->signal));
    int fd;
    VK(f->get(device, &(VkFenceGetFdInfoKHR){
        .sType = VK_STRUCTURE_TYPE_FENCE_GET_FD_INFO_KHR, .fence = f->signal,
        .handleType = VK_EXTERNAL_FENCE_HANDLE_TYPE_SYNC_FD_BIT,
    }, &fd));
    external_require(fd >= 0, "pending fence export");
    transfer_fd(socket, fd);
}

static void send_fence(struct shared_fences *f, int socket, VkQueue queue,
                       VkCommandBuffer cmd, uint64_t point) {
    if (f->event) {
        send_host_fence(f, socket, queue, cmd);
        return;
    }
    export_pending(f, socket, queue, cmd, point);
    // Release the gate even if the peer hung or failed validation.
    struct pollfd ack = {.fd = socket, .events = POLLIN};
    int ready = poll(&ack, 1, 10000);
    VK(vkSignalSemaphore(device, &(VkSemaphoreSignalInfo){
        .sType = VK_STRUCTURE_TYPE_SEMAPHORE_SIGNAL_INFO, .semaphore = f->gate, .value = point,
    }));
    external_require(ready == 1 && (ack.revents & POLLIN), "consumer acknowledgment");
    exchange(socket, 'P', 0);
}

static int receive_pending(int socket) {
    int fd = transfer_fd(socket, -1);
    struct pollfd pfd = {.fd = fd, .events = POLLIN};
    struct sync_file_info info = {0};
    external_require(ioctl(fd, SYNC_IOC_FILE_INFO, &info) == 0 &&
                     info.status == 0 && info.num_fences && poll(&pfd, 1, 0) == 0,
                     "pending sync_file");
    return fd;
}

// Only the synchronous resident endpoint can discard work that never
// left the producer. Retain the imported mapping until abrupt exit.
static void abandon_fence(VkPhysicalDevice gpu, VkQueue queue, int socket, int child) {
    if (child) {
        struct shared_fences pair = open_fences(gpu);
        export_pending(&pair, socket, queue, VK_NULL_HANDLE, 1);
        exchange(socket, 'X', 0);
        _exit(ABRUPT_EXIT);
    }
    int fd = receive_pending(socket);
    exchange(socket, 'X', 1);
    struct pollfd pfd = {.fd = fd, .events = POLLIN};
    // Alter reports failed completions to libsync via POLLERR. Otherwise
    // sync_wait would treat an abandoned submission as successful.
    external_require(poll(&pfd, 1, 10000) == 1 && pfd.revents == POLLERR, "abandoned sync_file wakeup");
    struct sync_file_info info = {0};
    external_require(ioctl(fd, SYNC_IOC_FILE_INFO, &info) == 0 && info.status == -EIO &&
                     info.num_fences && close(fd) == 0, "unposted work must fail on exit");
    VK(vkQueueWaitIdle(queue));
    puts("PASS abandoned pending fence reported EIO and peer queue remained usable");
}

static void receive_fence(struct shared_fences *f, int socket) {
    int fd = receive_pending(socket);
    struct pollfd pfd = {.fd = fd, .events = POLLIN};
    int copy = fcntl(fd, F_DUPFD_CLOEXEC, 0);
    external_require(copy >= 0, "duplicate fence");
    VK(f->import(device, &(VkImportFenceFdInfoKHR){
        .sType = VK_STRUCTURE_TYPE_IMPORT_FENCE_FD_INFO_KHR, .fence = f->wait,
        .flags = VK_FENCE_IMPORT_TEMPORARY_BIT,
        .handleType = VK_EXTERNAL_FENCE_HANDLE_TYPE_SYNC_FD_BIT, .fd = copy,
    }));
    external_require(vkWaitForFences(device, 1, &f->wait, VK_TRUE, 0) == VK_TIMEOUT,
                     "pending Vulkan fence");
    exchange(socket, 'P', 1);
    external_require(poll(&pfd, 1, 10000) == 1 && pfd.revents == POLLIN, "sync_file wakeup");
    struct sync_file_info info = {0};
    external_require(ioctl(fd, SYNC_IOC_FILE_INFO, &info) == 0 && info.status == 1 &&
                     info.num_fences && close(fd) == 0, "completed sync_file");
    VK(vkWaitForFences(device, 1, &f->wait, VK_TRUE, UINT64_C(1000000000)));
    VK(vkResetFences(device, 1, &f->wait));
}
