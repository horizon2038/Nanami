// Synchronous FIFO presentation for the private native Venus client.
// Each stream owns its own window binding, images and submission state.
// All methods on that stream require external synchronization.
#include "nanami_surface.h"

enum { MIN_IMAGES = 2, MAX_IMAGES = 3 };
struct present_image {
    struct nn_object image_id, memory_id, copy_id;
    VkCommandBuffer copy;
    VkImage image;
    VkDeviceMemory memory;
    bool acquired;
};
struct platform {
    struct stream *stream;
    VkInstance instance;
    VkPhysicalDevice physical;
    VkDevice device;
    VkQueue queue;
    uint32_t family, memory_type_count;
    bool lost;
    VkCommandPool pool;
    VkBuffer staging;
    VkDeviceSize capacity;
    VkFence copy_done;
    VkExtent2D extent;
    VkSurfaceKHR surface;
    VkSwapchainKHR swapchain;
    uint32_t count, next;
    struct present_image images[MAX_IMAGES];
};

static struct platform *platform_of(const void *handle) {
    if (!handle) return NULL;
    const struct nn_object *object = handle;
    return object->stream ? object->stream->platform : NULL;
}

VkResult vkCreateNanamiSurfaceNNM(VkInstance instance, const VkNanamiSurfaceCreateInfoNNM *info,
                                  const VkAllocationCallbacks *allocator, VkSurfaceKHR *surface) {
    struct platform *p = platform_of(instance);
    if (!p || p->instance != instance || !info || !surface || allocator ||
        info->sType != VK_STRUCTURE_TYPE_NANAMI_SURFACE_CREATE_INFO_NNM ||
        info->flags || info->pNext || !info->extent.width || !info->extent.height ||
        (uint64_t)info->extent.width * info->extent.height > p->capacity / 4)
        return VK_ERROR_INITIALIZATION_FAILED;
    if (p->surface) return VK_ERROR_NATIVE_WINDOW_IN_USE_KHR;
    if (nn_venus_window(p->stream->connection, info->extent.width, info->extent.height))
        return VK_ERROR_SURFACE_LOST_KHR;
    p->extent = info->extent;
    p->surface = (VkSurfaceKHR)&p->surface;
    *surface = p->surface;
    return VK_SUCCESS;
}

void vkDestroySurfaceKHR(VkInstance instance, VkSurfaceKHR surface,
                         const VkAllocationCallbacks *allocator) {
    struct platform *p = platform_of(instance);
    if (p && !allocator && p->instance == instance && surface == p->surface && !p->swapchain)
        p->surface = VK_NULL_HANDLE;
}

static struct platform *physical_surface(VkPhysicalDevice physical, VkSurfaceKHR surface) {
    struct platform *p = platform_of(physical);
    return p && p->physical == physical && surface && p->surface == surface ? p : NULL;
}

VkResult vkGetPhysicalDeviceSurfaceSupportKHR(VkPhysicalDevice physical, uint32_t family,
                                              VkSurfaceKHR surface, VkBool32 *supported) {
    struct platform *p = physical_surface(physical, surface);
    if (!p || !supported) return VK_ERROR_SURFACE_LOST_KHR;
    *supported = family == p->family;
    return VK_SUCCESS;
}

VkResult vkGetPhysicalDeviceSurfaceCapabilitiesKHR(VkPhysicalDevice physical, VkSurfaceKHR surface,
                                                   VkSurfaceCapabilitiesKHR *caps) {
    struct platform *p = physical_surface(physical, surface);
    if (!p || !caps) return VK_ERROR_SURFACE_LOST_KHR;
    *caps = (VkSurfaceCapabilitiesKHR){
        .minImageCount = MIN_IMAGES, .maxImageCount = MAX_IMAGES,
        .currentExtent = p->extent, .minImageExtent = p->extent, .maxImageExtent = p->extent,
        .maxImageArrayLayers = 1, .supportedTransforms = VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR,
        .currentTransform = VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR,
        .supportedCompositeAlpha = VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR,
        .supportedUsageFlags = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT,
    };
    return VK_SUCCESS;
}

static const VkSurfaceFormatKHR bgra = {
    VK_FORMAT_B8G8R8A8_UNORM, VK_COLOR_SPACE_SRGB_NONLINEAR_KHR
};

VkResult vkGetPhysicalDeviceSurfaceFormatsKHR(VkPhysicalDevice physical, VkSurfaceKHR surface,
                                              uint32_t *count, VkSurfaceFormatKHR *formats) {
    if (!physical_surface(physical, surface) || !count) return VK_ERROR_SURFACE_LOST_KHR;
    if (formats && !*count) return VK_INCOMPLETE;
    if (formats) *formats = bgra;
    *count = 1;
    return VK_SUCCESS;
}

