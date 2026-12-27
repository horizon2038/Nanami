#ifndef VK_NNM_NANAMI_SURFACE_H
#define VK_NNM_NANAMI_SURFACE_H

#include <vulkan/vulkan.h>

// Private, provisional extension. The structure stays inside the client.
// The window is owned by the Nanami process until its last surface is gone.
#define VK_NNM_NANAMI_SURFACE_EXTENSION_NAME "VK_NNM_nanami_surface"
#define VK_NNM_NANAMI_SURFACE_SPEC_VERSION 1
#define VK_STRUCTURE_TYPE_NANAMI_SURFACE_CREATE_INFO_NNM ((VkStructureType)0x4e4e4d01)
typedef struct VkNanamiSurfaceCreateInfoNNM {
    VkStructureType sType;
    const void *pNext;
    VkFlags flags;
    VkExtent2D extent;
} VkNanamiSurfaceCreateInfoNNM;

#ifdef __cplusplus
extern "C"
#endif
VKAPI_ATTR VkResult VKAPI_CALL vkCreateNanamiSurfaceNNM(
    VkInstance instance, const VkNanamiSurfaceCreateInfoNNM *info,
    const VkAllocationCallbacks *allocator, VkSurfaceKHR *surface);

#endif
