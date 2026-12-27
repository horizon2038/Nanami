// The caller must bind exactly one ICD, verify vendor, PCI ID and type,
// and check both the VkResult and the complete readback count.
#ifndef NANAMI_RENDER_PROBE_H
#define NANAMI_RENDER_PROBE_H
#include <vulkan/vulkan_core.h>
struct nn_probe {
    uint32_t phase, vendor, pci, type;
    uint32_t checked, bad_index, expected, actual;
};
_Static_assert(sizeof(struct nn_probe) == 32, "probe report");
int nn_check_rendering(PFN_vkGetInstanceProcAddr get, struct nn_probe *);
#endif