VkResult vkGetPhysicalDeviceSurfacePresentModesKHR(VkPhysicalDevice physical, VkSurfaceKHR surface,
                                                   uint32_t *count, VkPresentModeKHR *modes) {
    if (!physical_surface(physical, surface) || !count) return VK_ERROR_SURFACE_LOST_KHR;
    if (modes && !*count) return VK_INCOMPLETE;
    if (modes) *modes = VK_PRESENT_MODE_FIFO_KHR;
    *count = 1;
    return VK_SUCCESS;
}

static bool create_present_image(struct platform *p, VkImageUsageFlags usage,
                                 struct present_image *slot) {
    struct stream *s = p->stream;
    VkImageCreateInfo info = {
        .sType = VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
        .imageType = VK_IMAGE_TYPE_2D, .format = bgra.format,
        .extent = { p->extent.width, p->extent.height, 1 },
        .mipLevels = 1, .arrayLayers = 1, .samples = VK_SAMPLE_COUNT_1_BIT,
        .tiling = VK_IMAGE_TILING_OPTIMAL,
        .usage = usage | VK_IMAGE_USAGE_TRANSFER_SRC_BIT,
        .sharingMode = VK_SHARING_MODE_EXCLUSIVE,
    };
    slot->image_id = (struct nn_object){++s->last_id, s};
    VkImage image = (VkImage)&slot->image_id;
    vn_encode_vkCreateImage(begin(s, true), REPLY, p->device, &info, NULL, &image);
    if (!RESULT(vkCreateImage, p->device, &info, NULL, &image) || !image) return false;
    slot->image = image;

    VkMemoryRequirements req = {0};
    vn_encode_vkGetImageMemoryRequirements(begin(s, true), REPLY, p->device, image, &req);
    if (!CALL(vkGetImageMemoryRequirements, p->device, image, &req)) return false;
    vn_decode_vkGetImageMemoryRequirements_reply(&s->dec, p->device, image, &req);
    if (s->dec.failed || s->dec.available || !req.size || !req.memoryTypeBits) return false;
    VkMemoryAllocateInfo alloc = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
        .allocationSize = req.size, .memoryTypeIndex = (uint32_t)__builtin_ctz(req.memoryTypeBits),
    };
    if (alloc.memoryTypeIndex >= p->memory_type_count) return false;
    slot->memory_id = (struct nn_object){++s->last_id, s};
    VkDeviceMemory memory = (VkDeviceMemory)&slot->memory_id;
    vn_encode_vkAllocateMemory(begin(s, true), REPLY, p->device, &alloc, NULL, &memory);
    if (!RESULT(vkAllocateMemory, p->device, &alloc, NULL, &memory) || !memory) return false;
    slot->memory = memory;
    vn_encode_vkBindImageMemory(begin(s, true), REPLY, p->device, image, memory, 0);
    if (!RESULT(vkBindImageMemory, p->device, image, memory, 0)) return false;

    VkCommandBufferAllocateInfo cmd_info = {
        .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = p->pool,
        .commandBufferCount = 1, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY,
    };
    slot->copy_id = (struct nn_object){++s->last_id, s};
    VkCommandBuffer copy = (VkCommandBuffer)&slot->copy_id;
    vn_encode_vkAllocateCommandBuffers(begin(s, true), REPLY, p->device, &cmd_info, &copy);
    if (!RESULT(vkAllocateCommandBuffers, p->device, &cmd_info, &copy) || !copy) return false;
    slot->copy = copy;
    VkCommandBufferBeginInfo recording = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
    vn_encode_vkBeginCommandBuffer(begin(s, true), REPLY, copy, &recording);
    if (!RESULT(vkBeginCommandBuffer, copy, &recording)) return false;
    struct vn_cs_encoder *enc = begin(s, true);
    // Presentable images are ordinary Vulkan images at the renderer.
    // GENERAL is the internal layout used for the presentation transfer.
    vn_encode_vkCmdCopyImageToBuffer(enc, 0, copy, image, VK_IMAGE_LAYOUT_GENERAL, p->staging, 1,
        &(VkBufferImageCopy){
            .imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1},
            .imageExtent = {p->extent.width, p->extent.height, 1},
        });
    VkMemoryBarrier barrier = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_BARRIER, .srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT,
        .dstAccessMask = VK_ACCESS_HOST_READ_BIT,
    };
    vn_encode_vkCmdPipelineBarrier(enc, 0, copy, VK_PIPELINE_STAGE_TRANSFER_BIT,
        VK_PIPELINE_STAGE_HOST_BIT, 0, 1, &barrier, 0, NULL, 0, NULL);
    vn_encode_vkEndCommandBuffer(enc, REPLY, copy);
    return RESULT(vkEndCommandBuffer, copy);
}

