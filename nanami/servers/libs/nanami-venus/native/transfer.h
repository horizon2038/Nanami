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

static int with_device(struct stream *s, struct nn_venus_device *session,
                       struct staging_memory staging, nn_venus_application app_fn, void *data) {
    VkInstance instance = session->instance;
    VkPhysicalDevice physical = session->physical;
    if (!choose_family(s, physical, &session->family)) return 12;
    const float priority = 1.0f;
    VkDeviceQueueCreateInfo q = {
        .sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
        .queueFamilyIndex = session->family, .queueCount = 1, .pQueuePriorities = &priority,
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
        .queueFamilyIndex = session->family,
    };
    HANDLE(VkQueue, queue);
    vn_encode_vkGetDeviceQueue2(begin(s,true), REPLY, device, &get, &queue);
    if (!CALL(vkGetDeviceQueue2, device, &get, &queue)) return 14;
    vn_decode_vkGetDeviceQueue2_reply(&s->dec, device, &get, &queue);
    if (!queue || s->dec.failed || s->dec.available) return 14;

    const VkPhysicalDeviceMemoryProperties *properties = session->memory;
    enum { PAGE_BYTES = 4096 };
    const VkExternalMemoryBufferCreateInfo external = {
        .sType = VK_STRUCTURE_TYPE_EXTERNAL_MEMORY_BUFFER_CREATE_INFO,
        .handleTypes = staging.handles,
    };
    VkBufferCreateInfo buffer_info = {
        .sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = session->capacity,
        .pNext = staging.handles ? &external : NULL,
        .usage = NN_STAGING_USAGE,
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
    const VkMemoryDedicatedAllocateInfo dedicated = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_DEDICATED_ALLOCATE_INFO, .buffer = buffer,
    };
    VkMemoryAllocateInfo alloc = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
        .pNext = staging.dedicated ? &dedicated : NULL,
        .allocationSize = (req.size + PAGE_BYTES - 1) & ~(VkDeviceSize)(PAGE_BYTES - 1),
    };
    if (staging.dedicated && req.size != alloc.allocationSize) return 17;
    while (alloc.memoryTypeIndex < properties->memoryTypeCount) {
        unsigned i = alloc.memoryTypeIndex;
        if ((req.memoryTypeBits & (1u << i)) &&
            (properties->memoryTypes[i].propertyFlags & mask) == mask) break;
        ++alloc.memoryTypeIndex;
    }
    if (alloc.memoryTypeIndex == properties->memoryTypeCount) return 18;
    HANDLE(VkDeviceMemory, memory);
    CHECK(19, vkAllocateMemory, device, &alloc, NULL, &memory);
    if (!memory) return 19;
    CHECK(20, vkBindBufferMemory, device, buffer, memory, 0);
    uint64_t start = nn_venus_clock_ns(s->connection);
    if (nn_venus_map(s->connection, memory_id.id, alloc.allocationSize)) return 21;
    uint64_t finish = nn_venus_clock_ns(s->connection);
    if (!start || finish <= start) return 21;
    session->map_ns = finish - start;
    VkCommandPoolCreateInfo pool_info = {
        .sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, .queueFamilyIndex = session->family,
        .flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT,
    };
    HANDLE(VkCommandPool, pool);
    CHECK(23, vkCreateCommandPool, device, &pool_info, NULL, &pool);
    if (!pool) return 23;
    HANDLE(VkFence, fence);
    VkFenceCreateInfo fence_info = {.sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO};
    CHECK(27, vkCreateFence, device, &fence_info, NULL, &fence);
    if (!fence) return 27;
    struct platform platform = {
        .stream = s, .instance = instance, .physical = physical,
        .device = device, .queue = queue, .family = session->family,
        .memory_type_count = properties->memoryTypeCount,
        .pool = pool, .staging = buffer, .capacity = buffer_info.size, .copy_done = fence,
    };
    s->platform = &platform;
    session->device = device;
    session->queue = queue;
    session->pool = pool;
    session->staging = buffer;
    int result = app_fn(session, data);
    if (platform.swapchain && !platform.lost) release_swapchain(&platform);
    s->platform = NULL;
    struct vn_cs_encoder *enc = begin(s, false);
    vn_encode_vkDestroyFence(enc, 0, device, fence, NULL);
    vn_encode_vkDestroyCommandPool(enc, 0, device, pool, NULL);
    vn_encode_vkDestroyBuffer(enc, 0, device, buffer, NULL);
    vn_encode_vkFreeMemory(enc, 0, device, memory, NULL);
    vn_encode_vkDestroyDevice(enc, 0, device, NULL);
    return execute(s, VK_COMMAND_TYPE_vkDestroyDevice_EXT, 0) ? result : 31;
}
