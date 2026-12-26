// Select a queue supporting the graphics and compute workloads. Query the
// actual array length before asking the generated codec to decode the list.
static bool choose_family(struct stream *s, VkPhysicalDevice physical, uint32_t *index) {
    enum { reply_capacity = sizeof(s->snapshot) };
    VkQueueFamilyProperties families[reply_capacity / sizeof(VkQueueFamilyProperties)] = {0};
    uint32_t count = 0;
    vn_encode_vkGetPhysicalDeviceQueueFamilyProperties(begin(s,true), REPLY, physical, &count, NULL);
    if (!CALL(vkGetPhysicalDeviceQueueFamilyProperties, physical, &count, NULL) ||
        s->snapshot[4] || s->snapshot[5]) return false;
    vn_decode_vkGetPhysicalDeviceQueueFamilyProperties_reply(&s->dec, physical, &count, NULL);
    if (s->dec.failed || s->dec.available || !count || count > sizeof(families)/sizeof(families[0]))
        return false;
    vn_encode_vkGetPhysicalDeviceQueueFamilyProperties(begin(s,true), REPLY, physical, &count, families);
    if (!CALL(vkGetPhysicalDeviceQueueFamilyProperties, physical, &count, families) ||
        s->snapshot[3] != count || s->snapshot[4] != count || s->snapshot[5]) return false;
    vn_decode_vkGetPhysicalDeviceQueueFamilyProperties_reply(&s->dec, physical, &count, families);
    if (s->dec.failed || s->dec.available) return false;
    const VkQueueFlags needed = VK_QUEUE_GRAPHICS_BIT | VK_QUEUE_COMPUTE_BIT;
    for (uint32_t i = 0; i < count; ++i) {
        if (families[i].queueCount && (families[i].queueFlags & needed) == needed) {
            *index = i;
            return true;
        }
    }
    return false;
}

