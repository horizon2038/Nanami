#pragma once
#include <xcb/xcb.h>
#include <vulkan/vulkan.h>
#include <vulkan/vulkan_xcb.h>

struct swapchain {
    xcb_connection_t *connection;
    xcb_window_t window;
    VkSurfaceKHR surface;
    VkSwapchainKHR handle;
    VkSemaphore acquired;
    uint32_t count;
    VkImage *images;
};

void open_swapchain(struct swapchain *chain, VkInstance instance, VkPhysicalDevice gpu,
                    VkDevice device, uint32_t family, VkFormat format, uint32_t side, int x11, int xfce);
void close_swapchain(struct swapchain *chain, VkInstance instance, VkDevice device);
