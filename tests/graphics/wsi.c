#define _POSIX_C_SOURCE 200809L
#include "wsi.h"
#include <errno.h>
#include <poll.h>
#include <time.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>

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

static xcb_atom_t atom(xcb_connection_t *conn, const char *name) {
    xcb_intern_atom_reply_t *reply = xcb_intern_atom_reply(conn,
        xcb_intern_atom(conn, 0, strlen(name), name), NULL);
    require(reply && reply->atom, name);
    xcb_atom_t id = reply->atom;
    free(reply);
    return id;
}

static int64_t monotonic_ms(void) {
    struct timespec ts;
    require(clock_gettime(CLOCK_MONOTONIC, &ts) == 0, "monotonic clock");
    return (int64_t)ts.tv_sec * 1000 + ts.tv_nsec / 1000000;
}

// XDG autostart and WM initialization can overlap. Subscribe before
// the first read and check XCB's event queue before sleeping on its fd.
static xcb_get_property_reply_t *wm_property(xcb_connection_t *conn, xcb_window_t window,
                                             xcb_atom_t key, int64_t deadline) {
    uint32_t mask = XCB_EVENT_MASK_PROPERTY_CHANGE;
    xcb_change_window_attributes(conn, window, XCB_CW_EVENT_MASK, &mask);
    for (;;) {
        xcb_get_property_reply_t *reply = xcb_get_property_reply(conn,
            xcb_get_property(conn, 0, window, key, XCB_GET_PROPERTY_TYPE_ANY, 0, 32), NULL);
        require(reply != NULL, "EWMH read");
        if (reply->type != XCB_ATOM_NONE) {
            mask = 0;
            xcb_change_window_attributes(conn, window, XCB_CW_EVENT_MASK, &mask);
            return reply;
        }
        free(reply);
        for (;;) {
            int64_t remaining = deadline - monotonic_ms();
            require(remaining > 0, "EWMH startup timeout");
            xcb_generic_event_t *ev = xcb_poll_for_event(conn);
            if (ev) {
                const xcb_property_notify_event_t *change = (const void *)ev;
                int changed = (ev->response_type & 127) == XCB_PROPERTY_NOTIFY &&
                              change->window == window && change->atom == key;
                free(ev);
                if (changed) break;
                continue;
            }
            require(!xcb_connection_has_error(conn), "X connection during WM startup");
            struct pollfd p = { .fd = xcb_get_file_descriptor(conn), .events = POLLIN };
            int ready = poll(&p, 1, (int)remaining);
            if (ready < 0 && errno == EINTR) continue;
            require(ready > 0 && (p.revents & POLLIN), "EWMH startup poll");
        }
    }
}

static void check_xfwm(xcb_connection_t *conn, xcb_window_t root) {
    int64_t deadline = monotonic_ms() + 30000;
    xcb_atom_t check = atom(conn, "_NET_SUPPORTING_WM_CHECK");
    xcb_window_t manager = root;
    for (int i = 0; i < 2; ++i) {
        xcb_get_property_reply_t *r = wm_property(conn, manager, check, deadline);
        require(r->type == XCB_ATOM_WINDOW && r->format == 32 && r->value_len == 1 &&
                r->bytes_after == 0, "EWMH window manager");
        xcb_window_t owner;
        memcpy(&owner, xcb_get_property_value(r), sizeof(owner));
        free(r);
        require(owner && owner != root && (!i || owner == manager), "EWMH owner");
        manager = owner;
    }
    xcb_get_property_reply_t *r = wm_property(conn, manager, atom(conn, "_NET_WM_NAME"), deadline);
    require(r->format == 8 && r->value_len >= 5 &&
            !strncasecmp(xcb_get_property_value(r), "Xfwm4", 5), "Xfwm4");
    printf("Xfce window manager=%.*s\n", (int)r->value_len, (char *)xcb_get_property_value(r));
    free(r);
}

