// The native client owns these handles and allocates distinct wire IDs.
// Only a command buffer's owner can free or flush its recording storage.
static struct recording *find_recording(struct platform *p, VkCommandBuffer cmd) {
    if (!p || !cmd) return NULL;
    for (unsigned i = 0; i < MAX_RECORDINGS; ++i) {
        struct recording *r = &p->commands[i];
        if (r->object.id && (VkCommandBuffer)&r->object == cmd) return r;
    }
    return NULL;
}

VkResult vkCreateSemaphore(VkDevice device, const VkSemaphoreCreateInfo *info,
                           const VkAllocationCallbacks *allocator, VkSemaphore *out) {
    struct platform *p = platform_of(device);
    if (!p || p->lost || p->device != device) return VK_ERROR_DEVICE_LOST;
    if (!out || !info || info->sType != VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO ||
        info->flags || info->pNext || allocator) return VK_ERROR_FEATURE_NOT_PRESENT;
    struct stream *s = p->stream;
    *out = VK_NULL_HANDLE;
    for (unsigned i = 0; i < MAX_BINARY_SEMAPHORES; ++i) {
        struct nn_object *object = &p->semaphores[i];
        if (object->id) continue;
        *object = (struct nn_object){++s->last_id, s};
        VkSemaphore semaphore = (VkSemaphore)object;
        vn_encode_vkCreateSemaphore(begin(s, true), REPLY, device, info, NULL, &semaphore);
        VkResult rc = VK_ERROR_DEVICE_LOST;
        if (CALL(vkCreateSemaphore, device, info, NULL, &semaphore)) {
            rc = vn_decode_vkCreateSemaphore_reply(&s->dec, device, info, NULL, &semaphore);
            if (s->dec.failed || s->dec.available || (rc == VK_SUCCESS && !semaphore))
                rc = VK_ERROR_DEVICE_LOST;
        }
        if (rc != VK_SUCCESS) object->id = 0;
        else *out = semaphore;
        return rc;
    }
    return VK_ERROR_OUT_OF_HOST_MEMORY;
}

void vkDestroySemaphore(VkDevice device, VkSemaphore semaphore, const VkAllocationCallbacks *allocator) {
    struct platform *p = platform_of(device);
    if (!p || p->device != device || !semaphore || allocator) return;
    for (unsigned i = 0; i < MAX_BINARY_SEMAPHORES; ++i) {
        struct nn_object *object = &p->semaphores[i];
        if (!object->id || (VkSemaphore)object != semaphore) continue;
        struct stream *s = p->stream;
        vn_encode_vkDestroySemaphore(begin(s, false), 0, device, semaphore, NULL);
        if (!execute(s, VK_COMMAND_TYPE_vkDestroySemaphore_EXT, 0)) p->lost = true;
        object->id = 0;
        return;
    }
}

VkResult vkAllocateCommandBuffers(VkDevice device, const VkCommandBufferAllocateInfo *info,
                                  VkCommandBuffer *out) {
    struct platform *p = platform_of(device);
    if (!p || p->lost || p->device != device) return VK_ERROR_DEVICE_LOST;
    if (!info || info->sType != VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO ||
        info->pNext || !out || !info->commandBufferCount || info->commandPool != p->pool ||
        info->level != VK_COMMAND_BUFFER_LEVEL_PRIMARY) return VK_ERROR_FEATURE_NOT_PRESENT;
    const uint32_t count = info->commandBufferCount;
    for (uint32_t i = 0; i < count; ++i) out[i] = VK_NULL_HANDLE;
    if (count > MAX_RECORDINGS) return VK_ERROR_OUT_OF_POOL_MEMORY;
    struct recording *slots[MAX_RECORDINGS];
    unsigned n = 0;
    for (unsigned i = 0; i < MAX_RECORDINGS && n < count; ++i)
        if (!p->commands[i].object.id) slots[n++] = &p->commands[i];
    if (n != count) return VK_ERROR_OUT_OF_POOL_MEMORY;
    struct stream *s = p->stream;
    for (unsigned i = 0; i < count; ++i) {
        slots[i]->object = (struct nn_object){++s->last_id, s};
        out[i] = (VkCommandBuffer)&slots[i]->object;
    }
    vn_encode_vkAllocateCommandBuffers(begin(s, true), REPLY, device, info, out);
    VkResult rc = VK_ERROR_DEVICE_LOST;
    if (CALL(vkAllocateCommandBuffers, device, info, out)) {
        rc = vn_decode_vkAllocateCommandBuffers_reply(&s->dec, device, info, out);
        if (s->dec.failed || s->dec.available) rc = VK_ERROR_DEVICE_LOST;
        for (unsigned i = 0; i < count; ++i)
            if (rc == VK_SUCCESS && !out[i]) rc = VK_ERROR_DEVICE_LOST;
    }
    if (rc != VK_SUCCESS) {
        for (unsigned i = 0; i < count; ++i) {
            slots[i]->object.id = 0;
            out[i] = VK_NULL_HANDLE;
        }
    }
    return rc;
}

