// Host check for the release decoder. Only protocol metadata is needed.
#include "internal.h"
#include "device.h"

static bool accepts(const uint32_t *reply, size_t bytes) {
    struct vn_cs_decoder view = { (const uint8_t *)reply, bytes, false };
    VkDrmFormatModifierPropertiesListEXT list = {
        .sType = VK_STRUCTURE_TYPE_DRM_FORMAT_MODIFIER_PROPERTIES_LIST_EXT,
    };
    VkFormatProperties2 properties = {
        .sType = VK_STRUCTURE_TYPE_FORMAT_PROPERTIES_2, .pNext = &list,
    };
    uint32_t count = 0;
    return modifier_count(&view, &properties, &count) && count == 2 && !view.available &&
           properties.formatProperties.bufferFeatures == 7;
}

int main(void) {
    // The reply carries a count but no entries for the null output array.
    uint32_t words[] = {
        VK_COMMAND_TYPE_vkGetPhysicalDeviceFormatProperties2_EXT,
        1, 0, VK_STRUCTURE_TYPE_FORMAT_PROPERTIES_2,
        1, 0, VK_STRUCTURE_TYPE_DRM_FORMAT_MODIFIER_PROPERTIES_LIST_EXT,
        0, 0, 2, 0, 0, 1, 3, 7,
    };
    if (!accepts(words, sizeof(words))) return 1;
    for (size_t i = 0; i < sizeof(words); ++i)
        if (accepts(words, i)) return 2;
    // Corrupt the opcode, each pointer and structure tag, the pNext
    // terminator, then the array length (both halves of each u64).
    for (size_t i = 0; i < 12; ++i) {
        if (i == 9) continue;
        words[i] ^= 1;
        if (accepts(words, sizeof(words))) return 3;
        words[i] ^= 1;
    }
    return 0;
}
