// Export memory to a different process and Vulkan instance. Check both
// directions using queue writes, ownership transfers and coherent reads.
#include <fcntl.h>
#include <linux/sync_file.h>
#include <sys/ioctl.h>

static void external_require(int ok, const char *message) {
    if (!ok) {
        fprintf(stderr, "external memory failure in %s\n", message);
        exit(EXIT_FAILURE);
    }
}

static int transfer_fd(int socket, int fd) {
    char mark = 'M';
    struct iovec iov = {&mark, 1};
    union { struct cmsghdr h; char bytes[CMSG_SPACE(sizeof(fd))]; } control = {0};
    struct msghdr msg = {
        .msg_iov = &iov, .msg_iovlen = 1,
        .msg_control = control.bytes, .msg_controllen = sizeof(control.bytes),
    };
    if (fd >= 0) {
        struct cmsghdr *c = CMSG_FIRSTHDR(&msg);
        c->cmsg_level = SOL_SOCKET;
        c->cmsg_type = SCM_RIGHTS;
        c->cmsg_len = CMSG_LEN(sizeof(fd));
        memcpy(CMSG_DATA(c), &fd, sizeof(fd));
        external_require(sendmsg(socket, &msg, MSG_NOSIGNAL) == 1, "sendmsg");
        external_require(close(fd) == 0, "close exported fd");
        return -1;
    }
    external_require(recvmsg(socket, &msg, MSG_CMSG_CLOEXEC) == 1 && mark == 'M' &&
                     !(msg.msg_flags & MSG_CTRUNC), "recvmsg");
    struct cmsghdr *c = CMSG_FIRSTHDR(&msg);
    external_require(c && c->cmsg_level == SOL_SOCKET && c->cmsg_type == SCM_RIGHTS &&
                     c->cmsg_len == CMSG_LEN(sizeof(fd)), "SCM_RIGHTS");
    memcpy(&fd, CMSG_DATA(c), sizeof(fd));
    external_require(fcntl(fd, F_GETFD) == FD_CLOEXEC, "imported fd");
    return fd;
}

// A successful Vulkan import takes ownership of the supplied fd.
static VkDeviceMemory external_storage(VkPhysicalDevice gpu, int fd, VkDeviceSize bytes,
                                       VkBufferUsageFlags usage, VkBuffer *out) {
    const int receiver = fd >= 0;
    const VkExternalMemoryHandleTypeFlagBits type = VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT;
    VkExternalBufferProperties props = {.sType = VK_STRUCTURE_TYPE_EXTERNAL_BUFFER_PROPERTIES};
    vkGetPhysicalDeviceExternalBufferProperties(gpu, &(VkPhysicalDeviceExternalBufferInfo){
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_EXTERNAL_BUFFER_INFO,
        .usage = usage, .handleType = type,
    }, &props);
    uint32_t features = props.externalMemoryProperties.externalMemoryFeatures;
    uint32_t required = receiver ? VK_EXTERNAL_MEMORY_FEATURE_IMPORTABLE_BIT
                                 : VK_EXTERNAL_MEMORY_FEATURE_EXPORTABLE_BIT;
    printf("DMA-BUF features=%#x role=%s\n", features, receiver ? "import" : "export");
    external_require((features & required) == required, "DMA-BUF capabilities");
    PFN_vkGetMemoryFdPropertiesKHR fd_props =
        (PFN_vkGetMemoryFdPropertiesKHR)vkGetDeviceProcAddr(device, "vkGetMemoryFdPropertiesKHR");
    external_require(fd_props != NULL, "vkGetMemoryFdPropertiesKHR dispatch");

    VkBuffer buffer;
    VK(vkCreateBuffer(device, &(VkBufferCreateInfo){
        .sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = bytes, .usage = usage,
        .pNext = &(VkExternalMemoryBufferCreateInfo){
            .sType = VK_STRUCTURE_TYPE_EXTERNAL_MEMORY_BUFFER_CREATE_INFO, .handleTypes = type,
        },
    }, NULL, &buffer));
    VkMemoryRequirements req;
    vkGetBufferMemoryRequirements(device, buffer, &req);
    VkMemoryDedicatedAllocateInfo dedicated = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_DEDICATED_ALLOCATE_INFO, .buffer = buffer,
    };
    VkExportMemoryAllocateInfo export_info = {
        .sType = VK_STRUCTURE_TYPE_EXPORT_MEMORY_ALLOCATE_INFO, .handleTypes = type, .pNext = &dedicated,
    };
    VkImportMemoryFdInfoKHR import_info = {
        .sType = VK_STRUCTURE_TYPE_IMPORT_MEMORY_FD_INFO_KHR, .handleType = type, .pNext = &dedicated,
    };
    if (receiver) {
        external_require(req.size <= bytes, "DMA-BUF size");
        import_info.fd = fd;
        VkMemoryFdPropertiesKHR allowed = {.sType = VK_STRUCTURE_TYPE_MEMORY_FD_PROPERTIES_KHR};
        VK(fd_props(device, type, import_info.fd, &allowed));
        req.memoryTypeBits &= allowed.memoryTypeBits;
    }
    const uint32_t flags = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
    uint32_t index = 0;
    while (index < memory.memoryTypeCount && (!(req.memoryTypeBits & (1u << index)) ||
           (memory.memoryTypes[index].propertyFlags & flags) != flags)) index++;
    external_require(index < memory.memoryTypeCount, "compatible coherent memory");
    VkDeviceMemory allocation;
    VK(vkAllocateMemory(device, &(VkMemoryAllocateInfo){
        .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .memoryTypeIndex = index,
        .allocationSize = req.size,
        .pNext = receiver ? (void *)&import_info : (void *)&export_info,
    }, NULL, &allocation));
    VK(vkBindBufferMemory(device, buffer, allocation, 0));
    *out = buffer;
    return allocation;
}

