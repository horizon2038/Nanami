// Submit a real buffer write behind a host-controlled dependency.
// The consumer must see the exported fence pending before the queue
// can proceed. No sleeps or assumptions about renderer speed.
#include <poll.h>

struct shared_fences {
    VkSemaphore gate;
    uint64_t sequence;
    VkFence reference, signal, wait;
    PFN_vkGetFenceFdKHR get;
    PFN_vkImportFenceFdKHR import;
};

static struct shared_fences open_fences(VkPhysicalDevice gpu, int shared) {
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
    VkSemaphoreTypeCreateInfo timeline = {
        .sType = VK_STRUCTURE_TYPE_SEMAPHORE_TYPE_CREATE_INFO,
        .semaphoreType = VK_SEMAPHORE_TYPE_TIMELINE,
    };
    VkExportSemaphoreCreateInfo share = {
        .sType = VK_STRUCTURE_TYPE_EXPORT_SEMAPHORE_CREATE_INFO,
        .handleTypes = VK_EXTERNAL_SEMAPHORE_HANDLE_TYPE_OPAQUE_FD_BIT,
    };
    if (shared) {
        VkExternalSemaphoreProperties props = {.sType = VK_STRUCTURE_TYPE_EXTERNAL_SEMAPHORE_PROPERTIES};
        vkGetPhysicalDeviceExternalSemaphoreProperties(gpu, &(VkPhysicalDeviceExternalSemaphoreInfo){
            .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_EXTERNAL_SEMAPHORE_INFO,
            .handleType = share.handleTypes, .pNext = &timeline,
        }, &props);
        uint32_t flags = VK_EXTERNAL_SEMAPHORE_FEATURE_IMPORTABLE_BIT |
                         VK_EXTERNAL_SEMAPHORE_FEATURE_EXPORTABLE_BIT;
        external_require((props.externalSemaphoreFeatures & flags) == flags, "cross-process timeline");
        timeline.pNext = &share;
    }
    VK(vkCreateSemaphore(device, &(VkSemaphoreCreateInfo){
        .sType = VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO, .pNext = &timeline,
    }, NULL, &pair.gate));
    return pair;
}

static void close_fences(struct shared_fences *pair) {
    vkDestroyFence(device, pair->signal, NULL);
    vkDestroyFence(device, pair->wait, NULL);
    vkDestroySemaphore(device, pair->gate, NULL);
    if (pair->reference) vkDestroyFence(device, pair->reference, NULL);
}

