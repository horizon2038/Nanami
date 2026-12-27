// Profile copied bytes between distinct host and device-local allocations.
// No claim about the physical memory path follows from the Vulkan flags.
enum { SLOTS = 4, COPIES = 64 };

struct transfer_buffer {
    VkBuffer buffer;
    VkDeviceMemory allocation;
    uint32_t *words;
};

enum transfer_role { UPLOAD, DEVICE_LOCAL, READBACK };

static struct transfer_buffer transfer_buffer(enum transfer_role role) {
    int host = role != DEVICE_LOCAL;
    struct transfer_buffer result = {0};
    VK(vkCreateBuffer(device, &(VkBufferCreateInfo){
        .sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = SLOTS * BYTES,
        .usage = VK_BUFFER_USAGE_TRANSFER_SRC_BIT | VK_BUFFER_USAGE_TRANSFER_DST_BIT,
    }, NULL, &result.buffer));
    VkMemoryRequirements req;
    vkGetBufferMemoryRequirements(device, result.buffer, &req);
    result.allocation = allocate(req, host ? VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
                                            VK_MEMORY_PROPERTY_HOST_COHERENT_BIT
                                          : VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT,
                                 role == READBACK ? VK_MEMORY_PROPERTY_HOST_CACHED_BIT : 0);
    VK(vkBindBufferMemory(device, result.buffer, result.allocation, 0));
    if (host) {
        void *data = NULL;
        VK(vkMapMemory(device, result.allocation, 0, SLOTS * BYTES, 0, &data));
        result.words = data;
    }
    return result;
}

static void release_transfer(struct transfer_buffer buf) {
    if (buf.words)
        vkUnmapMemory(device, buf.allocation);
    vkDestroyBuffer(device, buf.buffer, NULL);
    vkFreeMemory(device, buf.allocation, NULL);
}

static void record_transfer(VkCommandBuffer cmd, VkBuffer src, VkBuffer dst,
                            unsigned slot, int download) {
    VK(vkBeginCommandBuffer(cmd, &(VkCommandBufferBeginInfo){
        .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
    }));
    vkCmdCopyBuffer(cmd, src, dst, 1, &(VkBufferCopy){
        .srcOffset = slot * BYTES, .dstOffset = slot * BYTES, .size = BYTES,
    });
    if (download)
        barrier(cmd, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_ACCESS_TRANSFER_WRITE_BIT,
                VK_PIPELINE_STAGE_HOST_BIT, VK_ACCESS_HOST_READ_BIT);
    VK(vkEndCommandBuffer(cmd));
}

static VkResult wait_point(VkSemaphore sem, uint64_t target, uint64_t timeout) {
    return vkWaitSemaphores(device, &(VkSemaphoreWaitInfo){
        .sType = VK_STRUCTURE_TYPE_SEMAPHORE_WAIT_INFO,
        .semaphoreCount = 1, .pSemaphores = &sem, .pValues = &target,
    }, timeout);
}

struct transfer_time {
    uint64_t total;
    uint64_t submit;
};

// Each slot has its own signal. Vary only the number of VkSubmitInfo
// records per call at fixed depth to isolate the cost of crossing the API.
// The final signal covers all earlier commands in queue order.
static void copy_batch(VkQueue queue, VkSemaphore sem, uint64_t *cursor,
                       VkCommandBuffer *cmds, unsigned depth, unsigned group,
                       int profile, struct transfer_time *time) {
    const VkPipelineStageFlags transfer = VK_PIPELINE_STAGE_TRANSFER_BIT;
    const uint64_t previous = *cursor;
    uint64_t signals[SLOTS];
    VkTimelineSemaphoreSubmitInfo points[SLOTS];
    VkSubmitInfo submits[SLOTS];
    for (unsigned i = 0; i < depth; i++) {
        signals[i] = ++*cursor;
        points[i] = (VkTimelineSemaphoreSubmitInfo){
            .sType = VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO,
            .waitSemaphoreValueCount = 1, .pWaitSemaphoreValues = &previous,
            .signalSemaphoreValueCount = 1, .pSignalSemaphoreValues = &signals[i],
        };
        submits[i] = (VkSubmitInfo){
            .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .pNext = &points[i],
            .waitSemaphoreCount = 1, .pWaitSemaphores = &sem, .pWaitDstStageMask = &transfer,
            .commandBufferCount = 1, .pCommandBuffers = &cmds[i],
            .signalSemaphoreCount = 1, .pSignalSemaphores = &sem,
        };
    }
    uint64_t start = now_ns();
    for (unsigned i = 0; i < depth; i += group)
        VK(vkQueueSubmit(queue, group, &submits[i], VK_NULL_HANDLE));
    uint64_t submitted = profile ? now_ns() : start;
    VK(wait_point(sem, *cursor, UINT64_C(10000000000)));
    uint64_t done = now_ns();
    if (submitted < start || done < submitted) {
        fprintf(stderr, "transfer clock moved backwards\n");
        exit(EXIT_FAILURE);
    }
    time->total += done - start;
    time->submit += submitted - start;
}

