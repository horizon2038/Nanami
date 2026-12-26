// Exercise two real renderer images twice each. Image release follows the
// presentation fence and the synchronous copy into the native window.
static int present_frames(struct stream *s, struct nn_report *report, VkImage source) {
    struct platform *p = s->platform;
    VkDevice device = p->device;
    VkNanamiSurfaceCreateInfoNNM window = {
        .sType = VK_STRUCTURE_TYPE_NANAMI_SURFACE_CREATE_INFO_NNM,
        .extent = {SIDE, SIDE},
    };
    VkSurfaceKHR surface;
    if (vkCreateNanamiSurfaceNNM(p->instance, &window, NULL, &surface) != VK_SUCCESS) return 57;
    VkBool32 support;
    VkSurfaceCapabilitiesKHR caps;
    VkSurfaceFormatKHR format;
    VkPresentModeKHR mode;
    uint32_t count = 1;
    if (vkGetPhysicalDeviceSurfaceSupportKHR(p->physical, p->family, surface, &support) ||
        !support || vkGetPhysicalDeviceSurfaceCapabilitiesKHR(p->physical, surface, &caps) ||
        vkGetPhysicalDeviceSurfaceFormatsKHR(p->physical, surface, &count, &format) ||
        !count || vkGetPhysicalDeviceSurfacePresentModesKHR(p->physical, surface, &count, &mode) ||
        !count || caps.minImageCount != 2) return 58;
    VkSwapchainCreateInfoKHR info = {
        .sType = VK_STRUCTURE_TYPE_SWAPCHAIN_CREATE_INFO_KHR, .surface = surface,
        .minImageCount = caps.minImageCount, .imageFormat = format.format,
        .imageColorSpace = format.colorSpace, .imageExtent = caps.currentExtent,
        .imageArrayLayers = 1, .imageUsage = VK_IMAGE_USAGE_TRANSFER_DST_BIT,
        .imageSharingMode = VK_SHARING_MODE_EXCLUSIVE, .preTransform = caps.currentTransform,
        .compositeAlpha = VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR, .presentMode = mode,
        .clipped = VK_TRUE,
    };
    VkSwapchainKHR chain;
    --info.imageExtent.width;
    if (vkCreateSwapchainKHR(device, &info, NULL, &chain) != VK_ERROR_OUT_OF_DATE_KHR) return 59;
    ++info.imageExtent.width;
    if (vkCreateSwapchainKHR(device, &info, NULL, &chain) != VK_SUCCESS) return 60;
    VkImage images[2];
    if (vkGetSwapchainImagesKHR(device, chain, &report->images, NULL) || report->images != 2 ||
        vkGetSwapchainImagesKHR(device, chain, &count, images) != VK_INCOMPLETE || count != 1 ||
        vkGetSwapchainImagesKHR(device, chain, &report->images, images) ||
        !images[0] || !images[1] || images[0] == images[1]) return 61;

    VkSemaphoreCreateInfo sem_info = {.sType = VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO};
    HANDLE(VkSemaphore, acquired);
    HANDLE(VkSemaphore, rendered);
    CHECK(62, vkCreateSemaphore, device, &sem_info, NULL, &acquired);
    CHECK(63, vkCreateSemaphore, device, &sem_info, NULL, &rendered);
    if (!acquired || !rendered) return 64;

    struct nn_object ids[2] = {{++s->last_id, s}, {0}};
    ids[1] = (struct nn_object){++s->last_id, s};
    VkCommandBuffer cmds[] = {(VkCommandBuffer)&ids[0], (VkCommandBuffer)&ids[1]};
    VkCommandBufferAllocateInfo allocation = {
        .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = p->pool,
        .commandBufferCount = 2, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY,
    };
    CHECK(65, vkAllocateCommandBuffers, device, &allocation, cmds);
    if (!cmds[0] || !cmds[1]) return 65;
    VkCommandBufferBeginInfo recording = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
    for (unsigned i = 0; i < report->images; ++i) {
        VkCommandBuffer cmd = cmds[i];
        CHECK(66, vkBeginCommandBuffer, cmd, &recording);
        struct vn_cs_encoder *enc = begin(s, true);
        VkImageMemoryBarrier barrier = {
            .sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER, .image = images[i],
            .oldLayout = VK_IMAGE_LAYOUT_UNDEFINED, .newLayout = VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
            .srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED, .dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED,
            .dstAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT,
            .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1},
        };
        vn_encode_vkCmdPipelineBarrier(enc, 0, cmd, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT,
            VK_PIPELINE_STAGE_TRANSFER_BIT, 0, 0, NULL, 0, NULL, 1, &barrier);
        vn_encode_vkCmdCopyImage(enc, 0, cmd, source, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
            images[i], VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 1, &(VkImageCopy){
                .srcSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1},
                .dstSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, .extent = {SIDE, SIDE, 1},
            });
        barrier.oldLayout = barrier.newLayout;
        barrier.newLayout = VK_IMAGE_LAYOUT_GENERAL;
        barrier.srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT;
        barrier.dstAccessMask = VK_ACCESS_TRANSFER_READ_BIT;
        vn_encode_vkCmdPipelineBarrier(enc, 0, cmd, VK_PIPELINE_STAGE_TRANSFER_BIT,
            VK_PIPELINE_STAGE_TRANSFER_BIT, 0, 0, NULL, 0, NULL, 1, &barrier);
        vn_encode_vkEndCommandBuffer(enc, REPLY, cmd);
        if (!RESULT(vkEndCommandBuffer, cmd)) return 67;
    }

    uint32_t visits[2] = {0};
    for (unsigned i = 0; i < 4; ++i) {
        uint32_t index;
        const uint64_t start = nn_venus_clock_ns(s->connection);
        if (vkAcquireNextImageKHR(device, chain, 0, acquired, VK_NULL_HANDLE, &index) != VK_SUCCESS ||
            index >= report->images) return 68;
        VkPipelineStageFlags stage = VK_PIPELINE_STAGE_TRANSFER_BIT;
        VkSubmitInfo submit = {
            .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &cmds[index],
            .waitSemaphoreCount = 1, .pWaitSemaphores = &acquired, .pWaitDstStageMask = &stage,
            .signalSemaphoreCount = 1, .pSignalSemaphores = &rendered,
        };
        if (vkQueueSubmit(p->queue, 1, &submit, VK_NULL_HANDLE) != VK_SUCCESS) return 69;
        VkResult status = VK_NOT_READY;
        VkPresentInfoKHR present = {
            .sType = VK_STRUCTURE_TYPE_PRESENT_INFO_KHR,
            .waitSemaphoreCount = 1, .pWaitSemaphores = &rendered,
            .swapchainCount = 1, .pSwapchains = &chain, .pImageIndices = &index, .pResults = &status,
        };
        if (vkQueuePresentKHR(p->queue, &present) != VK_SUCCESS || status != VK_SUCCESS) return 70;
        const uint64_t end = nn_venus_clock_ns(s->connection);
        if (!start || end <= start) return 71;
        report->present_ns += end - start;
        ++visits[index];
        ++report->presented;
        if (vkQueuePresentKHR(p->queue, &present) != VK_ERROR_OUT_OF_DATE_KHR) return 72;
    }
    if (visits[0] != 2 || visits[1] != 2) return 73;
    struct vn_cs_encoder *enc = begin(s, false);
    vn_encode_vkFreeCommandBuffers(enc, 0, device, p->pool, 2, cmds);
    vn_encode_vkDestroySemaphore(enc, 0, device, rendered, NULL);
    vn_encode_vkDestroySemaphore(enc, 0, device, acquired, NULL);
    if (!execute(s, VK_COMMAND_TYPE_vkDestroySemaphore_EXT, 0)) return 74;
    vkDestroySwapchainKHR(device, chain, NULL);
    vkDestroySurfaceKHR(p->instance, surface, NULL);
    return p->lost || p->surface || p->swapchain ? 75 : 0;
}