// ANV can defer submission until the timeline point becomes available.
// An opaque fd references a fence even before it acquires a sync_file.
// Observe that pending reference in the peer before releasing the gate.
static struct shared_fences peer_fences(VkPhysicalDevice gpu, const char *backend,
                                         int socket, int receiver) {
    int shared = !strcmp(backend, "intel");
    struct shared_fences pair = open_fences(gpu, shared);
    if (!shared) return pair;

    // Share one timeline for the whole test. Each reader signals the
    // point awaited by its peer. A timeline import is permanent.
    const VkExternalSemaphoreHandleTypeFlagBits handle = VK_EXTERNAL_SEMAPHORE_HANDLE_TYPE_OPAQUE_FD_BIT;
    if (receiver) {
        PFN_vkImportSemaphoreFdKHR import =
            (PFN_vkImportSemaphoreFdKHR)vkGetDeviceProcAddr(device, "vkImportSemaphoreFdKHR");
        external_require(import != NULL, "timeline import dispatch");
        VK(import(device, &(VkImportSemaphoreFdInfoKHR){
            .sType = VK_STRUCTURE_TYPE_IMPORT_SEMAPHORE_FD_INFO_KHR,
            .semaphore = pair.gate, .handleType = handle, .fd = transfer_fd(socket, -1),
        }));
    } else {
        PFN_vkGetSemaphoreFdKHR get =
            (PFN_vkGetSemaphoreFdKHR)vkGetDeviceProcAddr(device, "vkGetSemaphoreFdKHR");
        external_require(get != NULL, "timeline export dispatch");
        int fd;
        VK(get(device, &(VkSemaphoreGetFdInfoKHR){
            .sType = VK_STRUCTURE_TYPE_SEMAPHORE_GET_FD_INFO_KHR,
            .semaphore = pair.gate, .handleType = handle,
        }, &fd));
        external_require(fd >= 0, "timeline descriptor");
        transfer_fd(socket, fd);
    }
    const VkExternalFenceHandleTypeFlagBits type = VK_EXTERNAL_FENCE_HANDLE_TYPE_OPAQUE_FD_BIT;
    VkExternalFenceProperties caps = {.sType = VK_STRUCTURE_TYPE_EXTERNAL_FENCE_PROPERTIES};
    vkGetPhysicalDeviceExternalFenceProperties(gpu, &(VkPhysicalDeviceExternalFenceInfo){
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_EXTERNAL_FENCE_INFO, .handleType = type,
    }, &caps);
    const uint32_t required = VK_EXTERNAL_FENCE_FEATURE_IMPORTABLE_BIT |
                              VK_EXTERNAL_FENCE_FEATURE_EXPORTABLE_BIT;
    external_require((caps.externalFenceFeatures & required) == required, "opaque fence capabilities");
    VK(vkCreateFence(device, &(VkFenceCreateInfo){
        .sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO,
        .pNext = &(VkExportFenceCreateInfo){
            .sType = VK_STRUCTURE_TYPE_EXPORT_FENCE_CREATE_INFO, .handleTypes = type,
        },
    }, NULL, &pair.reference));
    return pair;
}

static int export_fence(struct shared_fences *f, VkFence fence, VkExternalFenceHandleTypeFlagBits type) {
    int fd;
    VK(f->get(device, &(VkFenceGetFdInfoKHR){
        .sType = VK_STRUCTURE_TYPE_FENCE_GET_FD_INFO_KHR, .fence = fence,
        .handleType = type,
    }, &fd));
    external_require(fd >= 0, "fence descriptor");
    return fd;
}

static void export_pending(struct shared_fences *f, int socket, VkQueue queue,
                           VkCommandBuffer cmd, uint64_t point) {
    const VkPipelineStageFlags stages = VK_PIPELINE_STAGE_ALL_COMMANDS_BIT;
    int ref = -1;
    if (f->reference) {
        VK(vkResetFences(device, 1, &f->reference));
        ref = export_fence(f, f->reference, VK_EXTERNAL_FENCE_HANDLE_TYPE_OPAQUE_FD_BIT);
    }
    VK(vkQueueSubmit(queue, 1, &(VkSubmitInfo){
        .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = cmd != VK_NULL_HANDLE, .pCommandBuffers = &cmd,
        .pNext = &(VkTimelineSemaphoreSubmitInfo){
            .sType = VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO,
            .waitSemaphoreValueCount = 1, .pWaitSemaphoreValues = &point,
        },
        .waitSemaphoreCount = 1, .pWaitSemaphores = &f->gate, .pWaitDstStageMask = &stages,
    }, f->reference ? f->reference : f->signal));
    if (f->reference) {
        transfer_fd(socket, ref);
    } else {
        transfer_fd(socket, export_fence(f, f->signal, VK_EXTERNAL_FENCE_HANDLE_TYPE_SYNC_FD_BIT));
    }
}

