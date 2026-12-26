#include "vn_cs.h"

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
extern int nn_venus_publish(struct connection *, const uint32_t *, size_t, uint32_t *);
extern int nn_venus_read(struct connection *, uint32_t, uint32_t *, size_t);

struct nn_report {
    uint32_t version, api, vendor, device, type;
    char name[VK_MAX_PHYSICAL_DEVICE_NAME_SIZE];
    uint32_t samples;
    uint64_t single_ns, batched_ns;
    uint32_t family, verified;
    uint64_t map_ns, submit_ns;
    uint32_t frames, checked;
    uint64_t render_ns;
    uint32_t presented, images;
    uint64_t present_ns;
};

struct platform;
struct stream {
    struct platform *platform;
    struct connection *connection;
    uint64_t ring, last_id;
    VkCommandStreamDescriptionMESA reply;
    uint32_t command[512], snapshot[1024];
    struct vn_cs_encoder enc;
    struct vn_cs_decoder dec;
};

static int control(struct stream *s) {
    return !s->enc.failed && !nn_venus_control(s->connection, s->command, s->enc.bytes);
}

static struct vn_cs_encoder *begin(struct stream *s, bool reply) {
    s->enc = (struct vn_cs_encoder){(uint8_t *)s->command, sizeof(s->command), 0, false};
    if (reply) vn_encode_vkSetReplyCommandStreamMESA(&s->enc, 0, &s->reply);
    return &s->enc;
}

static bool execute(struct stream *s, VkCommandTypeEXT operation, size_t bytes) {
    uint32_t seqno;
    if (bytes > sizeof(s->snapshot) || s->enc.failed ||
        nn_venus_publish(s->connection, s->command, s->enc.bytes, &seqno))
        return false;
    // WaitRingSeqno wakes an idle renderer. The separate context fence
    // orders the reply page before the native process snapshots it.
    vn_encode_vkWaitRingSeqnoMESA(begin(s, false), 0, s->ring, seqno);
    if (!control(s) || nn_venus_read(s->connection, seqno, s->snapshot, bytes))
        return false;
    s->dec = (struct vn_cs_decoder){(const uint8_t *)s->snapshot, bytes, false};
    return !bytes || s->snapshot[0] == (uint32_t)operation;
}

#define REPLY VK_COMMAND_GENERATE_REPLY_BIT_EXT
#define CALL(cmd, ...) execute(s, VK_COMMAND_TYPE_##cmd##_EXT, vn_sizeof_##cmd##_reply(__VA_ARGS__))

// Compare identical Vulkan reads with a different number of waits.
// Each reply must be present in full, from the expected physical device.
static bool benchmark(struct stream *s, VkPhysicalDevice physical,
                      const struct nn_report *report, unsigned batch, uint64_t *elapsed) {
    VkPhysicalDeviceProperties p = {0};
    const size_t size = vn_sizeof_vkGetPhysicalDeviceProperties_reply(physical, &p);
    if (!batch || report->samples % batch || size > sizeof(s->snapshot) / batch)
        return false;
    uint64_t start = nn_venus_clock_ns(s->connection);
    for (unsigned n = 0; n < report->samples; n += batch) {
        struct vn_cs_encoder *enc = begin(s, true);
        for (unsigned i = 0; i < batch; ++i)
            vn_encode_vkGetPhysicalDeviceProperties(enc, REPLY, physical, &p);
        if (!execute(s, VK_COMMAND_TYPE_vkGetPhysicalDeviceProperties_EXT, batch * size))
            return false;
        for (unsigned i = 0; i < batch; ++i) {
            uint32_t op;
            vn_cs_decoder_peek(&s->dec, sizeof(op), &op, sizeof(op));
            if (op != VK_COMMAND_TYPE_vkGetPhysicalDeviceProperties_EXT) return false;
            memset(&p, 0, sizeof(p));
            vn_decode_vkGetPhysicalDeviceProperties_reply(&s->dec, physical, &p);
            if (s->dec.failed || s->dec.available != size * (batch - i - 1) ||
                p.vendorID != report->vendor || p.deviceID != report->device ||
                p.apiVersion != report->api || p.deviceType != report->type ||
                !p.deviceName[0]) return false;
        }
    }
    const uint64_t finish = nn_venus_clock_ns(s->connection);
    if (!start || finish <= start) return false;
    *elapsed = finish - start;
    return true;
}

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

