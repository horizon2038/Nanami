#include "wsi.h"
#include <stdio.h>
#include <stdlib.h>

static void require(int ok, const char *operation) {
    if (ok) return;
    fprintf(stderr, "WSI failure in %s\n", operation);
    exit(EXIT_FAILURE);
}

#define VK(call) do { VkResult r = (call); if (r != VK_SUCCESS) { \
    fprintf(stderr, "%s returned %d\n", #call, r); exit(EXIT_FAILURE); } } while (0)

static void open_headless(struct swapchain *chain, VkInstance instance) {
    PFN_vkCreateHeadlessSurfaceEXT create = (PFN_vkCreateHeadlessSurfaceEXT)
        vkGetInstanceProcAddr(instance, "vkCreateHeadlessSurfaceEXT");
    require(create != NULL, "vkGetInstanceProcAddr");
    VK(create(instance, &(VkHeadlessSurfaceCreateInfoEXT){
        .sType = VK_STRUCTURE_TYPE_HEADLESS_SURFACE_CREATE_INFO_EXT,
    }, NULL, &chain->surface));
}

static void open_window(struct swapchain *chain, VkInstance instance, VkPhysicalDevice gpu,
                        uint32_t family, uint32_t side) {
    int index = 0;
    xcb_connection_t *conn = chain->connection = xcb_connect(NULL, &index);
    require(conn && !xcb_connection_has_error(conn), "xcb_connect");
    xcb_screen_iterator_t screens = xcb_setup_roots_iterator(xcb_get_setup(conn));
    while (index-- && screens.rem) xcb_screen_next(&screens);
    require(screens.rem && screens.data->root_depth == 24, "X11 root visual");
    xcb_screen_t *screen = screens.data;
    require(vkGetPhysicalDeviceXcbPresentationSupportKHR(gpu, family, conn, screen->root_visual),
            "XCB presentation");
    chain->window = xcb_generate_id(conn);
    require(!xcb_request_check(conn, xcb_create_window_checked(
        conn, screen->root_depth, chain->window, screen->root, 24, 24, side, side, 0,
        XCB_WINDOW_CLASS_INPUT_OUTPUT, screen->root_visual, 0, NULL)), "create window");
    require(!xcb_request_check(conn, xcb_map_window_checked(conn, chain->window)), "map window");
    VK(vkCreateXcbSurfaceKHR(instance, &(VkXcbSurfaceCreateInfoKHR){
        .sType = VK_STRUCTURE_TYPE_XCB_SURFACE_CREATE_INFO_KHR,
        .connection = conn, .window = chain->window,
    }, NULL, &chain->surface));
}

void open_swapchain(struct swapchain *chain, VkInstance instance, VkPhysicalDevice gpu,
                    VkDevice device, uint32_t family, VkFormat format, uint32_t side, int x11) {
    if (x11) {
        open_window(chain, instance, gpu, family, side);
    } else {
        open_headless(chain, instance);
    }

    VkBool32 supported;
    VK(vkGetPhysicalDeviceSurfaceSupportKHR(gpu, family, chain->surface, &supported));
    require(supported, "present queue");
    VkSurfaceCapabilitiesKHR caps;
    VK(vkGetPhysicalDeviceSurfaceCapabilitiesKHR(gpu, chain->surface, &caps));
    VkImageUsageFlags usage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT;
    require((caps.supportedUsageFlags & usage) == usage, "color attachment and transfer source");
    require(caps.supportedCompositeAlpha & VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR, "opaque alpha");
    require(caps.minImageExtent.width <= side && caps.minImageExtent.height <= side &&
            caps.maxImageExtent.width >= side && caps.maxImageExtent.height >= side &&
            (caps.currentExtent.width == UINT32_MAX ||
             (caps.currentExtent.width == side && caps.currentExtent.height == side)), "extent");
    uint32_t count;
    VK(vkGetPhysicalDeviceSurfaceFormatsKHR(gpu, chain->surface, &count, NULL));
    VkSurfaceFormatKHR *formats = calloc(count, sizeof(*formats));
    require(formats != NULL, "format allocation");
    VK(vkGetPhysicalDeviceSurfaceFormatsKHR(gpu, chain->surface, &count, formats));
    uint32_t match = 0;
    while (match < count && formats[match].format != format) ++match;
    require(match < count, "surface format");
    VkSwapchainCreateInfoKHR info = {
        .sType = VK_STRUCTURE_TYPE_SWAPCHAIN_CREATE_INFO_KHR, .surface = chain->surface,
        .minImageCount = caps.minImageCount, .imageFormat = format,
        .imageColorSpace = formats[match].colorSpace, .imageExtent = {side, side},
        .imageArrayLayers = 1, .imageUsage = usage, .imageSharingMode = VK_SHARING_MODE_EXCLUSIVE,
        .preTransform = caps.currentTransform, .compositeAlpha = VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR,
        .presentMode = VK_PRESENT_MODE_FIFO_KHR, .clipped = VK_TRUE,
    };
    free(formats);
    VK(vkCreateSwapchainKHR(device, &info, NULL, &chain->handle));
    VK(vkGetSwapchainImagesKHR(device, chain->handle, &chain->count, NULL));
    require(chain->count >= caps.minImageCount, "swapchain size");
    chain->images = calloc(chain->count, sizeof(*chain->images));
    require(chain->images != NULL, "image array");
    VK(vkGetSwapchainImagesKHR(device, chain->handle, &chain->count, chain->images));
    VK(vkCreateSemaphore(device, &(VkSemaphoreCreateInfo){
        .sType = VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO,
    }, NULL, &chain->acquired));
}

void close_swapchain(struct swapchain *chain, VkInstance instance, VkDevice device) {
    vkDestroySemaphore(device, chain->acquired, NULL);
    free(chain->images);
    vkDestroySwapchainKHR(device, chain->handle, NULL);
    vkDestroySurfaceKHR(instance, chain->surface, NULL);
    if (chain->connection) {
        xcb_destroy_window(chain->connection, chain->window);
        xcb_disconnect(chain->connection);
    }
}
