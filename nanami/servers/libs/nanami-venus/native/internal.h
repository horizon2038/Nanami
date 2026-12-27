#pragma once
#include "nanami_venus.h"
#include "vn_cs.h"

// The renderer can export the coherent staging allocation to map it
// into the guest. Query precisely the usage used in vkCreateBuffer.
enum {
    NN_STAGING_USAGE = VK_BUFFER_USAGE_TRANSFER_DST_BIT | VK_BUFFER_USAGE_STORAGE_BUFFER_BIT |
                       VK_BUFFER_USAGE_INDIRECT_BUFFER_BIT,
};
struct staging_memory {
    VkExternalMemoryHandleTypeFlags handles;
    bool dedicated;
};

static inline size_t nn_strlen(const char *s) {
    const char *end = s;
    while (*end) ++end;
    return (size_t)(end - s);
}
#define strlen nn_strlen
#include "vn_protocol_driver_transport.h"
#include "vn_protocol_driver_instance.h"
#include "vn_protocol_driver_device.h"
#include "vn_protocol_driver_queue.h"
#include "vn_protocol_driver_fence.h"
#include "vn_protocol_driver_semaphore.h"
#include "vn_protocol_driver_buffer.h"
#include "vn_protocol_driver_device_memory.h"
#include "vn_protocol_driver_command_pool.h"
#include "vn_protocol_driver_command_buffer.h"

#include "vn_protocol_driver_image.h"
#include "vn_protocol_driver_image_view.h"
#include "vn_protocol_driver_render_pass.h"
#include "vn_protocol_driver_framebuffer.h"
#include "vn_protocol_driver_descriptor_set_layout.h"
#include "vn_protocol_driver_descriptor_pool.h"
#include "vn_protocol_driver_descriptor_set.h"
#include "vn_protocol_driver_pipeline_layout.h"
#include "vn_protocol_driver_pipeline.h"
#include "vn_protocol_driver_shader_module.h"

// The opaque connection belongs to the caller throughout each synchronous
// operation. The local pointers below are never sent over the transport.
struct connection;
extern uint64_t nn_venus_clock_ns(struct connection *);
extern int nn_venus_window(struct connection *, size_t, size_t);
extern int nn_venus_present(struct connection *, size_t, size_t);
extern int nn_venus_map(struct connection *, uint64_t, size_t);
extern volatile uint32_t *nn_venus_page(struct connection *, size_t);
extern int nn_venus_control(struct connection *, const uint32_t *, size_t);
extern size_t nn_venus_ring_bytes(void);
extern int nn_venus_protocol_extension(struct connection *, uint32_t);
extern int nn_venus_indirect(struct connection *, const uint32_t *, size_t, size_t, size_t *);
enum ring_action { WAIT_WORKER, NOTIFY_IDLE, ALREADY_ACTIVE };
extern int nn_venus_publish(struct connection *, const uint32_t *, size_t, uint32_t *);
extern int nn_venus_read(struct connection *, uint32_t, uint32_t *, size_t);

struct platform;
struct stream {
    struct platform *platform;
    struct connection *connection;
    uint64_t ring, last_id;
    VkCommandStreamDescriptionMESA reply;
    size_t ring_bytes, prefix;
    uint32_t command[1024], snapshot[1024];
    struct vn_cs_encoder enc;
    struct vn_cs_decoder dec;
};

static int control(struct stream *s) {
    return !s->enc.failed && !nn_venus_control(s->connection, s->command, s->enc.bytes);
}

static struct vn_cs_encoder *begin(struct stream *s, bool reply) {
    s->enc = (struct vn_cs_encoder){(uint8_t *)s->command, sizeof(s->command), 0, false};
    if (reply) vn_encode_vkSetReplyCommandStreamMESA(&s->enc, 0, &s->reply);
    s->prefix = s->enc.bytes;
    return &s->enc;
}

static bool execute(struct stream *s, VkCommandTypeEXT operation, size_t bytes) {
    uint32_t seqno;
    if (bytes > sizeof(s->snapshot) || s->enc.failed) return false;
    if (s->enc.bytes > s->ring_bytes) {
        // One ring record must be consumed atomically. Place the encoded
        // calls in the unused part of the same shared resource and limit
        // the reply stream to the independently sized output prefix.
        size_t offset, length = s->enc.bytes - s->prefix;
        if ((bytes && !s->prefix) ||
            nn_venus_indirect(s->connection, s->command + s->prefix / 4, length, bytes, &offset))
            return false;
        VkCommandStreamDescriptionMESA indirect = {
            .resourceId = s->reply.resourceId, .offset = s->reply.offset + offset, .size = length,
        };
        struct vn_cs_encoder *enc = begin(s, false);
        if (bytes) {
            VkCommandStreamDescriptionMESA reply = s->reply;
            reply.size = bytes;
            vn_encode_vkSetReplyCommandStreamMESA(enc, 0, &reply);
        }
        vn_encode_vkExecuteCommandStreamsMESA(enc, 0, 1, &indirect, NULL, 0, NULL, 0);
    }
    if (s->enc.failed) return false;
    // A worker uses a context fence. The native GPU path acquires the
    // shared head and needs a control packet only to wake an idle ring.
    switch (nn_venus_publish(s->connection, s->command, s->enc.bytes, &seqno)) {
    case WAIT_WORKER:
        vn_encode_vkWaitRingSeqnoMESA(begin(s, false), 0, s->ring, seqno);
        if (!control(s)) return false;
        break;
    case NOTIFY_IDLE:
        vn_encode_vkNotifyRingMESA(begin(s, false), 0, s->ring, seqno, 0);
        if (!control(s)) return false;
        break;
    case ALREADY_ACTIVE:
        break;
    default:
        return false;
    }
    if (nn_venus_read(s->connection, seqno, s->snapshot, bytes)) return false;
    s->dec = (struct vn_cs_decoder){(const uint8_t *)s->snapshot, bytes, false};
    return !bytes || s->snapshot[0] == (uint32_t)operation;
}