#include "wsi.h"
#include "native-render.h"
#include "transfer.h"

// Keep driver IDs distinct from process pointers. The first implementation
// enumerates one physical device for the renderer selected by the launcher.
static int enumerate(struct stream *s, struct nn_report *report) {
    vn_encode_vkEnumerateInstanceVersion(begin(s,true), REPLY, &report->version);
    if (!CALL(vkEnumerateInstanceVersion, &report->version) ||
        vn_decode_vkEnumerateInstanceVersion_reply(&s->dec, &report->version) != VK_SUCCESS ||
        s->dec.failed || report->version < VK_API_VERSION_1_2) return 2;

    VkApplicationInfo app = {
        .sType = VK_STRUCTURE_TYPE_APPLICATION_INFO,
        .pApplicationName = "Nanami", .apiVersion = VK_API_VERSION_1_2,
    };
    VkInstanceCreateInfo info = {
        .sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &app,
    };
    HANDLE(VkInstance, instance);
    vn_encode_vkCreateInstance(begin(s,true), REPLY, &info, NULL, &instance);
    if (!CALL(vkCreateInstance, &info, NULL, &instance) ||
        vn_decode_vkCreateInstance_reply(&s->dec, &info, NULL, &instance) != VK_SUCCESS ||
        s->dec.failed || !instance) return 3;

    uint32_t count = 1;
    HANDLE(VkPhysicalDevice, physical);
    vn_encode_vkEnumeratePhysicalDevices(begin(s,true), REPLY, instance, &count, &physical);
    if (!CALL(vkEnumeratePhysicalDevices, instance, &count, &physical)) return 4;
    // Validate every variable-length field against the actual destination
    // capacity before entering the generated decoder.
    if (s->dec.available != 36 || s->snapshot[2] != 1 || s->snapshot[3] ||
        s->snapshot[4] != 1 || s->snapshot[5] != 1 || s->snapshot[6]) return 5;
    VkResult rc = vn_decode_vkEnumeratePhysicalDevices_reply(&s->dec, instance, &count, &physical);
    if ((rc != VK_SUCCESS && rc != VK_INCOMPLETE) || s->dec.failed || !physical || count != 1)
        return 6;

    VkPhysicalDeviceProperties properties = {0};
    vn_encode_vkGetPhysicalDeviceProperties(begin(s,true), REPLY, physical, &properties);
    if (!CALL(vkGetPhysicalDeviceProperties, physical, &properties)) return 7;
    vn_decode_vkGetPhysicalDeviceProperties_reply(&s->dec, physical, &properties);
    if (s->dec.failed || !properties.deviceName[0]) return 8;
    report->api = properties.apiVersion;
    report->vendor = properties.vendorID;
    report->device = properties.deviceID;
    report->type = properties.deviceType;
    memcpy(report->name, properties.deviceName, sizeof(report->name));

    report->samples = 64;
    if (!benchmark(s, physical, report, 1, &report->single_ns) ||
        !benchmark(s, physical, report, 4, &report->batched_ns)) return 11;

    int status = transfer(s, instance, physical, report);
    if (status) return status;
    vn_encode_vkDestroyInstance(begin(s,false), 0, instance, NULL);
    return execute(s, VK_COMMAND_TYPE_vkDestroyInstance_EXT, 0) ? 0 : 9;
}

int nn_venus_probe(struct connection *connection, uint32_t resource, struct nn_report *report) {
    struct stream state = {
        .connection = connection, .ring = 1,
        .reply = {.resourceId = resource, .offset = 4096, .size = 4096},
    };
    struct stream *s = &state;
    VkRingCreateInfoMESA info = {
        .sType = VK_STRUCTURE_TYPE_RING_CREATE_INFO_MESA, .resourceId = resource,
        .size = 4096, .idleTimeout = 1000000,
        .headOffset = 0, .tailOffset = 64, .statusOffset = 128,
        .bufferOffset = 192, .bufferSize = sizeof(s->command), .extraOffset = 4096,
    };
    vn_encode_vkCreateRingMESA(begin(s,false), 0, s->ring, &info);
    if (!control(s)) return 1;
    int status = enumerate(s, report);
    vn_encode_vkDestroyRingMESA(begin(s,false), 0, s->ring);
    return control(s) ? status : 10;
}
