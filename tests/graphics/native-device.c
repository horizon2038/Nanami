// Host check for the release decoder. Only protocol metadata is needed.
#include "internal.h"
#include "device.h"

static bool check_staging_memory(void) {
    const VkExternalMemoryHandleTypeFlags fd = VK_EXTERNAL_MEMORY_HANDLE_TYPE_OPAQUE_FD_BIT;
    const VkExternalMemoryHandleTypeFlags buf = VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT;
    VkExternalMemoryProperties opaque = {0}, dma = {0};
    if (staging_memory_types(opaque, dma).handles) return false;
    opaque.compatibleHandleTypes = fd;
    opaque.externalMemoryFeatures = VK_EXTERNAL_MEMORY_FEATURE_EXPORTABLE_BIT;
    if (staging_memory_types(opaque, dma).handles != fd) return false;
    dma.compatibleHandleTypes = buf;
    dma.externalMemoryFeatures = VK_EXTERNAL_MEMORY_FEATURE_IMPORTABLE_BIT;
    if (staging_memory_types(opaque, dma).handles != fd) return false;
    dma.externalMemoryFeatures |= VK_EXTERNAL_MEMORY_FEATURE_EXPORTABLE_BIT;
    opaque.compatibleHandleTypes |= buf;
    if (staging_memory_types(opaque, dma).handles != buf) return false;
    dma.compatibleHandleTypes |= fd;
    struct staging_memory both = staging_memory_types(opaque, dma);
    if (both.handles != (fd | buf) || both.dedicated) return false;
    dma.externalMemoryFeatures |= VK_EXTERNAL_MEMORY_FEATURE_DEDICATED_ONLY_BIT;
    if (!staging_memory_types(opaque, dma).dedicated) return false;
    opaque.externalMemoryFeatures = 0;
    dma.externalMemoryFeatures = VK_EXTERNAL_MEMORY_FEATURE_IMPORTABLE_BIT;
    struct staging_memory imported = staging_memory_types(opaque, dma);
    return imported.handles == buf && !imported.dedicated;
}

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
    VkPhysicalDeviceProperties core = {.apiVersion = VK_MAKE_API_VERSION(0, 1, 3, 305)};
    VkPhysicalDeviceProperties host = {.apiVersion = VK_MAKE_API_VERSION(0, 1, 4, 305)};
    if (!reconcile_properties(&host, &core) || host.apiVersion != core.apiVersion) return 4;
    core.deviceID++;
    if (reconcile_properties(&host, &core)) return 5;
    core.deviceID--;
    core.apiVersion = VK_API_VERSION_1_1;
    if (reconcile_properties(&host, &core)) return 6;
    if (!check_staging_memory()) return 7;
    return 0;
}