void vkFreeCommandBuffers(VkDevice device, VkCommandPool pool, uint32_t count,
                          const VkCommandBuffer *buffers) {
    struct platform *p = platform_of(device);
    if (!p || p->device != device || p->pool != pool || !buffers || !count) return;
    VkCommandBuffer live[MAX_RECORDINGS];
    unsigned n = 0;
    for (uint32_t i = 0; i < count; ++i) {
        if (!buffers[i]) continue;
        if (!find_recording(p, buffers[i]) || n == MAX_RECORDINGS) return;
        for (unsigned j = 0; j < n; ++j) if (live[j] == buffers[i]) return;
        live[n++] = buffers[i];
    }
    if (!n) return;
    struct stream *s = p->stream;
    vn_encode_vkFreeCommandBuffers(begin(s, false), 0, device, pool, n, live);
    if (!execute(s, VK_COMMAND_TYPE_vkFreeCommandBuffers_EXT, 0)) p->lost = true;
    for (unsigned i = 0; i < n; ++i) {
        struct recording *r = find_recording(p, live[i]);
        r->recording = r->executable = false;
        r->object.id = 0;
    }
}

VkResult vkBeginCommandBuffer(VkCommandBuffer cmd, const VkCommandBufferBeginInfo *info) {
    struct platform *p = platform_of(cmd);
    struct recording *r = find_recording(p, cmd);
    if (!r || p->lost) return VK_ERROR_DEVICE_LOST;
    if (!info || info->sType != VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO ||
        info->pNext || info->pInheritanceInfo || r->recording)
        return VK_ERROR_INITIALIZATION_FAILED;
    struct stream *s = p->stream;
    vn_encode_vkBeginCommandBuffer(begin(s, true), REPLY, cmd, info);
    if (!CALL(vkBeginCommandBuffer, cmd, info)) return VK_ERROR_DEVICE_LOST;
    VkResult rc = vn_decode_vkBeginCommandBuffer_reply(&s->dec, cmd, info);
    if (s->dec.failed || s->dec.available) return VK_ERROR_DEVICE_LOST;
    if (rc != VK_SUCCESS) return rc;
    r->enc = (struct vn_cs_encoder){(uint8_t *)r->data, sizeof(r->data), 0, false};
    r->recording = true;
    r->executable = false;
    return VK_SUCCESS;
}

static struct vn_cs_encoder *reserve_command(VkCommandBuffer cmd, size_t bytes) {
    struct platform *p = platform_of(cmd);
    struct recording *r = find_recording(p, cmd);
    if (!r || p->lost || !r->recording || r->enc.failed) return NULL;
    if (bytes > r->enc.capacity) {
        r->enc.failed = true;
        return NULL;
    }
    if (bytes > r->enc.capacity - r->enc.bytes) {
        struct stream *s = p->stream;
        vn_cs_encoder_write(begin(s, false), r->enc.bytes, r->data, r->enc.bytes);
        if (!execute(s, VK_COMMAND_TYPE_vkBeginCommandBuffer_EXT, 0)) {
            p->lost = true;
            return NULL;
        }
        r->enc.bytes = 0;
    }
    return &r->enc;
}