static void timeline_transfers(VkQueue queue, uint32_t family, int profile,
                               const char *backend) {
#ifdef __linux__
    struct engine_snapshot engine = {0};
#else
    (void)backend;
#endif
    struct transfer_buffer upload = transfer_buffer(UPLOAD), local = transfer_buffer(DEVICE_LOCAL);
    struct transfer_buffer download = transfer_buffer(READBACK);
    VkCommandPool pool;
    VK(vkCreateCommandPool(device, &(VkCommandPoolCreateInfo){
        .sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, .queueFamilyIndex = family,
    }, NULL, &pool));
    VkCommandBuffer cmds[2 * SLOTS];
    VK(vkAllocateCommandBuffers(device, &(VkCommandBufferAllocateInfo){
        .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = pool,
        .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 2 * SLOTS,
    }, cmds));
    for (unsigned i = 0; i < SLOTS; ++i) {
        record_transfer(cmds[i], upload.buffer, local.buffer, i, 0);
        record_transfer(cmds[SLOTS + i], local.buffer, download.buffer, i, 1);
    }
    uint64_t value = UINT64_C(1) << 40;
    VkSemaphoreTypeCreateInfo type = {
        .sType = VK_STRUCTURE_TYPE_SEMAPHORE_TYPE_CREATE_INFO,
        .semaphoreType = VK_SEMAPHORE_TYPE_TIMELINE, .initialValue = value - 1,
    };
    VkSemaphore sem;
    VK(vkCreateSemaphore(device, &(VkSemaphoreCreateInfo){
        .sType = VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO, .pNext = &type,
    }, NULL, &sem));
    if (wait_point(sem, value, 0) != VK_TIMEOUT) {
        fprintf(stderr, "unsignaled timeline point failed zero-timeout check\n");
        exit(EXIT_FAILURE);
    }
    VK(vkSignalSemaphore(device, &(VkSemaphoreSignalInfo){
        .sType = VK_STRUCTURE_TYPE_SEMAPHORE_SIGNAL_INFO, .semaphore = sem, .value = value,
    }));

    const unsigned order[] = {1, SLOTS, SLOTS, 1};
    for (unsigned pass = 0; pass < 4; ++pass) {
        struct transfer_time up = {0}, down = {0};
        const unsigned depth = profile ? SLOTS : order[pass];
        const unsigned group = profile ? order[pass] : 1;
        for (unsigned batch = 0; batch <= COPIES / depth; ++batch) {
            for (unsigned i = 0; i < depth * BYTES / sizeof(uint32_t); ++i)
                upload.words[i] = i ^ (batch << 20) ^ (pass << 28) ^ 0xa5a5a5a5u;
            memset(download.words, 0, depth * BYTES);
            copy_batch(queue, sem, &value, cmds, depth, group, profile, &up);
            copy_batch(queue, sem, &value, cmds + SLOTS, depth, group, profile, &down);
            if (memcmp(upload.words, download.words, depth * BYTES)) {
                fprintf(stderr, "transfer mismatch pass=%u batch=%u\n", pass, batch);
                exit(EXIT_FAILURE);
            }
            if (!batch) {
                up = down = (struct transfer_time){0}; // Discard warmup.
#ifdef __linux__
                // Resolve the DRM client after its first completed submit.
                if (!pass && !engine_check(&engine, backend, 0)) exit(EXIT_FAILURE);
#endif
            }
        }
        uint64_t reached;
        VK(vkGetSemaphoreCounterValue(device, sem, &reached));
        if (reached != value) {
            fprintf(stderr, "incorrect timeline value %" PRIu64 " expected %" PRIu64 "\n",
                    reached, value);
            exit(EXIT_FAILURE);
        }
        if (!up.total || !down.total) {
            fprintf(stderr, "no measurable transfer interval\n");
            exit(EXIT_FAILURE);
        }
        if (profile)
            printf("PASS transfer depth=%u group=%u bytes=%u up-ns=%" PRIu64 " down-ns=%" PRIu64
                   " up-submit-ns=%" PRIu64 " down-submit-ns=%" PRIu64 " point=%" PRIu64 "\n",
                   depth, group, COPIES * BYTES, up.total, down.total, up.submit, down.submit, value);
        else
            printf("PASS timeline depth=%u bytes=%u up-ns=%" PRIu64 " down-ns=%" PRIu64
                   " point=%" PRIu64 "\n", depth, COPIES * BYTES, up.total, down.total, value);
        // Include submit and wait in effective bandwidth. The two
        // Vulkan memory types may share physical RAM on an iGPU.
        double mib_ns = (double)COPIES * BYTES * 1e9 / (1024 * 1024);
        printf("Effective MiB/s depth=%u group=%u up=%.2f down=%.2f\n",
               depth, group, mib_ns / up.total, mib_ns / down.total);
    }
#ifdef __linux__
    if (!engine_check(&engine, backend, 1)) exit(EXIT_FAILURE);
#endif
    vkDestroySemaphore(device, sem, NULL);
    vkDestroyCommandPool(device, pool, NULL);
    release_transfer(upload);
    release_transfer(local);
    release_transfer(download);
}
