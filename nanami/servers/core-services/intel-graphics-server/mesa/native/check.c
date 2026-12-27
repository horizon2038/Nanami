#define VK_NO_PROTOTYPES
#include "probe.h"

extern PFN_vkVoidFunction vk_icdGetInstanceProcAddr(VkInstance, const char *);

__attribute__((visibility("default")))
int nanami_intel_probe(void *report)
{
    return nn_check_rendering(vk_icdGetInstanceProcAddr, report);
}