static void send_fence(struct shared_fences *f, int socket, VkQueue queue,
                       VkCommandBuffer cmd, uint64_t point) {
    if (f->reference) point = ++f->sequence;
    export_pending(f, socket, queue, cmd, point);
    // Venus releases a local gate on acknowledgment or timeout.\n    // Native peers acknowledge after signaling the shared timeline.
    struct pollfd ack = {.fd = socket, .events = POLLIN};
    int ready = poll(&ack, 1, 10000);
    if (!f->reference) {
        VK(vkSignalSemaphore(device, &(VkSemaphoreSignalInfo){
            .sType = VK_STRUCTURE_TYPE_SEMAPHORE_SIGNAL_INFO, .semaphore = f->gate, .value = point,
        }));
    }
    external_require(ready == 1 && (ack.revents & POLLIN), "consumer acknowledgment");
    exchange(socket, 'P', 0);
    if (f->reference) {
        // A second fence follows the gated write on the same queue.
        // Exporting it consumes its payload, leaving the reference intact.
        VK(vkQueueSubmit(queue, 0, NULL, f->signal));
        transfer_fd(socket, export_fence(f, f->signal, VK_EXTERNAL_FENCE_HANDLE_TYPE_SYNC_FD_BIT));
    }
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
        struct shared_fences pair = open_fences(gpu, 0);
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

static void import_fence(struct shared_fences *f, int fd, VkExternalFenceHandleTypeFlagBits type) {
    VK(f->import(device, &(VkImportFenceFdInfoKHR){
        .sType = VK_STRUCTURE_TYPE_IMPORT_FENCE_FD_INFO_KHR, .fence = f->wait,
        .flags = VK_FENCE_IMPORT_TEMPORARY_BIT, .handleType = type, .fd = fd,
    }));
}

static unsigned receive_fence(struct shared_fences *f, int socket) {
    int fd;
    unsigned pending = 1;
    if (f->reference) {
        import_fence(f, transfer_fd(socket, -1), VK_EXTERNAL_FENCE_HANDLE_TYPE_OPAQUE_FD_BIT);
        external_require(vkWaitForFences(device, 1, &f->wait, VK_TRUE, 0) == VK_TIMEOUT,
                         "pending opaque Vulkan fence");
        uint64_t value;
        VK(vkGetSemaphoreCounterValue(device, f->gate, &value));
        external_require(value == f->sequence, "timeline advanced before peer signal");
        ++f->sequence;
        VK(vkSignalSemaphore(device, &(VkSemaphoreSignalInfo){
            .sType = VK_STRUCTURE_TYPE_SEMAPHORE_SIGNAL_INFO, .semaphore = f->gate, .value = f->sequence,
        }));
        exchange(socket, 'P', 1);
        fd = transfer_fd(socket, -1);
        struct sync_file_info info = {0};
        external_require(ioctl(fd, SYNC_IOC_FILE_INFO, &info) == 0 &&
                         info.status >= 0 && info.num_fences, "exported sync_file");
        pending = info.status == 0;
        VK(vkWaitForFences(device, 1, &f->wait, VK_TRUE, UINT64_C(1000000000)));
        VK(vkResetFences(device, 1, &f->wait));
    } else {
        fd = receive_pending(socket);
    }
    struct pollfd pfd = {.fd = fd, .events = POLLIN};
    int copy = fcntl(fd, F_DUPFD_CLOEXEC, 0);
    external_require(copy >= 0, "duplicate fence");
    import_fence(f, copy, VK_EXTERNAL_FENCE_HANDLE_TYPE_SYNC_FD_BIT);
    if (!f->reference) {
        external_require(vkWaitForFences(device, 1, &f->wait, VK_TRUE, 0) == VK_TIMEOUT,
                         "pending Vulkan fence");
        exchange(socket, 'P', 1);
    }
    external_require(poll(&pfd, 1, 10000) == 1 && pfd.revents == POLLIN, "sync_file wakeup");
    struct sync_file_info info = {0};
    external_require(ioctl(fd, SYNC_IOC_FILE_INFO, &info) == 0 && info.status == 1 &&
                     info.num_fences && close(fd) == 0, "completed sync_file");
    VK(vkWaitForFences(device, 1, &f->wait, VK_TRUE, UINT64_C(1000000000)));
    VK(vkResetFences(device, 1, &f->wait));
    return pending;
}
