#ifndef NANAMI_VENUS_H
#define NANAMI_VENUS_H

#include "nanami_surface.h"

#ifdef __cplusplus
extern "C" {
#endif

// Resources are borrowed for the duration of the callback. Only the
// integer IDs of renderer objects are encoded in the command stream.
struct connection;
// Physical renderer properties, independent of the display endpoint.
// The FD bits describe bidirectional opaque-FD support in the ICD.
// They do not confer access to files or enable features on VkDevice.
#define NN_EXTERNAL_MEMORY    (1u << 0)
#define NN_EXTERNAL_SEMAPHORE (1u << 1)
#define NN_TIMELINE_SEMAPHORE (1u << 2)
#define NN_HOST_VISIBLE       (1u << 3)
#define NN_IMAGE_MODIFIERS    (1u << 4)
struct nn_venus_info {
    uint32_t vendor_id, device_id, device_type, api_version;
    uint32_t driver_version, driver_id, features, queried;
    uint8_t device_uuid[VK_UUID_SIZE], driver_uuid[VK_UUID_SIZE];
};
struct nn_venus_device {
    VkInstance instance;
    VkPhysicalDevice physical;
    VkDevice device;
    VkQueue queue;
    uint32_t version, family;
    const VkPhysicalDeviceProperties *properties;
    const VkPhysicalDeviceMemoryProperties *memory;
    VkCommandPool pool;
    VkBuffer staging;
    VkDeviceSize capacity;
    uint64_t map_ns;
    struct nn_venus_info info;
};
uint64_t nn_venus_now(const struct nn_venus_device *session);
// Read only after a host visibility barrier and completion of queue work.
int nn_venus_read_staging(const struct nn_venus_device *session, size_t offset,
                          void *dst, size_t bytes);
// One reusable compute pipeline and indirect dispatch per callback. The
// callback owns the session's staging buffer exclusively until it returns.
struct nn_venus_compositor;
typedef int (*nn_venus_paint)(struct nn_venus_compositor *, void *);
int nn_venus_with_compositor(const struct nn_venus_device *, nn_venus_paint, void *);
// Access a read-only snapshot taken during enumeration. Valid only in
// the application callback, including when called from another language.
const struct nn_venus_info *nn_venus_device_info(const struct nn_venus_device *);
// Trusted compositor only. Share each full coherent page once. The
// caller may edit the packed planes after the six u32 dispatch fields
// only between calls. Never expose an application window here.
void *nn_venus_compositor_page(struct nn_venus_compositor *, size_t index, size_t pixel_offset);
VkResult nn_venus_blend_mapped(struct nn_venus_compositor *, uint32_t layers,
                               uint32_t pixels, uint32_t opacity, uint64_t *stamps);
// Packed VkPhysicalDeviceType and vendor ID for backend diagnostics.
uint64_t nn_venus_compositor_device(const struct nn_venus_device *);
struct nn_venus_plane {
    void *address;
    size_t bytes, pitch;
};
// Packed 8-bit RGB, 32 bits/pixel. Address the top left of the clipped
// rectangle. The input planes must remain stable until return. The
// destination is updated only after completion. Oversize tiles are rejected.
VkResult nn_venus_blend(struct nn_venus_compositor *, struct nn_venus_plane destination,
                        struct nn_venus_plane source, uint32_t width, uint32_t height,
                        uint8_t opacity);
// As above, optionally record four absolute monotonic timestamps in ns
// before upload, before queue work, after completion, and after readback.
VkResult nn_venus_blend_timed(struct nn_venus_compositor *, struct nn_venus_plane destination,
                              struct nn_venus_plane source, uint32_t width, uint32_t height,
                              uint8_t opacity, uint64_t *stamps);

// Fuse equally clipped planes in back-to-front order. Each byte of opacity
// corresponds to the source at that index, starting at the low byte.
#define NN_VENUS_MAX_LAYERS 4
VkResult nn_venus_blend_layers(struct nn_venus_compositor *, struct nn_venus_plane destination,
                               const struct nn_venus_plane *sources, uint32_t layers,
                               uint32_t width, uint32_t height, uint32_t opacity, uint64_t *stamps);

typedef int (*nn_venus_application)(const struct nn_venus_device *, void *userdata);

// Start and finish one context on the supplied native transport. A
// nonzero callback return aborts the workload and is returned to the caller.
int nn_venus_run(struct connection *, uint32_t resource, VkDeviceSize staging_bytes,
                 nn_venus_application, void *userdata);

#ifdef __cplusplus
}
#endif
#endif