static void release_swapchain(struct platform *p) {
    struct stream *s = p->stream;
    struct vn_cs_encoder *enc = begin(s, false);
    for (unsigned i = 0; i < p->count; ++i) {
        struct present_image *slot = &p->images[i];
        if (slot->copy) vn_encode_vkFreeCommandBuffers(enc, 0, p->device, p->pool, 1, &slot->copy);
        if (slot->image) vn_encode_vkDestroyImage(enc, 0, p->device, slot->image, NULL);
        if (slot->memory) vn_encode_vkFreeMemory(enc, 0, p->device, slot->memory, NULL);
        *slot = (struct present_image){0};
    }
    if (enc->bytes && !execute(s, VK_COMMAND_TYPE_vkFreeMemory_EXT, 0))
        p->lost = true;
    p->count = p->next = 0;
    p->swapchain = VK_NULL_HANDLE;
}

VkResult vkCreateSwapchainKHR(VkDevice device, const VkSwapchainCreateInfoKHR *info,
                              const VkAllocationCallbacks *allocator, VkSwapchainKHR *out) {
    struct platform *p = platform_of(device);
    if (!p || p->device != device || p->lost) return VK_ERROR_DEVICE_LOST;
    if (!info || !out || info->sType != VK_STRUCTURE_TYPE_SWAPCHAIN_CREATE_INFO_KHR ||
        info->pNext || allocator || info->flags || info->oldSwapchain)
        return VK_ERROR_INITIALIZATION_FAILED;
    if (!info->surface || info->surface != p->surface) return VK_ERROR_SURFACE_LOST_KHR;
    if (p->swapchain) return VK_ERROR_NATIVE_WINDOW_IN_USE_KHR;
    VkSurfaceCapabilitiesKHR caps;
    VkResult result = vkGetPhysicalDeviceSurfaceCapabilitiesKHR(p->physical, info->surface, &caps);
    if (result != VK_SUCCESS) return result;
    if (info->imageExtent.width != caps.currentExtent.width ||
        info->imageExtent.height != caps.currentExtent.height) return VK_ERROR_OUT_OF_DATE_KHR;
    if (info->minImageCount < caps.minImageCount || info->minImageCount > caps.maxImageCount ||
        info->imageFormat != bgra.format || info->imageColorSpace != bgra.colorSpace ||
        info->imageArrayLayers != 1 || !info->imageUsage || (info->imageUsage & ~caps.supportedUsageFlags) ||
        info->imageSharingMode != VK_SHARING_MODE_EXCLUSIVE ||
        info->preTransform != caps.currentTransform ||
        info->compositeAlpha != VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR ||
        info->presentMode != VK_PRESENT_MODE_FIFO_KHR) return VK_ERROR_INITIALIZATION_FAILED;
    p->count = info->minImageCount;
    for (unsigned i = 0; i < p->count; ++i) {
        if (!create_present_image(p, info->imageUsage, &p->images[i])) {
            release_swapchain(p);
            return VK_ERROR_DEVICE_LOST;
        }
    }
    p->swapchain = (VkSwapchainKHR)&p->swapchain;
    *out = p->swapchain;
    return VK_SUCCESS;
}

void vkDestroySwapchainKHR(VkDevice device, VkSwapchainKHR chain, const VkAllocationCallbacks *allocator) {
    struct platform *p = platform_of(device);
    if (p && p->device == device && chain && chain == p->swapchain && !allocator)
        release_swapchain(p);
}

VkResult vkGetSwapchainImagesKHR(VkDevice device, VkSwapchainKHR chain,
                                 uint32_t *count, VkImage *images) {
    struct platform *p = platform_of(device);
    if (!p || p->device != device || p->lost) return VK_ERROR_DEVICE_LOST;
    if (!count || !chain || p->swapchain != chain) return VK_ERROR_OUT_OF_DATE_KHR;
    if (!images || *count > p->count) *count = p->count;
    if (images) {
        for (uint32_t i = 0; i < *count; ++i) images[i] = p->images[i].image;
    }
    return *count == p->count ? VK_SUCCESS : VK_INCOMPLETE;
}