static int transfer(struct stream *s, VkInstance instance, VkPhysicalDevice physical, struct nn_report *report) {
    if (!choose_family(s, physical, &report->family)) return 12;
    const float priority = 1.0f;
    VkDeviceQueueCreateInfo q = {
        .sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
        .queueFamilyIndex = report->family, .queueCount = 1, .pQueuePriorities = &priority,
    };
    VkDeviceCreateInfo create = {
        .sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
        .queueCreateInfoCount = 1, .pQueueCreateInfos = &q,
    };
    HANDLE(VkDevice, device);
    CHECK(13, vkCreateDevice, physical, &create, NULL, &device);
    if (!device) return 13;
    VkDeviceQueueTimelineInfoMESA timeline = {
        .sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_TIMELINE_INFO_MESA, .ringIdx = 1,
    };
    VkDeviceQueueInfo2 get = {
        .sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_INFO_2, .pNext = &timeline,
        .queueFamilyIndex = report->family,
    };
    HANDLE(VkQueue, queue);
    vn_encode_vkGetDeviceQueue2(begin(s,true), REPLY, device, &get, &queue);
    if (!CALL(vkGetDeviceQueue2, device, &get, &queue)) return 14;
    vn_decode_vkGetDeviceQueue2_reply(&s->dec, device, &get, &queue);
    if (!queue || s->dec.failed || s->dec.available) return 14;

    VkPhysicalDeviceMemoryProperties properties = {0};
    vn_encode_vkGetPhysicalDeviceMemoryProperties(begin(s,true), REPLY, physical, &properties);
    if (!CALL(vkGetPhysicalDeviceMemoryProperties, physical, &properties)) return 15;
    vn_decode_vkGetPhysicalDeviceMemoryProperties_reply(&s->dec, physical, &properties);
    if (s->dec.failed || s->dec.available || properties.memoryTypeCount > VK_MAX_MEMORY_TYPES)
        return 15;

    enum { PAGE_BYTES = 4096, PAGES = 16, WORDS = PAGE_BYTES / sizeof(uint32_t) };
    VkBufferCreateInfo buffer_info = {
        .sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = FRAME_BYTES,
        .usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT | VK_BUFFER_USAGE_STORAGE_BUFFER_BIT,
        .sharingMode = VK_SHARING_MODE_EXCLUSIVE,
    };
    HANDLE(VkBuffer, buffer);
    CHECK(16, vkCreateBuffer, device, &buffer_info, NULL, &buffer);
    if (!buffer) return 16;
    VkMemoryRequirements req = {0};
    vn_encode_vkGetBufferMemoryRequirements(begin(s,true), REPLY, device, buffer, &req);
    if (!CALL(vkGetBufferMemoryRequirements, device, buffer, &req)) return 17;
    vn_decode_vkGetBufferMemoryRequirements_reply(&s->dec, device, buffer, &req);
    if (s->dec.failed || s->dec.available || req.size < buffer_info.size ||
        req.size > UINT64_MAX - (PAGE_BYTES - 1)) return 17;
    const VkMemoryPropertyFlags mask =
        VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
    VkMemoryAllocateInfo alloc = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
        .allocationSize = (req.size + PAGE_BYTES - 1) & ~(VkDeviceSize)(PAGE_BYTES - 1),
    };
    while (alloc.memoryTypeIndex < properties.memoryTypeCount) {
        unsigned i = alloc.memoryTypeIndex;
        if ((req.memoryTypeBits & (1u << i)) &&
            (properties.memoryTypes[i].propertyFlags & mask) == mask) break;
        ++alloc.memoryTypeIndex;
    }
    if (alloc.memoryTypeIndex == properties.memoryTypeCount) return 18;
    HANDLE(VkDeviceMemory, memory);
    CHECK(19, vkAllocateMemory, device, &alloc, NULL, &memory);
    if (!memory) return 19;
    CHECK(20, vkBindBufferMemory, device, buffer, memory, 0);
    uint64_t start = nn_venus_clock_ns(s->connection);
    if (nn_venus_map(s->connection, memory_id.id, alloc.allocationSize)) return 21;
    uint64_t finish = nn_venus_clock_ns(s->connection);
    if (!start || finish <= start) return 21;
    report->map_ns = finish - start;
    for (unsigned i = 0; i < PAGES; ++i) {
        volatile uint32_t *data = nn_venus_page(s->connection, i);
        if (!data) return 22;
        for (unsigned j = 0; j < WORDS; ++j) data[j] = 0;
    }

    VkCommandPoolCreateInfo pool_info = {
        .sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, .queueFamilyIndex = report->family,
    };
    HANDLE(VkCommandPool, pool);
    CHECK(23, vkCreateCommandPool, device, &pool_info, NULL, &pool);
    if (!pool) return 23;
    VkCommandBufferAllocateInfo cmd_info = {
        .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = pool,
        .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 1,
    };
    HANDLE(VkCommandBuffer, cmd);
    CHECK(24, vkAllocateCommandBuffers, device, &cmd_info, &cmd);
    if (!cmd) return 24;
    VkCommandBufferBeginInfo recording = {
        .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
        .flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT,
    };
    CHECK(25, vkBeginCommandBuffer, cmd, &recording);
    struct vn_cs_encoder *enc = begin(s, true);
    const uint32_t pattern = 0x739af124;
    // A distinct pattern per page detects swapped and repeated aliases.
    for (unsigned i = 0; i < PAGES; ++i)
        vn_encode_vkCmdFillBuffer(enc, 0, cmd, buffer, i * PAGE_BYTES, PAGE_BYTES, pattern ^ i);
    VkMemoryBarrier barrier = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_BARRIER,
        .srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT, .dstAccessMask = VK_ACCESS_HOST_READ_BIT,
    };
    vn_encode_vkCmdPipelineBarrier(enc, 0, cmd, VK_PIPELINE_STAGE_TRANSFER_BIT,
        VK_PIPELINE_STAGE_HOST_BIT, 0, 1, &barrier, 0, NULL, 0, NULL);
    vn_encode_vkEndCommandBuffer(enc, REPLY, cmd);
    if (!RESULT(vkEndCommandBuffer, cmd)) return 26;

    HANDLE(VkFence, fence);
    VkFenceCreateInfo fence_info = {.sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO};
    CHECK(27, vkCreateFence, device, &fence_info, NULL, &fence);
    if (!fence) return 27;
    VkSubmitInfo submit = {
        .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &cmd,
    };
    start = nn_venus_clock_ns(s->connection);
    CHECK(28, vkQueueSubmit, queue, 1, &submit, fence);
    CHECK(29, vkWaitForFences, device, 1, &fence, VK_TRUE, 5000000000ull);
    finish = nn_venus_clock_ns(s->connection);
    if (!start || finish <= start) return 29;
    report->submit_ns = finish - start;
    for (unsigned i = 0; i < PAGES; ++i) {
        volatile uint32_t *data = nn_venus_page(s->connection, i);
        for (unsigned j = 0; j < WORDS; ++j) {
            if (data[j] != (pattern ^ i)) return 30;
            report->verified += sizeof(*data);
        }
    }

    struct platform platform = {
        .stream = s, .instance = instance, .physical = physical,
        .device = device, .queue = queue, .family = report->family,
        .memory_type_count = properties.memoryTypeCount,
        .pool = pool, .staging = buffer, .capacity = buffer_info.size, .copy_done = fence,
    };
    s->platform = &platform;
    int result = render_frames(s, report, device, &properties, queue, buffer, pool, fence);
    s->platform = NULL;
    if (result) return result;

    enc = begin(s, false);
    vn_encode_vkDestroyFence(enc, 0, device, fence, NULL);
    vn_encode_vkDestroyCommandPool(enc, 0, device, pool, NULL);
    vn_encode_vkDestroyBuffer(enc, 0, device, buffer, NULL);
    vn_encode_vkFreeMemory(enc, 0, device, memory, NULL);
    vn_encode_vkDestroyDevice(enc, 0, device, NULL);
    return execute(s, VK_COMMAND_TYPE_vkDestroyDevice_EXT, 0) ? 0 : 31;
}
