#include "internal.h"
#include "wsi.h"
#include "commands.h"
#include "transfer.h"
#include "device.h"

const struct nn_venus_info *nn_venus_device_info(const struct nn_venus_device *session) {
    return session ? &session->info : NULL;
}

uint64_t nn_venus_now(const struct nn_venus_device *session) {
    struct platform *p = platform_of(session->device);
    return p ? nn_venus_clock_ns(p->stream->connection) : 0;
}

// Keep driver IDs distinct from process pointers. The first implementation
// enumerates one physical device for the renderer selected by the launcher.
static int enumerate(struct stream *s, VkDeviceSize bytes, nn_venus_application app_fn, void *data) {
    uint32_t version = 0;
    vn_encode_vkEnumerateInstanceVersion(begin(s,true), REPLY, &version);
    if (!CALL(vkEnumerateInstanceVersion, &version) ||
        vn_decode_vkEnumerateInstanceVersion_reply(&s->dec, &version) != VK_SUCCESS ||
        s->dec.failed || version < VK_API_VERSION_1_2) return 2;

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

    VkPhysicalDeviceProperties2 properties = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2,
    };
    VkPhysicalDeviceMemoryProperties memory = {0};
    struct nn_venus_device session = {
        .instance = instance, .physical = physical, .version = version,
        .properties = &properties.properties, .memory = &memory, .capacity = bytes,
    };
    struct staging_memory staging = {0};
    int status = inspect_device(s, physical, &properties, &memory, &session.info, &staging)
               ? with_device(s, &session, staging, app_fn, data) : 7;
    vn_encode_vkDestroyInstance(begin(s,false), 0, instance, NULL);
    return execute(s, VK_COMMAND_TYPE_vkDestroyInstance_EXT, 0) ? status : 9;
}

int nn_venus_run(struct connection *connection, uint32_t resource, VkDeviceSize staging_bytes,
                 nn_venus_application app_fn, void *userdata) {
    if (!connection || !resource || !app_fn || !staging_bytes) return 1;
    struct stream state = {
        .connection = connection, .ring = 1, .ring_bytes = nn_venus_ring_bytes(),
        .reply = {.resourceId = resource, .offset = 4096, .size = 4096},
    };
    struct stream *s = &state;
    VkRingCreateInfoMESA info = {
        .sType = VK_STRUCTURE_TYPE_RING_CREATE_INFO_MESA, .resourceId = resource,
        .size = 4096, .idleTimeout = 1000000,
        .headOffset = 0, .tailOffset = 64, .statusOffset = 128,
        .bufferOffset = 192, .bufferSize = s->ring_bytes, .extraOffset = 4096,
    };
    vn_encode_vkCreateRingMESA(begin(s,false), 0, s->ring, &info);
    if (!control(s)) return 1;
    int status = enumerate(s, staging_bytes, app_fn, userdata);
    vn_encode_vkDestroyRingMESA(begin(s,false), 0, s->ring);
    return control(s) ? status : 10;
}

static int staging_copy(struct platform *p, size_t offset, void *memory, size_t bytes,
                        bool upload) {
    if (!p || p->lost || !memory || offset > p->capacity || bytes > p->capacity - offset)
        return -1;
    uint8_t *out = memory;
    while (bytes) {
        volatile uint32_t *page = nn_venus_page(p->stream->connection, offset / 4096);
        if (!page) return -1;
        size_t part = 4096 - offset % 4096;
        if (part > bytes) part = bytes;
        uint8_t *mapped = (uint8_t *)page + offset % 4096;
        if (upload) memcpy(mapped, out, part);
        else memcpy(out, mapped, part);
        out += part;
        offset += part;
        bytes -= part;
    }
    return 0;
}

int nn_venus_read_staging(const struct nn_venus_device *session, size_t offset,
                          void *dst, size_t bytes) {
    return staging_copy(platform_of(session->device), offset, dst, bytes, false);
}

#include "blend.h"
