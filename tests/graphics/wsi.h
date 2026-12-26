#pragma once
#include <vulkan/vulkan.h>

// Real headless WSI. The KMS fixture independently checks visible pixels.
struct swapchain {
    VkSurfaceKHR surface;
    VkSwapchainKHR handle;
    VkSemaphore acquired;
    uint32_t count;
    VkImage *images;
};

void open_swapchain(struct swapchain *chain, VkInstance instance, VkPhysicalDevice gpu,
                    VkDevice device, uint32_t family, VkFormat format, uint32_t side);
void close_swapchain(struct swapchain *chain, VkInstance instance, VkDevice device);
