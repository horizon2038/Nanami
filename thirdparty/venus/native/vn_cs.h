#ifndef NANAMI_VENUS_CS_H
#define NANAMI_VENUS_CS_H

#include <stdbool.h>
#include <stdint.h>
#include <string.h>
#include <vulkan/vulkan.h>

struct vn_cs_encoder {
    uint8_t *data;
    size_t capacity, bytes;
    bool failed;
};
struct vn_cs_decoder {
    const uint8_t *data;
    size_t available;
    bool failed;
};

static inline void vn_cs_encoder_write(struct vn_cs_encoder *cs, size_t size,
                                       const void *data, size_t bytes) {
    if (cs->failed || bytes > size || size > cs->capacity - cs->bytes) {
        cs->failed = true;
        return;
    }
    if (bytes) memcpy(cs->data + cs->bytes, data, bytes);
    if (size > bytes) memset(cs->data + cs->bytes + bytes, 0, size - bytes);
    cs->bytes += size;
}

static inline void vn_cs_decoder_set_fatal(struct vn_cs_decoder *cs) {
    cs->failed = true;
}

static inline void vn_cs_decoder_peek(struct vn_cs_decoder *cs, size_t size,
                                      void *data, size_t bytes) {
    if (cs->failed || bytes > size || size > cs->available) {
        cs->failed = true;
        if (data && bytes) memset(data, 0, bytes);
    } else if (data && bytes) {
        memcpy(data, cs->data, bytes);
    }
}

static inline void vn_cs_decoder_read(struct vn_cs_decoder *cs, size_t size,
                                      void *data, size_t bytes) {
    vn_cs_decoder_peek(cs, size, data, bytes);
    if (!cs->failed) {
        cs->data += size;
        cs->available -= size;
    }
}

// The native client owns all object IDs. Only these integers travel
// on the wire. A mismatched returned ID invalidates the local handle.
struct stream;
struct nn_object { uint64_t id; struct stream *stream; };
static inline uint64_t vn_cs_handle_load_id(const void **handle, VkObjectType type) {
    (void)type;
    return *handle ? ((const struct nn_object *)*handle)->id : 0;
}
static inline void vn_cs_handle_store_id(void **handle, uint64_t id, VkObjectType type) {
    (void)type;
    if (*handle && ((struct nn_object *)*handle)->id != id) *handle = NULL;
}

// Local codec whitelist. Callers must also check the negotiated renderer
// mask before linking optional structures into a pNext chain.
enum { NN_EXTERNAL_MEMORY_DMA_BUF = 126, NN_DRM_FORMAT_MODIFIER = 159 };
static inline bool vn_cs_renderer_protocol_has_api_version(uint32_t v) {
    return v <= VK_API_VERSION_1_2;
}
static inline bool vn_cs_renderer_protocol_has_extension(uint32_t number) {
    return number == NN_DRM_FORMAT_MODIFIER || number == NN_EXTERNAL_MEMORY_DMA_BUF;
}

#endif
