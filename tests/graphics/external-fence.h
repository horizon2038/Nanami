// Submit a real buffer write behind a host-controlled timeline point.
// The consumer must see the exported fence pending before the producer
// can release the queue. No sleeps or assumptions about renderer speed.
#include <poll.h>

struct shared_fences {
    VkSemaphore gate;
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

static void send_fence(struct shared_fences *f, int socket, VkQueue queue,
                       VkCommandBuffer cmd, uint64_t point) {
    const VkPipelineStageFlags stages = VK_PIPELINE_STAGE_ALL_COMMANDS_BIT;
    VK(vkQueueSubmit(queue, 1, &(VkSubmitInfo){
        .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &cmd,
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
    // Release the gate even if the peer hung or failed validation.
    struct pollfd ack = {.fd = socket, .events = POLLIN};
    int ready = poll(&ack, 1, 10000);
    VK(vkSignalSemaphore(device, &(VkSemaphoreSignalInfo){
        .sType = VK_STRUCTURE_TYPE_SEMAPHORE_SIGNAL_INFO, .semaphore = f->gate, .value = point,
    }));
    external_require(ready == 1 && (ack.revents & POLLIN), "consumer acknowledgment");
    exchange(socket, 'P', 0);
}

static void receive_fence(struct shared_fences *f, int socket) {
    int fd = transfer_fd(socket, -1);
    struct pollfd pfd = {.fd = fd, .events = POLLIN};
    struct sync_file_info info = {0};
    external_require(ioctl(fd, SYNC_IOC_FILE_INFO, &info) == 0 &&
                     info.status == 0 && info.num_fences && poll(&pfd, 1, 0) == 0,
                     "pending sync_file");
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
    info = (struct sync_file_info){0};
    external_require(ioctl(fd, SYNC_IOC_FILE_INFO, &info) == 0 && info.status == 1 &&
                     info.num_fences && close(fd) == 0, "completed sync_file");
    VK(vkWaitForFences(device, 1, &f->wait, VK_TRUE, UINT64_C(1000000000)));
    VK(vkResetFences(device, 1, &f->wait));
}
