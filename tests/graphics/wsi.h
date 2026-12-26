#pragma once
#include <xcb/xcb.h>
#include <vulkan/vulkan.h>
#include <vulkan/vulkan_xcb.h>

enum wsi_platform { HEADLESS, XCB, WAYLAND };

#ifdef NANAMI_VK_WAYLAND
struct window;
struct window *open_wayland(VkInstance, VkPhysicalDevice, uint32_t, uint32_t, VkSurfaceKHR *);
void dispatch_wayland(struct window *);
void close_wayland(struct window *);
#endif

struct swapchain {
#ifdef NANAMI_VK_WAYLAND
    struct window *wayland;
#endif
    xcb_connection_t *connection;
    xcb_window_t window;
    VkSurfaceKHR surface;
    VkSwapchainKHR handle;
    VkSemaphore acquired;
    uint32_t count;
    VkImage *images;
};

void open_swapchain(struct swapchain *chain, VkInstance instance, VkPhysicalDevice gpu,
                    VkDevice device, uint32_t family, VkFormat format, uint32_t side, enum wsi_platform platform, int xfce);
void close_swapchain(struct swapchain *chain, VkInstance instance, VkDevice device);