struct shared_semaphores {
    VkSemaphore signal, wait;
    PFN_vkGetSemaphoreFdKHR get;
    PFN_vkImportSemaphoreFdKHR import;
};

static struct shared_semaphores open_semaphores(VkPhysicalDevice gpu) {
    const VkExternalSemaphoreHandleTypeFlagBits type = VK_EXTERNAL_SEMAPHORE_HANDLE_TYPE_SYNC_FD_BIT;
    VkExternalSemaphoreProperties caps = {.sType = VK_STRUCTURE_TYPE_EXTERNAL_SEMAPHORE_PROPERTIES};
    vkGetPhysicalDeviceExternalSemaphoreProperties(gpu, &(VkPhysicalDeviceExternalSemaphoreInfo){
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_EXTERNAL_SEMAPHORE_INFO, .handleType = type,
    }, &caps);
    const uint32_t required = VK_EXTERNAL_SEMAPHORE_FEATURE_IMPORTABLE_BIT |
                              VK_EXTERNAL_SEMAPHORE_FEATURE_EXPORTABLE_BIT;
    external_require((caps.externalSemaphoreFeatures & required) == required, "SYNC_FD capabilities");
    struct shared_semaphores pair = {
        .get = (PFN_vkGetSemaphoreFdKHR)vkGetDeviceProcAddr(device, "vkGetSemaphoreFdKHR"),
        .import = (PFN_vkImportSemaphoreFdKHR)vkGetDeviceProcAddr(device, "vkImportSemaphoreFdKHR"),
    };
    external_require(pair.get && pair.import, "external semaphore dispatch");
    VkSemaphoreCreateInfo info = {
        .sType = VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO,
        .pNext = &(VkExportSemaphoreCreateInfo){
            .sType = VK_STRUCTURE_TYPE_EXPORT_SEMAPHORE_CREATE_INFO, .handleTypes = type,
        },
    };
    VK(vkCreateSemaphore(device, &info, NULL, &pair.signal));
    info.pNext = NULL;
    VK(vkCreateSemaphore(device, &info, NULL, &pair.wait));
    return pair;
}

