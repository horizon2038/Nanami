// Export memory to a different process and Vulkan instance. Check both
// directions using queue writes, ownership transfers and coherent reads.
#include <fcntl.h>
#include <linux/sync_file.h>
#include <sys/ioctl.h>
#include <sys/mman.h>

enum sharing_mode { NO_SHARING, SHARED_PIXELS, SHARED_SYNC, SHARED_FENCE,
                    SHARED_MAP, SHARED_QUEUE, SHARED_ABANDON };

static enum sharing_mode sharing_mode(int argc, char **argv) {
    if (argc != 3) return NO_SHARING;
    if (!strcmp(argv[2], "external")) return SHARED_PIXELS;
    if (!strcmp(argv[2], "external-sync")) return SHARED_SYNC;
    if (!strcmp(argv[2], "external-fence")) return SHARED_FENCE;
    if (!strcmp(argv[2], "external-map")) return SHARED_MAP;
    if (!strcmp(argv[2], "external-queue")) return SHARED_QUEUE;
    if (!strcmp(argv[2], "external-abandon")) return SHARED_ABANDON;
    return NO_SHARING;
}

static int queue_test(enum sharing_mode mode) {
    return mode == SHARED_QUEUE || mode == SHARED_ABANDON;
}

static int profile_sharing(void) {
    const char *value = getenv("NANAMI_VENUS_PROFILE");
    return value && !strcmp(value, "1");
}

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
        int sent = sendmsg(socket, &msg, MSG_NOSIGNAL) == 1;
        external_require(close(fd) == 0 && sent, "sendmsg and close exported fd");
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
                                       VkBufferUsageFlags usage, int device_only, VkBuffer *out) {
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
    if (device_only) {
        for (uint32_t i = 0; i < memory.memoryTypeCount; ++i)
            if (memory.memoryTypes[i].propertyFlags & VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT)
                req.memoryTypeBits &= ~(1u << i);
    }
    const uint32_t flags = device_only ? VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT
        : VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
    uint32_t index = memory_type(req, flags, device_only ? 0 : VK_MEMORY_PROPERTY_HOST_CACHED_BIT);
    if (profile_sharing())
        printf("shared memory type=%u flags=%#x\n", index, memory.memoryTypes[index].propertyFlags);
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

static int receive_semaphore(struct shared_semaphores *sem, int socket) {
    int fd = transfer_fd(socket, -1);
    struct sync_file_info info = {0};
    external_require(ioctl(fd, SYNC_IOC_FILE_INFO, &info) == 0 &&
                     info.status >= 0 && info.num_fences, "sync_file status");

    VK(sem->import(device, &(VkImportSemaphoreFdInfoKHR){
        .sType = VK_STRUCTURE_TYPE_IMPORT_SEMAPHORE_FD_INFO_KHR,
        .semaphore = sem->wait, .flags = VK_SEMAPHORE_IMPORT_TEMPORARY_BIT,
        .handleType = VK_EXTERNAL_SEMAPHORE_HANDLE_TYPE_SYNC_FD_BIT, .fd = fd,
    }));
    return !info.status;
}

static int export_semaphore(struct shared_semaphores *sem) {
    int fd;
    VK(sem->get(device, &(VkSemaphoreGetFdInfoKHR){
        .sType = VK_STRUCTURE_TYPE_SEMAPHORE_GET_FD_INFO_KHR,
        .semaphore = sem->signal, .handleType = VK_EXTERNAL_SEMAPHORE_HANDLE_TYPE_SYNC_FD_BIT,
    }, &fd));
    // Vulkan also permits -1 for a signaled payload. This test
    // requires real descriptors and SCM_RIGHTS on every iteration.
    external_require(fd >= 0, "export of a real sync_file");
    return fd;
}

// No GPU data writes here. Exercise pending export, wakeup, payload
// reset, temporary import and reuse separately from data visibility.
static void external_queues(VkPhysicalDevice gpu, VkQueue queue, int socket,
                            int receiver, const char *backend) {
    struct shared_fences fences = peer_fences(gpu, backend, socket, receiver);
    struct shared_semaphores sem = open_semaphores(gpu);
    VkPipelineStageFlags stages = VK_PIPELINE_STAGE_ALL_COMMANDS_BIT;
    unsigned pending = 0;
    for (unsigned i = 0; i < 8; ++i) {
        int writer = (int)(i & 1) == receiver;
        if (writer) {
            send_fence(&fences, socket, queue, VK_NULL_HANDLE, i / 2 + 1);
        } else {
            pending += receive_fence(&fences, socket);
            receive_semaphore(&sem, socket);
        }
        VK(vkQueueSubmit(queue, 1, &(VkSubmitInfo){
            .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO,
            .signalSemaphoreCount = writer, .pSignalSemaphores = &sem.signal,
            .waitSemaphoreCount = !writer, .pWaitSemaphores = &sem.wait, .pWaitDstStageMask = &stages,
        }, VK_NULL_HANDLE));
        if (writer) transfer_fd(socket, export_semaphore(&sem));
        VK(vkQueueWaitIdle(queue));
        external_require(vkGetFenceStatus(device, fences.signal) == VK_NOT_READY,
                         "exported fence must stay reset");
    }
    vkDestroySemaphore(device, sem.signal, NULL);
    vkDestroySemaphore(device, sem.wait, NULL);
    if (fences.reference) {
        printf("OPAQUE_FD pending fences=4 SYNC_FD imports=4 pending-at-receive=%u "
               "binary semaphore imports=4\n", pending);
    } else {
        puts("SYNC_FD pending fences=4 binary semaphore imports=4");
    }
    close_fences(&fences);
}

static void verify_fill(const uint32_t *words, size_t count, uint32_t value, unsigned round) {
    // A shared DMA-BUF can be mapped write-combined. Compare whole
    // blocks with libc's wide loads, without staging a copy of the BO.
    // Only rescan a mismatching block to identify the failed word.
    enum { BLOCK = 256 };
    uint32_t expected[BLOCK];
    for (size_t i = 0; i < BLOCK; ++i) expected[i] = value;
    for (size_t start = 0; start < count; start += BLOCK) {
        size_t n = count - start < BLOCK ? count - start : BLOCK;
        if (!memcmp(words + start, expected, n * sizeof(*words))) continue;
        for (size_t j = start; j < start + n; ++j) {
            if (words[j] != value) {
                fprintf(stderr, "round %u word %zu expected %#x got %#x\n", round, j, value, words[j]);
                exit(EXIT_FAILURE);
            }
        }
        external_require(0, "shared contents changed during verification");
    }
}

static int export_memory_fd(VkDeviceMemory allocation) {
    PFN_vkGetMemoryFdKHR get_fd =
        (PFN_vkGetMemoryFdKHR)vkGetDeviceProcAddr(device, "vkGetMemoryFdKHR");
    external_require(get_fd != NULL, "vkGetMemoryFdKHR dispatch");
    int fd;
    VK(get_fd(device, &(VkMemoryGetFdInfoKHR){
        .sType = VK_STRUCTURE_TYPE_MEMORY_GET_FD_INFO_KHR, .memory = allocation,
        .handleType = VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT,
    }, &fd));
    return fd;
}

// Chromium exports small, non-host-visible allocations during GPU startup.
// Keep only the fd alive between freeing the original and importing it.
static void external_device_only(VkPhysicalDevice gpu, int socket, int receiver) {
    int fd = -1;
    if (receiver) {
        fd = transfer_fd(socket, -1);
        external_require(mmap(NULL, 4096, PROT_READ, MAP_SHARED, fd, 0) == MAP_FAILED,
                         "device-only DMA-BUF must not expose CPU pages");
    }
    VkBuffer buffer;
    VkDeviceMemory allocation = external_storage(gpu, fd, 4096,
        VK_BUFFER_USAGE_TRANSFER_SRC_BIT | VK_BUFFER_USAGE_TRANSFER_DST_BIT, 1, &buffer);
    if (!receiver) fd = export_memory_fd(allocation);
    vkDestroyBuffer(device, buffer, NULL);
    vkFreeMemory(device, allocation, NULL);
    if (!receiver) transfer_fd(socket, fd);
    else puts("PASS 4096-byte device-only DMA-BUF import after exporter release");
}

static void external_buffer(VkPhysicalDevice gpu, VkQueue queue, uint32_t family,
                            int socket, int receiver, enum sharing_mode mode, const char *backend) {
    if (mode == SHARED_ABANDON) external_device_only(gpu, socket, receiver);
    VkBuffer buffer;
    int input = receiver ? transfer_fd(socket, -1) : -1;
    VkDeviceMemory allocation = external_storage(gpu, input, BYTES,
        VK_BUFFER_USAGE_TRANSFER_SRC_BIT | VK_BUFFER_USAGE_TRANSFER_DST_BIT, 0, &buffer);
    void *mapping;
    VK(vkMapMemory(device, allocation, 0, BYTES, 0, &mapping));
    if (!receiver) transfer_fd(socket, export_memory_fd(allocation));
    if (mode == SHARED_MAP || queue_test(mode)) {
        if (queue_test(mode)) external_queues(gpu, queue, socket, receiver, backend);
        // CPU access only. Check the whole allocation from both processes,
        // including the import after the exporter has freed its VkDeviceMemory.
        volatile uint32_t *words = mapping;
        for (unsigned i = 0; i < 2; i++) {
            int writer = i == (unsigned)receiver;
            if (!writer) exchange(socket, 'W', 0);
            for (size_t j = 0; j < BYTES / sizeof(*words); j++) {
                uint32_t value = 0x25714d83u * (1 + j) ^ (i ? UINT32_MAX : 0u);
                if (writer) words[j] = value;
                else external_require(words[j] == value, "mapped allocation");
            }
            if (writer) exchange(socket, 'W', 1);
        }
        if (receiver) {
            exchange(socket, 'F', 0);
            for (size_t j = 0; j < BYTES / sizeof(*words); j++)
                external_require(words[j] == ~(0x25714d83u * (uint32_t)(1 + j)), "retained import");
            if (mode == SHARED_ABANDON) abandon_fence(gpu, queue, socket, 1);
        }
        vkUnmapMemory(device, allocation);
        vkDestroyBuffer(device, buffer, NULL);
        vkFreeMemory(device, allocation, NULL);
        if (!receiver) exchange(socket, 'F', 1);
        if (mode == SHARED_ABANDON) abandon_fence(gpu, queue, socket, 0);
        return;
    }
    const int sync_fd = mode == SHARED_SYNC;
    const int fence_fd = mode == SHARED_FENCE;
    VkCommandPool pool;
    VK(vkCreateCommandPool(device, &(VkCommandPoolCreateInfo){
        .sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, .queueFamilyIndex = family,
        .flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT,
    }, NULL, &pool));
    struct shared_semaphores sem = {0};
    if (sync_fd) sem = open_semaphores(gpu);
    struct shared_fences fences = {0};
    if (fence_fd) fences = peer_fences(gpu, backend, socket, receiver);
    VkCommandBuffer commands[2];
    VK(vkAllocateCommandBuffers(device, &(VkCommandBufferAllocateInfo){
        .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = pool,
        .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 2,
    }, commands));
    // In SYNC_FD mode the writer can still be in flight when the next
    // read is recorded. The reader's idle wait retires both local buffers.
    unsigned pending = 0;
    const int profile = profile_sharing();
    uint64_t submit[2] = {0}, idle[2] = {0}, acquire = 0, publish = 0, send = 0;
    uint64_t record[2] = {0}, compare_ns = 0;
    struct recording_time {
        uint64_t begin, fill, barrier, end, max;
        unsigned slowest;
    } times[2] = {0};
    // Take both snapshots outside the timed region. Each peer has its
    // own device and must independently demonstrate render progress.
    struct engine_snapshot engine = {0};
    const char *role = receiver ? " peer=importer" : " peer=exporter";
    if (!engine_check_for(&engine, backend, 0, role)) exit(EXIT_FAILURE);
    exchange(socket, 'R', receiver);
    uint64_t start = now_ns();
    enum { ROUNDS = 16 };
    for (unsigned i = 0; i < 2 * ROUNDS; i++) {
        const int writer = (int)(i & 1) == receiver;
        uint32_t value = 0x7e31a5c0u ^ (i * 0x01020409u);
        VkCommandBuffer cmd = commands[writer];
        uint64_t before = profile ? now_ns() : 0;
        if (!writer && sync_fd) {
            pending += receive_semaphore(&sem, socket);
        } else if (!writer && fence_fd) {
            pending += receive_fence(&fences, socket);
        } else if (!writer) {
            exchange(socket, 'W', 0);
        }
        if (profile && !writer) {
            uint64_t now = now_ns();
            acquire += now - before;
            before = now;
        }
        VK(vkBeginCommandBuffer(cmd, &(VkCommandBufferBeginInfo){
            .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
        }));
        uint64_t begun = profile ? now_ns() : 0;
        if (writer) vkCmdFillBuffer(cmd, buffer, 0, BYTES, value);
        uint64_t filled = profile && writer ? now_ns() : begun;
        VkBufferMemoryBarrier transfer = {
            .sType = VK_STRUCTURE_TYPE_BUFFER_MEMORY_BARRIER, .buffer = buffer, .size = BYTES,
            .srcAccessMask = writer ? VK_ACCESS_TRANSFER_WRITE_BIT : 0,
            .dstAccessMask = writer ? 0 : VK_ACCESS_MEMORY_READ_BIT | VK_ACCESS_MEMORY_WRITE_BIT,
            .srcQueueFamilyIndex = writer ? family : VK_QUEUE_FAMILY_EXTERNAL,
            .dstQueueFamilyIndex = writer ? VK_QUEUE_FAMILY_EXTERNAL : family,
        };
        vkCmdPipelineBarrier(cmd, writer ? VK_PIPELINE_STAGE_TRANSFER_BIT : VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT,
                             writer ? VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT : VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
                             0, 0, NULL, 1, &transfer, 0, NULL);
        if (!writer) {
            // Ownership changes between device queue families. Make
            // the acquired writes visible to host reads separately.
            barrier(cmd, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_ACCESS_MEMORY_WRITE_BIT,
                    VK_PIPELINE_STAGE_HOST_BIT, VK_ACCESS_HOST_READ_BIT);
        }
        uint64_t released = profile ? now_ns() : 0;
        VK(vkEndCommandBuffer(cmd));
        if (profile) {
            uint64_t now = now_ns();
            record[writer] += now - before;
            struct recording_time *r = &times[writer];
            r->begin += begun - before;
            r->fill += filled - begun;
            r->barrier += released - filled;
            r->end += now - released;
            if (now - before > r->max) {
                r->max = now - before;
                r->slowest = i / 2;
            }
            before = now;
        }
        if (writer && fence_fd) {
            send_fence(&fences, socket, queue, cmd, i / 2 + 1);
            // Includes submit, fd export, send, peer ACK and CPU signal.
            if (profile) publish += now_ns() - before;
            continue;
        }
        VkPipelineStageFlags stages = VK_PIPELINE_STAGE_ALL_COMMANDS_BIT;
        VK(vkQueueSubmit(queue, 1, &(VkSubmitInfo){
            .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &cmd,
            .signalSemaphoreCount = sync_fd && writer, .pSignalSemaphores = &sem.signal,
            .waitSemaphoreCount = sync_fd && !writer, .pWaitSemaphores = &sem.wait, .pWaitDstStageMask = &stages,
        }, VK_NULL_HANDLE));
        if (profile) {
            uint64_t now = now_ns();
            submit[writer] += now - before;
            before = now;
        }
        if (writer && sync_fd) {
            int fd = export_semaphore(&sem);
            if (profile) {
                uint64_t now = now_ns();
                publish += now - before;
                before = now;
            }
            transfer_fd(socket, fd);
            if (profile) send += now_ns() - before;
            continue;
        }
        VK(vkQueueWaitIdle(queue));
        if (profile) {
            uint64_t now = now_ns();
            idle[writer] += now - before;
            before = now;
        }
        if (writer) {
            exchange(socket, 'W', 1);
            if (profile) send += now_ns() - before;
        } else {
            verify_fill(mapping, BYTES / sizeof(uint32_t), value, i);
            if (profile) compare_ns += now_ns() - before;
        }
    }
    uint64_t end = now_ns();
    exchange(socket, 'D', !receiver);
    printf("checked shared bytes=%u roundtrip-mean-ns=%" PRIu64 "\n", BYTES, (end - start) / ROUNDS);
    if (profile) {
        printf("CPU mean ns: read-record=%" PRIu64 " write-record=%" PRIu64 " compare=%" PRIu64 "\n",
               record[0] / ROUNDS, record[1] / ROUNDS, compare_ns / ROUNDS);
        for (int w = 0; w < 2; w++) {
            const struct recording_time *r = &times[w];
            printf("%s mean ns: begin=%" PRIu64 " fill=%" PRIu64 " barrier=%" PRIu64
                   " end=%" PRIu64 " max=%" PRIu64 " round=%u\n",
                   w ? "write" : "read", r->begin / ROUNDS, r->fill / ROUNDS, r->barrier / ROUNDS,
                   r->end / ROUNDS, r->max, r->slowest);
        }
        printf("reader mean ns: acquire=%" PRIu64 " submit=%" PRIu64 " idle=%" PRIu64 "\n",
               acquire / ROUNDS, submit[0] / ROUNDS, idle[0] / ROUNDS);
        printf("writer mean ns: submit=%" PRIu64 " idle=%" PRIu64 " publish=%" PRIu64
               " send=%" PRIu64 "\n", submit[1] / ROUNDS, idle[1] / ROUNDS,
               publish / ROUNDS, send / ROUNDS);
    }
    if (sync_fd || fence_fd) {
        VK(vkQueueWaitIdle(queue));
        if (fences.reference) printf("OPAQUE_FD pending fences=%u\n", ROUNDS);
        printf("SYNC_FD imports=%u pending-at-receive=%u\n", ROUNDS, pending);
    }
    if (!engine_check_for(&engine, backend, 1, role)) exit(EXIT_FAILURE);
    if (fence_fd) close_fences(&fences);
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
    enum sharing_mode mode = sharing_mode(3, argv);
    if (mode == SHARED_ABANDON && !strcmp(argv[1], "intel")) {
        fprintf(stderr, "Abandonment tests the Nanami pending submission path\n");
        return EXIT_FAILURE;
    }
    if ((mode == SHARED_MAP || queue_test(mode)) && getenv("NANAMI_CHECK_ENGINE")) {
        fprintf(stderr, "Engine check requires GPU writes from both peers\n");
        return EXIT_FAILURE;
    }
    int pair[2];
    external_require(socketpair(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0, pair) == 0, "socketpair");
    pid_t pid = fork();
    external_require(pid >= 0, "fork");
    int receiver = pid == 0;
    close(pair[!receiver]);
    int ret = render(3, argv, receiver, pair[receiver], 0);
    close(pair[receiver]);
    if (!receiver) {
        reap(pid, mode == SHARED_ABANDON ? ABRUPT_EXIT : EXIT_SUCCESS);
        if (!ret) puts(queue_test(mode)
            ? "PASS cross-process DMA-BUF CPU mappings and SYNC_FD queue completion"
            : mode == SHARED_MAP
            ? "PASS cross-process DMA-BUF CPU mappings"
            : "PASS cross-process DMA-BUF Vulkan queue writes and readback");
    }
    return ret;
}
