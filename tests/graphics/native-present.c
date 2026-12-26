#include "native-present.h"

// Exercise two real renderer images twice each. Image release follows the
// presentation fence and the synchronous copy into the native window.
int present_frames(const struct nn_venus_device *session, struct nn_report *report, VkImage source) {
    VkDevice device = session->device;
    VkNanamiSurfaceCreateInfoNNM window = {
        .sType = VK_STRUCTURE_TYPE_NANAMI_SURFACE_CREATE_INFO_NNM,
        .extent = {SIDE, SIDE},
    };
    VkSurfaceKHR surface;
    if (vkCreateNanamiSurfaceNNM(session->instance, &window, NULL, &surface) != VK_SUCCESS) return 57;
    VkBool32 support;
    VkSurfaceCapabilitiesKHR caps;
    VkSurfaceFormatKHR format;
    VkPresentModeKHR mode;
    uint32_t count = 1;
    if (vkGetPhysicalDeviceSurfaceSupportKHR(session->physical, session->family, surface, &support) ||
        !support || vkGetPhysicalDeviceSurfaceCapabilitiesKHR(session->physical, surface, &caps) ||
        vkGetPhysicalDeviceSurfaceFormatsKHR(session->physical, surface, &count, &format) ||
        !count || vkGetPhysicalDeviceSurfacePresentModesKHR(session->physical, surface, &count, &mode) ||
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
    VkSemaphore acquired, rendered;
    if (vkCreateSemaphore(device, &sem_info, NULL, &acquired) != VK_SUCCESS) return 62;
    if (vkCreateSemaphore(device, &sem_info, NULL, &rendered) != VK_SUCCESS) return 63;
    if (!acquired || !rendered || acquired == rendered) return 64;

    VkCommandBuffer cmds[2];
    VkCommandBufferAllocateInfo allocation = {
        .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = session->pool,
        .commandBufferCount = 2, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY,
    };
    if (vkAllocateCommandBuffers(device, &allocation, cmds) != VK_SUCCESS) return 65;
    if (!cmds[0] || !cmds[1]) return 65;
    VkCommandBufferBeginInfo recording = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
    // Begin both, then interleave barriers and copies. End in reverse order.
    for (unsigned i = 0; i < report->images; ++i)
        if (vkBeginCommandBuffer(cmds[i], &recording) != VK_SUCCESS) return 66;
    for (unsigned i = 0; i < report->images; ++i) {
        VkCommandBuffer cmd = cmds[i];
        VkImageMemoryBarrier barrier = {
            .sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER, .image = images[i],
            .oldLayout = VK_IMAGE_LAYOUT_UNDEFINED, .newLayout = VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
            .srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED, .dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED,
            .dstAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT,
            .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1},
        };
        vkCmdPipelineBarrier(cmd, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT,
            VK_PIPELINE_STAGE_TRANSFER_BIT, 0, 0, NULL, 0, NULL, 1, &barrier);
    }
    for (unsigned i = 0; i < report->images; ++i) {
        VkCommandBuffer cmd = cmds[i];
        if (i == 0) {
            const VkClearColorValue blue = {.float32 = {0, 0, 1, 1}};
            const VkImageSubresourceRange all = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1};
            vkCmdClearColorImage(cmd, images[i], VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, &blue, 1, &all);
        } else {
            vkCmdCopyImage(cmd, source, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
                images[i], VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 1, &(VkImageCopy){
                    .srcSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1},
                    .dstSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, .extent = {SIDE, SIDE, 1},
                });
        }
        VkImageMemoryBarrier barrier = {
            .sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER, .image = images[i],
            .oldLayout = VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, .newLayout = VK_IMAGE_LAYOUT_PRESENT_SRC_KHR,
            .srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT, .dstAccessMask = VK_ACCESS_TRANSFER_READ_BIT,
            .srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED, .dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED,
            .subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1},
        };
        vkCmdPipelineBarrier(cmd, VK_PIPELINE_STAGE_TRANSFER_BIT,
            VK_PIPELINE_STAGE_TRANSFER_BIT, 0, 0, NULL, 0, NULL, 1, &barrier);
    }
    for (unsigned i = report->images; i > 0; --i)
        if (vkEndCommandBuffer(cmds[i-1]) != VK_SUCCESS) return 67;

    uint32_t visits[2] = {0};
    for (unsigned i = 0; i < 4; ++i) {
        uint32_t index;
        const uint64_t start = nn_venus_now(session);
        if (vkAcquireNextImageKHR(device, chain, 0, acquired, VK_NULL_HANDLE, &index) != VK_SUCCESS ||
            index >= report->images) return 68;
        VkPipelineStageFlags stage = VK_PIPELINE_STAGE_TRANSFER_BIT;
        VkSubmitInfo submit = {
            .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &cmds[index],
            .waitSemaphoreCount = 1, .pWaitSemaphores = &acquired, .pWaitDstStageMask = &stage,
            .signalSemaphoreCount = 1, .pSignalSemaphores = &rendered,
        };
        if (vkQueueSubmit(session->queue, 1, &submit, VK_NULL_HANDLE) != VK_SUCCESS) return 69;
        VkResult status = VK_NOT_READY;
        VkPresentInfoKHR present = {
            .sType = VK_STRUCTURE_TYPE_PRESENT_INFO_KHR,
            .waitSemaphoreCount = 1, .pWaitSemaphores = &rendered,
            .swapchainCount = 1, .pSwapchains = &chain, .pImageIndices = &index, .pResults = &status,
        };
        if (vkQueuePresentKHR(session->queue, &present) != VK_SUCCESS || status != VK_SUCCESS) return 70;
        const uint64_t end = nn_venus_now(session);
        if (!start || end <= start) return 71;
        report->present_ns += end - start;
        uint32_t first, last;
        if (nn_venus_read_staging(session, 0, &first, sizeof(first)) ||
            nn_venus_read_staging(session, FRAME_BYTES - sizeof(last), &last, sizeof(last)) ||
            first != (index ? 0xff00ff00u : 0xff0000ffu) ||
            last != (index ? 0xffff0000u : 0xff0000ffu)) return 74;
        ++visits[index];
        ++report->presented;
        if (vkQueuePresentKHR(session->queue, &present) != VK_ERROR_OUT_OF_DATE_KHR) return 72;
    }
    if (visits[0] != 2 || visits[1] != 2) return 73;
    vkFreeCommandBuffers(device, session->pool, 2, cmds);
    vkDestroySemaphore(device, rendered, NULL);
    vkDestroySemaphore(device, acquired, NULL);
    vkDestroySwapchainKHR(device, chain, NULL);
    vkDestroySurfaceKHR(session->instance, surface, NULL);
    return 0;
}