#include "external-fence.h"

static void external_buffer(VkPhysicalDevice gpu, VkQueue queue, uint32_t family,
                            int socket, int receiver, int sync_fd, int fence_fd) {
    const VkExternalMemoryHandleTypeFlagBits type = VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT;
    VkBuffer buffer;
    int input = receiver ? transfer_fd(socket, -1) : -1;
    VkDeviceMemory allocation = external_storage(gpu, input, BYTES,
        VK_BUFFER_USAGE_TRANSFER_SRC_BIT | VK_BUFFER_USAGE_TRANSFER_DST_BIT, &buffer);
    void *mapping;
    VK(vkMapMemory(device, allocation, 0, BYTES, 0, &mapping));
    if (!receiver) {
        PFN_vkGetMemoryFdKHR get_fd =
            (PFN_vkGetMemoryFdKHR)vkGetDeviceProcAddr(device, "vkGetMemoryFdKHR");
        external_require(get_fd != NULL, "vkGetMemoryFdKHR dispatch");
        int fd;
        VK(get_fd(device, &(VkMemoryGetFdInfoKHR){
            .sType = VK_STRUCTURE_TYPE_MEMORY_GET_FD_INFO_KHR, .memory = allocation, .handleType = type,
        }, &fd));
        transfer_fd(socket, fd);
    }
    VkCommandPool pool;
    VK(vkCreateCommandPool(device, &(VkCommandPoolCreateInfo){
        .sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, .queueFamilyIndex = family,
        .flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT,
    }, NULL, &pool));
    struct shared_semaphores sem = {0};
    if (sync_fd) sem = open_semaphores(gpu);
    struct shared_fences fences = {0};
    if (fence_fd) fences = open_fences(gpu);
    VkCommandBuffer commands[2];
    VK(vkAllocateCommandBuffers(device, &(VkCommandBufferAllocateInfo){
        .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = pool,
        .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 2,
    }, commands));
    // In SYNC_FD mode the writer can still be in flight when the next
    // read is recorded. The reader's idle wait retires both local buffers.
    unsigned pending = 0;
    exchange(socket, 'R', receiver);
    uint64_t start = now_ns();
    enum { ROUNDS = 16 };
    for (unsigned i = 0; i < 2 * ROUNDS; i++) {
        const int writer = (int)(i & 1) == receiver;
        uint32_t value = 0x7e31a5c0u ^ (i * 0x01020409u);
        VkCommandBuffer cmd = commands[writer];
        if (!writer && sync_fd) {
            int fd = transfer_fd(socket, -1);
            struct sync_file_info info = {0};
            external_require(ioctl(fd, SYNC_IOC_FILE_INFO, &info) == 0 &&
                             info.status >= 0 && info.num_fences, "sync_file status");
            pending += !info.status;
            VK(sem.import(device, &(VkImportSemaphoreFdInfoKHR){
                .sType = VK_STRUCTURE_TYPE_IMPORT_SEMAPHORE_FD_INFO_KHR,
                .semaphore = sem.wait, .flags = VK_SEMAPHORE_IMPORT_TEMPORARY_BIT,
                .handleType = VK_EXTERNAL_SEMAPHORE_HANDLE_TYPE_SYNC_FD_BIT, .fd = fd,
            }));
        } else if (!writer && fence_fd) {
            receive_fence(&fences, socket);
            pending++;
        } else if (!writer) {
            exchange(socket, 'W', 0);
        }
        VK(vkBeginCommandBuffer(cmd, &(VkCommandBufferBeginInfo){
            .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
        }));
        if (writer) vkCmdFillBuffer(cmd, buffer, 0, BYTES, value);
        VkBufferMemoryBarrier transfer = {
            .sType = VK_STRUCTURE_TYPE_BUFFER_MEMORY_BARRIER, .buffer = buffer, .size = BYTES,
            .srcAccessMask = writer ? VK_ACCESS_TRANSFER_WRITE_BIT : 0,
            .dstAccessMask = writer ? 0 : VK_ACCESS_HOST_READ_BIT,
            .srcQueueFamilyIndex = writer ? family : VK_QUEUE_FAMILY_EXTERNAL,
            .dstQueueFamilyIndex = writer ? VK_QUEUE_FAMILY_EXTERNAL : family,
        };
        vkCmdPipelineBarrier(cmd, writer ? VK_PIPELINE_STAGE_TRANSFER_BIT : VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT,
                             writer ? VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT : VK_PIPELINE_STAGE_HOST_BIT,
                             0, 0, NULL, 1, &transfer, 0, NULL);
        VK(vkEndCommandBuffer(cmd));
        if (writer && fence_fd) {
            send_fence(&fences, socket, queue, cmd, i / 2 + 1);
            continue;
        }
        VkPipelineStageFlags stages = VK_PIPELINE_STAGE_ALL_COMMANDS_BIT;
        VK(vkQueueSubmit(queue, 1, &(VkSubmitInfo){
            .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &cmd,
            .signalSemaphoreCount = sync_fd && writer, .pSignalSemaphores = &sem.signal,
            .waitSemaphoreCount = sync_fd && !writer, .pWaitSemaphores = &sem.wait, .pWaitDstStageMask = &stages,
        }, VK_NULL_HANDLE));
        if (writer && sync_fd) {
            int fd;
            VK(sem.get(device, &(VkSemaphoreGetFdInfoKHR){
                .sType = VK_STRUCTURE_TYPE_SEMAPHORE_GET_FD_INFO_KHR,
                .semaphore = sem.signal, .handleType = VK_EXTERNAL_SEMAPHORE_HANDLE_TYPE_SYNC_FD_BIT,
            }, &fd));
            // Vulkan also permits -1 for a signaled payload. This test
            // requires real descriptors and SCM_RIGHTS on every iteration.
            external_require(fd >= 0, "export of a real sync_file");
            transfer_fd(socket, fd);
            continue;
        }
        VK(vkQueueWaitIdle(queue));
        if (writer) {
            exchange(socket, 'W', 1);
        } else {
            const uint32_t *words = mapping;
            for (size_t j = 0; j < BYTES / sizeof(*words); j++) {
                if (words[j] != value) {
                    fprintf(stderr, "round %u word %zu expected %#x got %#x\n", i, j, value, words[j]);
                    exit(EXIT_FAILURE);
                }
            }
        }
    }
    uint64_t end = now_ns();
    exchange(socket, 'D', !receiver);
    printf("checked shared bytes=%u roundtrip-mean-ns=%" PRIu64 "\n", BYTES, (end - start) / ROUNDS);
    if (sync_fd || fence_fd) {
        VK(vkQueueWaitIdle(queue));
        printf("SYNC_FD imports=%u pending-at-receive=%u\n", ROUNDS, pending);
    }
    if (fence_fd) {
        vkDestroyFence(device, fences.signal, NULL);
        vkDestroyFence(device, fences.wait, NULL);
        vkDestroySemaphore(device, fences.gate, NULL);
    }
    if (sync_fd) {
        vkDestroySemaphore(device, sem.signal, NULL);
        vkDestroySemaphore(device, sem.wait, NULL);
    }
    vkDestroyCommandPool(device, pool, NULL);
    vkUnmapMemory(device, allocation);
    vkDestroyBuffer(device, buffer, NULL);
    vkFreeMemory(device, allocation, NULL);
}

static int share_memory(char **argv) {
    int pair[2];
    external_require(socketpair(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0, pair) == 0, "socketpair");
    pid_t pid = fork();
    external_require(pid >= 0, "fork");
    int receiver = pid == 0;
    close(pair[!receiver]);
    int ret = render(3, argv, receiver, pair[receiver], 0);
    close(pair[receiver]);
    if (!receiver) {
        reap(pid, EXIT_SUCCESS);
        if (!ret) puts("PASS cross-process DMA-BUF Vulkan queue writes and readback");
    }
    return ret;
}