#define REPLY VK_COMMAND_GENERATE_REPLY_BIT_EXT
#define CALL(cmd, ...) execute(s, VK_COMMAND_TYPE_##cmd##_EXT, vn_sizeof_##cmd##_reply(__VA_ARGS__))

// All handles in this context are allocated by the client.
#define HANDLE(type, name) struct nn_object name##_id = {++s->last_id, s}; type name = (type)&name##_id
#define RESULT(cmd, ...) (CALL(cmd, __VA_ARGS__) && \
    vn_decode_##cmd##_reply(&s->dec, __VA_ARGS__) == VK_SUCCESS && !s->dec.failed && !s->dec.available)
#define CHECK(stage, cmd, ...) do { \
    vn_encode_##cmd(begin(s, true), REPLY, __VA_ARGS__); \
    if (!RESULT(cmd, __VA_ARGS__)) return stage; \
} while (0)

// The three result-only replies are serialized in the same order as
// their commands. A Vulkan error or a missing reply fails the whole frame.
static bool submit_frame(struct stream *s, VkDevice device, VkQueue queue,
                         const VkSubmitInfo *submit, VkFence fence) {
    const uint64_t timeout = 5000000000ull;
    struct vn_cs_encoder *enc = begin(s, true);
    vn_encode_vkResetFences(enc, REPLY, device, 1, &fence);
    vn_encode_vkQueueSubmit(enc, REPLY, queue, 1, submit, fence);
    vn_encode_vkWaitForFences(enc, REPLY, device, 1, &fence, VK_TRUE, timeout);
    size_t bytes = vn_sizeof_vkResetFences_reply(device, 1, &fence)
                 + vn_sizeof_vkQueueSubmit_reply(queue, 1, submit, fence)
                 + vn_sizeof_vkWaitForFences_reply(device, 1, &fence, VK_TRUE, timeout);
    if (!execute(s, VK_COMMAND_TYPE_vkResetFences_EXT, bytes)) return false;
    if (vn_decode_vkResetFences_reply(&s->dec, device, 1, &fence) != VK_SUCCESS)
        return false;
    uint32_t op;
    vn_cs_decoder_peek(&s->dec, sizeof(op), &op, sizeof(op));
    if (op != VK_COMMAND_TYPE_vkQueueSubmit_EXT ||
        vn_decode_vkQueueSubmit_reply(&s->dec, queue, 1, submit, fence) != VK_SUCCESS)
        return false;
    vn_cs_decoder_peek(&s->dec, sizeof(op), &op, sizeof(op));
    return op == VK_COMMAND_TYPE_vkWaitForFences_EXT &&
        vn_decode_vkWaitForFences_reply(&s->dec, device, 1, &fence, VK_TRUE, timeout) == VK_SUCCESS &&
        !s->dec.failed && s->dec.available == 0;
}

// Synchronous FIFO presentation for the private native Venus client.
// Each stream owns its own window binding, images and submission state.
// All methods on that stream require external synchronization.
#include "nanami_surface.h"

enum { MIN_IMAGES = 2, MAX_IMAGES = 3 };
struct present_image {
    struct nn_object image_id, memory_id, copy_id;
    VkCommandBuffer copy;
    VkImage image;
    VkDeviceMemory memory;
    bool acquired;
};
// Client storage quotas per stream. Vulkan command packet memory is
// disjoint for each recording, including interleaved recordings.
enum { MAX_RECORDINGS = 8, MAX_BINARY_SEMAPHORES = 16 };
struct recording {
    struct nn_object object;
    uint32_t data[256];
    struct vn_cs_encoder enc;
    bool recording;
    bool executable;
};

struct platform {
    struct recording commands[MAX_RECORDINGS];
    struct nn_object semaphores[MAX_BINARY_SEMAPHORES];
    struct stream *stream;
    VkInstance instance;
    VkPhysicalDevice physical;
    VkDevice device;
    VkQueue queue;
    uint32_t family, memory_type_count;
    bool lost;
    VkCommandPool pool;
    VkBuffer staging;
    VkDeviceSize capacity;
    VkFence copy_done;
    VkExtent2D extent;
    VkSurfaceKHR surface;
    VkSwapchainKHR swapchain;
    uint32_t count, next;
    struct present_image images[MAX_IMAGES];
};
