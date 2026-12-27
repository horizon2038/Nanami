// A white-box transport benchmark and end-to-end native Vulkan workload.
#include "internal.h"

#include "native-present.h"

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

#include "native-render.h"

#include "native-blend.h"

static int exercise(const struct nn_venus_device *session, void *userdata) {
    struct nn_report *report = userdata;
    VkDevice device = session->device;
    struct stream *s = ((const struct nn_object *)device)->stream;
    VkPhysicalDevice physical = session->physical;
    VkQueue queue = session->queue;
    VkCommandPool pool = session->pool;
    VkBuffer buffer = session->staging;
    VkFence fence = s->platform->copy_done;
    const VkPhysicalDeviceProperties *props = session->properties;
    const struct nn_venus_info *info = nn_venus_device_info(session);
    if (!info || info->device_type != (uint32_t)props->deviceType ||
        info->vendor_id != props->vendorID || info->device_id != props->deviceID ||
        info->api_version != props->apiVersion || info->driver_version != props->driverVersion ||
        (info->features & ~info->queried) || !(info->features & NN_HOST_VISIBLE))
        return 10;
    report->info = *info;
    report->version = session->version;
    report->api = props->apiVersion;
    report->vendor = props->vendorID;
    report->device = props->deviceID;
    report->type = props->deviceType;
    memcpy(report->name, props->deviceName, sizeof(report->name));
    report->family = session->family;
    report->map_ns = session->map_ns;
    report->samples = 64;
    if (!benchmark(s, physical, report, 1, &report->single_ns) ||
        !benchmark(s, physical, report, 4, &report->batched_ns)) return 11;

    enum { PAGE_BYTES = 4096, PAGES = 16, WORDS = PAGE_BYTES / sizeof(uint32_t) };
    for (unsigned i = 0; i < PAGES; ++i) {
        volatile uint32_t *data = nn_venus_page(s->connection, i);
        if (!data) return 22;
        for (unsigned j = 0; j < WORDS; ++j) data[j] = 0;
    }

    VkCommandBufferAllocateInfo cmd_info = {
        .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = pool,
        .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 1,
    };
    HANDLE(VkCommandBuffer, cmd);
    CHECK(24, vkAllocateCommandBuffers, device, &cmd_info, &cmd);
    if (!cmd) return 24;
    VkCommandBufferBeginInfo recording = {
        .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
        .flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT,
    };
    CHECK(25, vkBeginCommandBuffer, cmd, &recording);
    struct vn_cs_encoder *enc = begin(s, true);
    const uint32_t pattern = 0x739af124;
    // A distinct pattern per page detects swapped and repeated aliases.
    for (unsigned i = 0; i < PAGES; ++i)
        vn_encode_vkCmdFillBuffer(enc, 0, cmd, buffer, i * PAGE_BYTES, PAGE_BYTES, pattern ^ i);
    VkMemoryBarrier barrier = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_BARRIER,
        .srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT, .dstAccessMask = VK_ACCESS_HOST_READ_BIT,
    };
    vn_encode_vkCmdPipelineBarrier(enc, 0, cmd, VK_PIPELINE_STAGE_TRANSFER_BIT,
        VK_PIPELINE_STAGE_HOST_BIT, 0, 1, &barrier, 0, NULL, 0, NULL);
    vn_encode_vkEndCommandBuffer(enc, REPLY, cmd);
    if (!RESULT(vkEndCommandBuffer, cmd)) return 26;

    VkSubmitInfo submit = {
        .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &cmd,
    };
    uint64_t start = nn_venus_clock_ns(s->connection);
    CHECK(28, vkQueueSubmit, queue, 1, &submit, fence);
    CHECK(29, vkWaitForFences, device, 1, &fence, VK_TRUE, 5000000000ull);
    uint64_t finish = nn_venus_clock_ns(s->connection);
    if (!start || finish <= start) return 29;
    report->submit_ns = finish - start;
    for (unsigned i = 0; i < PAGES; ++i) {
        volatile uint32_t *data = nn_venus_page(s->connection, i);
        for (unsigned j = 0; j < WORDS; ++j) {
            if (data[j] != (pattern ^ i)) return 30;
            report->verified += sizeof(*data);
        }
    }

    struct blend_test test = {session, report};
    int status = nn_venus_with_compositor(session, test_blend, &test);
    if (status) return status;
    return render_frames(s, report, device, session->memory, queue, buffer, pool, fence, session);
}

int nn_venus_probe(struct connection *connection, uint32_t resource, struct nn_report *report) {
    return nn_venus_run(connection, resource, FRAME_BYTES, exercise, report);
}