VkResult vkEndCommandBuffer(VkCommandBuffer cmd) {
    struct platform *p = platform_of(cmd);
    struct recording *r = find_recording(p, cmd);
    if (!r || p->lost) return VK_ERROR_DEVICE_LOST;
    if (!r->recording) return VK_ERROR_INITIALIZATION_FAILED;
    r->recording = false;
    if (r->enc.failed) return VK_ERROR_OUT_OF_HOST_MEMORY;
    struct stream *s = p->stream;
    struct vn_cs_encoder *enc = begin(s, true);
    vn_cs_encoder_write(enc, r->enc.bytes, r->data, r->enc.bytes);
    vn_encode_vkEndCommandBuffer(enc, REPLY, cmd);
    if (!CALL(vkEndCommandBuffer, cmd)) return VK_ERROR_DEVICE_LOST;
    VkResult result = vn_decode_vkEndCommandBuffer_reply(&s->dec, cmd);
    if (s->dec.failed || s->dec.available) return VK_ERROR_DEVICE_LOST;
    r->executable = result == VK_SUCCESS;
    return result;
}

void vkCmdCopyImage(VkCommandBuffer cmd, VkImage src, VkImageLayout src_layout,
                    VkImage dst, VkImageLayout dst_layout, uint32_t count, const VkImageCopy *regions) {
    size_t bytes = vn_sizeof_vkCmdCopyImage(cmd, src, src_layout, dst, dst_layout, count, regions);
    struct vn_cs_encoder *enc = reserve_command(cmd, bytes);
    if (enc) vn_encode_vkCmdCopyImage(enc, 0, cmd, src, src_layout, dst, dst_layout, count, regions);
}

void vkCmdPipelineBarrier(VkCommandBuffer cmd, VkPipelineStageFlags src, VkPipelineStageFlags dst,
                          VkDependencyFlags flags, uint32_t memory_count, const VkMemoryBarrier *memory,
                          uint32_t buffer_count, const VkBufferMemoryBarrier *buffers,
                          uint32_t image_count, const VkImageMemoryBarrier *images) {
    // Only the renderer uses GENERAL. Applications use the standard
    // presentation layout on images they obtained from the swapchain.
    VkImageMemoryBarrier translated[8];
    if (image_count > sizeof(translated) / sizeof(translated[0])) {
        reserve_command(cmd, SIZE_MAX);
        return;
    }
    for (uint32_t i = 0; i < image_count; ++i) {
        translated[i] = images[i];
        if (images[i].oldLayout == VK_IMAGE_LAYOUT_PRESENT_SRC_KHR)
            translated[i].oldLayout = VK_IMAGE_LAYOUT_GENERAL;
        if (images[i].newLayout == VK_IMAGE_LAYOUT_PRESENT_SRC_KHR)
            translated[i].newLayout = VK_IMAGE_LAYOUT_GENERAL;
    }
    const VkImageMemoryBarrier *barriers = image_count ? translated : NULL;
    size_t bytes = vn_sizeof_vkCmdPipelineBarrier(cmd, src, dst, flags,
        memory_count, memory, buffer_count, buffers, image_count, barriers);
    struct vn_cs_encoder *enc = reserve_command(cmd, bytes);
    if (enc) vn_encode_vkCmdPipelineBarrier(enc, 0, cmd, src, dst, flags,
        memory_count, memory, buffer_count, buffers, image_count, barriers);
}

void vkCmdClearColorImage(VkCommandBuffer cmd, VkImage image, VkImageLayout layout,
                          const VkClearColorValue *color, uint32_t count,
                          const VkImageSubresourceRange *ranges) {
    size_t bytes = vn_sizeof_vkCmdClearColorImage(cmd, image, layout, color, count, ranges);
    struct vn_cs_encoder *enc = reserve_command(cmd, bytes);
    if (enc) vn_encode_vkCmdClearColorImage(enc, 0, cmd, image, layout, color, count, ranges);
}
