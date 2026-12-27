// Exercise local command recording, promotion to shared command streams,
// and repeated pool and buffer resets. GPU data checks are independent of
// how the implementation chooses to transport each command.
static void record_commands(VkQueue queue, uint32_t family, const char *backend) {
#ifdef __linux__
    struct engine_snapshot engine = {0};
#else
    (void)backend;
#endif
    const unsigned sizes[] = {4, 4, 4096, 8192, 4, 65536, BYTES, 4};
    struct transfer_buffer target = transfer_buffer(READBACK);
    uint32_t *input = malloc(BYTES);
    if (!input) exit(EXIT_FAILURE);

    VkCommandPool pool;
    VK(vkCreateCommandPool(device, &(VkCommandPoolCreateInfo){
        .sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, .queueFamilyIndex = family,
        .flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT,
    }, NULL, &pool));
    VkCommandBuffer cmds[2];
    VK(vkAllocateCommandBuffers(device, &(VkCommandBufferAllocateInfo){
        .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = pool,
        .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 2,
    }, cmds));

    // Reuse one command buffer. Keep a second small one across a pool
    // reset so the direct-record state is reset independently as well.
    enum { CASES = sizeof(sizes) / sizeof(sizes[0]), REPEATS = 512 };
    uint64_t recording = 0, finishing = 0, longest = 0;
    for (unsigned i = 0; i < CASES + REPEATS; i++) {
#ifdef __linux__
        // Sample around the sustained run, outside both timed intervals.
        if (i == CASES && !engine_check(&engine, backend, 0)) exit(EXIT_FAILURE);
#endif
        // Run beyond the lifetime of the first pooled allocation. Each
        // repetition uses an indirect stream with a distinct pattern.
        const uint32_t bytes = i < CASES ? sizes[i] : 8192;
        const uint32_t tag = 0xb0de0000u ^ i;
        const unsigned small = i == 1 || i == 7;
        VkCommandBuffer cmd = cmds[small];
        if (i == 4) VK(vkResetCommandPool(device, pool, VK_COMMAND_POOL_RESET_RELEASE_RESOURCES_BIT));
        if (i == 2 || i == 6) VK(vkResetCommandBuffer(cmd, VK_COMMAND_BUFFER_RESET_RELEASE_RESOURCES_BIT));
        for (unsigned j = 0; j < bytes / 4; j++) input[j] = tag ^ (j * 104729u);
        uint64_t start = now_ns();
        VK(vkBeginCommandBuffer(cmd, &(VkCommandBufferBeginInfo){
            .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
        }));
        // The marker precedes a potentially large update. It must remain
        // present when earlier commands move into shared storage.
        vkCmdFillBuffer(cmd, target.buffer, bytes, 4, tag);
        for (unsigned offset = 0; offset < bytes; offset += 65536) {
            unsigned chunk = bytes - offset;
            if (chunk > 65536) chunk = 65536;
            vkCmdUpdateBuffer(cmd, target.buffer, offset, chunk, input + offset / 4);
        }
        vkCmdPipelineBarrier(cmd, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_HOST_BIT,
                             0, 1, &(VkMemoryBarrier){
                                 .sType = VK_STRUCTURE_TYPE_MEMORY_BARRIER,
                                 .srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT,
                                 .dstAccessMask = VK_ACCESS_HOST_READ_BIT,
                             }, 0, NULL, 0, NULL);
        VK(vkEndCommandBuffer(cmd));
        uint64_t recorded = now_ns();
        // Source contents are consumed by vkCmdUpdateBuffer at record time.
        memset(input, 0, bytes);
        VK(vkQueueSubmit(queue, 1, &(VkSubmitInfo){
            .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO,
            .commandBufferCount = 1, .pCommandBuffers = &cmd,
        }, VK_NULL_HANDLE));
        VK(vkQueueWaitIdle(queue));
        uint64_t retired = now_ns();
        for (unsigned j = 0; j <= bytes / 4; j++) {
            uint32_t expected = j == bytes / 4 ? tag : tag ^ (j * 104729u);
            if (target.words[j] != expected) {
                fprintf(stderr, "record pass %u word %u expected %#x got %#x\n",
                        i, j, expected, target.words[j]);
                exit(EXIT_FAILURE);
            }
        }
        if (i < CASES) {
            printf("PASS record pass=%u bytes=%u record-ns=%" PRIu64 " finish-ns=%" PRIu64 "\n",
                   i, bytes, recorded - start, retired - recorded);
        } else {
            recording += recorded - start;
            finishing += retired - recorded;
            if (recorded - start > longest) longest = recorded - start;
        }
    }
#ifdef __linux__
    if (!engine_check(&engine, backend, 1)) exit(EXIT_FAILURE);
#endif
    printf("PASS sustained n=%u record-ns=%" PRIu64 " finish-ns=%" PRIu64 " max-record-ns=%" PRIu64 "\n",
           (unsigned)REPEATS, recording / REPEATS, finishing / REPEATS, longest);
    vkDestroyCommandPool(device, pool, NULL);
    release_transfer(target);
    free(input);
}
