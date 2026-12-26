/* A minimal xdg_toplevel for the checked Vulkan draw and compute loop.
 * Keep the default event queue separate from the Vulkan WSI queue. */
#include "wsi.h"
#include <wayland-client.h>
#include <vulkan/vulkan_wayland.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "xdg-shell-client.h"

#define REQUIRE(test) do { if (!(test)) { \
    fprintf(stderr, "Wayland failure at line %d: %s\n", __LINE__, #test); \
    exit(EXIT_FAILURE); } } while (0)

struct window {
    struct wl_display *display;
    struct wl_registry *registry;
    struct wl_compositor *compositor;
    struct xdg_wm_base *shell;
    struct wl_surface *surface;
    struct xdg_surface *xdg;
    struct xdg_toplevel *toplevel;
    int configured, closed;
    uint32_t side;
};

static void global(void *data, struct wl_registry *registry, uint32_t id,
                   const char *interface, uint32_t version) {
    struct window *w = data;
    if (!strcmp(interface, wl_compositor_interface.name) && version >= 4)
        w->compositor = wl_registry_bind(registry, id, &wl_compositor_interface, 4);
    else if (!strcmp(interface, xdg_wm_base_interface.name))
        w->shell = wl_registry_bind(registry, id, &xdg_wm_base_interface, 1);
}

static void removed(void *data, struct wl_registry *registry, uint32_t id) {
    (void)data;
    (void)registry;
    (void)id;
}

static void ping(void *data, struct xdg_wm_base *shell, uint32_t serial) {
    (void)data;
    xdg_wm_base_pong(shell, serial);
}

static void configure(void *data, struct xdg_surface *surface, uint32_t serial) {
    struct window *w = data;
    xdg_surface_ack_configure(surface, serial);
    w->configured = 1;
}

static void resize(void *data, struct xdg_toplevel *top, int32_t width, int32_t height,
                   struct wl_array *states) {
    (void)top;
    (void)states;
    struct window *w = data;
    REQUIRE(!width || width == (int32_t)w->side);
    REQUIRE(!height || height == (int32_t)w->side);
}

static void closed(void *data, struct xdg_toplevel *top) {
    (void)top;
    ((struct window *)data)->closed = 1;
}

static const struct wl_registry_listener registry_events = {
    .global = global, .global_remove = removed,
};
static const struct xdg_wm_base_listener shell_events = {.ping = ping};
static const struct xdg_surface_listener surface_events = {.configure = configure};
static const struct xdg_toplevel_listener top_events = {.configure = resize, .close = closed};

struct window *open_wayland(VkInstance instance, VkPhysicalDevice gpu, uint32_t family,
                             uint32_t side, VkSurfaceKHR *out) {
    struct window *w = calloc(1, sizeof(*w));
    REQUIRE(w);
    w->side = side;
    w->display = wl_display_connect(NULL);
    REQUIRE(w->display);
    REQUIRE(vkGetPhysicalDeviceWaylandPresentationSupportKHR(gpu, family, w->display));
    w->registry = wl_display_get_registry(w->display);
    REQUIRE(w->registry && !wl_registry_add_listener(w->registry, &registry_events, w));
    REQUIRE(wl_display_roundtrip(w->display) >= 0 && w->shell && w->compositor);
    REQUIRE(!xdg_wm_base_add_listener(w->shell, &shell_events, w));
    w->surface = wl_compositor_create_surface(w->compositor);
    REQUIRE(w->surface);
    w->xdg = xdg_wm_base_get_xdg_surface(w->shell, w->surface);
    REQUIRE(w->xdg && !xdg_surface_add_listener(w->xdg, &surface_events, w));
    w->toplevel = xdg_surface_get_toplevel(w->xdg);
    REQUIRE(w->toplevel && !xdg_toplevel_add_listener(w->toplevel, &top_events, w));
    xdg_toplevel_set_title(w->toplevel, "Nanami Vulkan");
    wl_surface_commit(w->surface);
    while (!w->configured && !w->closed)
        REQUIRE(wl_display_dispatch(w->display) >= 0);
    REQUIRE(!w->closed);
    VkWaylandSurfaceCreateInfoKHR create = {
        .sType = VK_STRUCTURE_TYPE_WAYLAND_SURFACE_CREATE_INFO_KHR,
        .display = w->display, .surface = w->surface,
    };
    REQUIRE(vkCreateWaylandSurfaceKHR(instance, &create, NULL, out) == VK_SUCCESS);
    return w;
}

void dispatch_wayland(struct window *w) {
    REQUIRE(wl_display_dispatch_pending(w->display) >= 0 && !w->closed);
}

void close_wayland(struct window *w) {
    xdg_toplevel_destroy(w->toplevel);
    xdg_surface_destroy(w->xdg);
    wl_surface_destroy(w->surface);
    xdg_wm_base_destroy(w->shell);
    wl_compositor_destroy(w->compositor);
    wl_registry_destroy(w->registry);
    REQUIRE(wl_display_roundtrip(w->display) >= 0);
    wl_display_disconnect(w->display);
    free(w);
}