VkResult vkQueueSubmit(VkQueue queue, uint32_t count, const VkSubmitInfo *submits, VkFence fence) {
    struct platform *p = platform_of(queue);
    if (!p || p->queue != queue || p->lost) return VK_ERROR_DEVICE_LOST;
    struct stream *s = p->stream;
    if (count && !submits) return VK_ERROR_INITIALIZATION_FAILED;
    for (uint32_t i = 0; i < count; ++i) {
        if (submits[i].sType != VK_STRUCTURE_TYPE_SUBMIT_INFO || submits[i].pNext)
            return VK_ERROR_FEATURE_NOT_PRESENT;
    }
    vn_encode_vkQueueSubmit(begin(s, true), REPLY, queue, count, submits, fence);
    if (s->enc.failed) return VK_ERROR_OUT_OF_HOST_MEMORY;
    if (!CALL(vkQueueSubmit, queue, count, submits, fence)) return VK_ERROR_DEVICE_LOST;
    VkResult result = vn_decode_vkQueueSubmit_reply(&s->dec, queue, count, submits, fence);
    return s->dec.failed || s->dec.available ? VK_ERROR_DEVICE_LOST : result;
}

VkResult vkAcquireNextImageKHR(VkDevice device, VkSwapchainKHR chain, uint64_t timeout,
                              VkSemaphore semaphore, VkFence fence, uint32_t *index) {
    struct platform *p = platform_of(device);
    if (!p || p->device != device || p->lost) return VK_ERROR_DEVICE_LOST;
    if (!chain || chain != p->swapchain) return VK_ERROR_OUT_OF_DATE_KHR;
    if (!index || (!semaphore && !fence)) return VK_ERROR_INITIALIZATION_FAILED;
    // Present completes synchronously. No compositor-owned images remain
    // pending after it returns. An unavailable image is held by this caller.
    for (uint32_t n = 0; n < p->count; ++n) {
        uint32_t i = (p->next + n) % p->count;
        if (p->images[i].acquired) continue;
        VkSubmitInfo signal = {
            .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO,
            .signalSemaphoreCount = semaphore ? 1 : 0,
            .pSignalSemaphores = semaphore ? &semaphore : NULL,
        };
        VkResult rc = vkQueueSubmit(p->queue, 1, &signal, fence);
        if (rc != VK_SUCCESS) return rc;
        p->images[i].acquired = true;
        p->next = (i + 1) % p->count;
        *index = i;
        return VK_SUCCESS;
    }
    return timeout ? VK_TIMEOUT : VK_NOT_READY;
}

VkResult vkQueuePresentKHR(VkQueue queue, const VkPresentInfoKHR *info) {
    struct platform *p = platform_of(queue);
    if (!p || p->queue != queue || p->lost) return VK_ERROR_DEVICE_LOST;
    if (!info || info->sType != VK_STRUCTURE_TYPE_PRESENT_INFO_KHR ||
        info->pNext || info->swapchainCount != 1 || !info->pSwapchains ||
        !info->pImageIndices || (info->waitSemaphoreCount && !info->pWaitSemaphores))
        return VK_ERROR_INITIALIZATION_FAILED;
    uint32_t i = info->pImageIndices[0];
    if (!p->swapchain || info->pSwapchains[0] != p->swapchain || i >= p->count ||
        !p->images[i].acquired) return VK_ERROR_OUT_OF_DATE_KHR;

    VkPipelineStageFlags wait_stages[32];
    if (info->waitSemaphoreCount > sizeof(wait_stages) / sizeof(wait_stages[0]))
        return VK_ERROR_OUT_OF_HOST_MEMORY;
    for (uint32_t n = 0; n < info->waitSemaphoreCount; ++n)
        wait_stages[n] = VK_PIPELINE_STAGE_TRANSFER_BIT;
    VkSubmitInfo submit = {
        .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO,
        .waitSemaphoreCount = info->waitSemaphoreCount, .pWaitSemaphores = info->pWaitSemaphores,
        .pWaitDstStageMask = wait_stages, .commandBufferCount = 1,
        .pCommandBuffers = &p->images[i].copy,
    };
    VkResult result;
    if (!submit_frame(p->stream, p->device, queue, &submit, p->copy_done)) {
        p->lost = true;
        result = VK_ERROR_DEVICE_LOST;
    } else if (nn_venus_present(p->stream->connection, p->extent.width, p->extent.height)) {
        result = VK_ERROR_SURFACE_LOST_KHR;
    } else {
        p->images[i].acquired = false;
        result = VK_SUCCESS;
    }
    if (info->pResults) info->pResults[0] = result;
    return result;
}
