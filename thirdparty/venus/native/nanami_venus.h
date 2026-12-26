#ifndef NANAMI_VENUS_H
#define NANAMI_VENUS_H

#include "nanami_surface.h"

#ifdef __cplusplus
extern "C" {
#endif

// Resources are borrowed for the duration of the callback. Only the
// integer IDs of renderer objects are encoded in the command stream.
struct connection;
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
};
typedef int (*nn_venus_application)(const struct nn_venus_device *, void *userdata);

// Start and finish one context on the supplied native transport. A
// nonzero callback return aborts the workload and is returned to the caller.
int nn_venus_run(struct connection *, uint32_t resource, VkDeviceSize staging_bytes,
                 nn_venus_application, void *userdata);

#ifdef __cplusplus
}
#endif
#endif
