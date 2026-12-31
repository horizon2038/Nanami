// Compiled in the linked ANV and HasVK drivers only. The Vulkan
// extension structure is defined by Venus, outside upstream Vulkan.
// Its layout is also checked in the embedded decoder.
#pragma once
#include <stddef.h>
#include <stdint.h>

#define NN_IMPORT_MEMORY_RESOURCE_INFO_MESA 1000384002u
struct nn_import_memory {
    uint32_t type;
    const void *next;
    uint32_t resource;
};

int nn_resource_info(uint32_t id, uint64_t *bytes, uint32_t *memory_types);
uint32_t nn_anv_export_bo(VkDeviceMemory memory);

#ifdef NN_ANV
VkResult nn_anv_import_bo(struct anv_device *device, uint32_t resource,
                          uint64_t bytes, uint32_t memory_type,
                          enum anv_bo_alloc_flags alloc_flags,
                          uint64_t client_address, struct anv_bo **bo_out);
#endif