// Use the test window alone. No changes to the root cursor or
// dependency on the server's default font or cursor theme.
static void check_window_cursor(xcb_connection_t *c, xcb_window_t win) {
    xcb_pixmap_t bits = xcb_generate_id(c);
    xcb_gcontext_t gc = xcb_generate_id(c);
    xcb_cursor_t cursor = xcb_generate_id(c);
    const uint32_t white = 1;
    xcb_rectangle_t rect = {0, 0, 16, 16};
    require(!xcb_request_check(c, xcb_create_pixmap_checked(c, 1, bits, win, 16, 16)), "cursor bits");
    require(!xcb_request_check(c, xcb_create_gc_checked(c, gc, bits, XCB_GC_FOREGROUND, &white)),
            "cursor GC");
    require(!xcb_request_check(c, xcb_poly_fill_rectangle_checked(c, bits, gc, 1, &rect)),
            "cursor mask");
    require(!xcb_request_check(c, xcb_create_cursor_checked(
        c, cursor, bits, bits, 65535, 0, 65535, 0, 0, 0, 3, 4)), "cursor with hotspot");
    require(!xcb_request_check(c, xcb_change_window_attributes_checked(
        c, win, XCB_CW_CURSOR, &cursor)), "window cursor");
    xcb_free_gc(c, gc);
    xcb_free_pixmap(c, bits);
    xcb_free_cursor(c, cursor);
    require(!xcb_request_check(c, xcb_warp_pointer_checked(
        c, XCB_NONE, win, 0, 0, 0, 0, 80, 80)), "enter test window");
    require(!xcb_request_check(c, xcb_warp_pointer_checked(
        c, XCB_NONE, win, 0, 0, 0, 0, 19, 20)), "position test cursor");
}

static void open_window(struct swapchain *chain, VkInstance instance, VkPhysicalDevice gpu,
                        uint32_t family, uint32_t side, int xfce) {
    int index = 0;
    xcb_connection_t *conn = chain->connection = xcb_connect(NULL, &index);
    require(conn && !xcb_connection_has_error(conn), "xcb_connect");
    xcb_screen_iterator_t screens = xcb_setup_roots_iterator(xcb_get_setup(conn));
    while (index-- && screens.rem) xcb_screen_next(&screens);
    require(screens.rem && screens.data->root_depth == 24, "X11 root visual");
    xcb_screen_t *screen = screens.data;
    require(vkGetPhysicalDeviceXcbPresentationSupportKHR(gpu, family, conn, screen->root_visual),
            "XCB presentation");
    if (xfce) check_xfwm(conn, screen->root);
    // Keep the default pointer outside the window during setup.
    require(!xcb_request_check(conn, xcb_warp_pointer_checked(
        conn, XCB_NONE, screen->root, 0, 0, 0, 0, 0, 0)), "move test pointer");
    chain->window = xcb_generate_id(conn);
    require(!xcb_request_check(conn, xcb_create_window_checked(
        conn, screen->root_depth, chain->window, screen->root,
        (screen->width_in_pixels - side) / 2, (screen->height_in_pixels - side) / 2, side, side, 0,
        XCB_WINDOW_CLASS_INPUT_OUTPUT, screen->root_visual, 0, NULL)), "create window");
    require(!xcb_request_check(conn, xcb_map_window_checked(conn, chain->window)), "map window");
    if (getenv("NANAMI_CHECK_X_CURSOR")) check_window_cursor(conn, chain->window);
    VK(vkCreateXcbSurfaceKHR(instance, &(VkXcbSurfaceCreateInfoKHR){
        .sType = VK_STRUCTURE_TYPE_XCB_SURFACE_CREATE_INFO_KHR,
        .connection = conn, .window = chain->window,
    }, NULL, &chain->surface));
}

void open_swapchain(struct swapchain *chain, VkInstance instance, VkPhysicalDevice gpu,
                    VkDevice device, uint32_t family, VkFormat format, uint32_t side, enum wsi_platform platform, int xfce) {
    if (platform == XCB) {
        open_window(chain, instance, gpu, family, side, xfce);
#ifdef NANAMI_VK_WAYLAND
    } else if (platform == WAYLAND) {
        chain->wayland = open_wayland(instance, gpu, family, side, &chain->surface);
#endif
    } else {
        require(platform == HEADLESS, "WSI platform not built");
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
#ifdef NANAMI_VK_WAYLAND
    if (chain->wayland) close_wayland(chain->wayland);
#endif
    if (chain->connection) {
        xcb_destroy_window(chain->connection, chain->window);
        xcb_disconnect(chain->connection);
    }
}
