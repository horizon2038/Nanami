#include "storage.h"
#include "compose.h"

uint64_t nn_venus_compositor_device(const struct nn_venus_device *session) {
    return ((uint64_t)session->properties->deviceType << 32) | session->properties->vendorID;
}

struct nn_venus_compositor {
    struct platform *platform;
    VkCommandBuffer command;
};

static bool plane_fits(struct nn_venus_plane plane, size_t row, size_t height) {
    return plane.address && plane.pitch >= row && plane.bytes >= row &&
        height - 1 <= (plane.bytes - row) / plane.pitch &&
        plane.bytes <= UINTPTR_MAX - (uintptr_t)plane.address;
}

static bool copy_rows(struct platform *p, size_t offset, struct nn_venus_plane plane,
                      size_t row, size_t height, bool upload) {
    if (plane.pitch == row)
        return !staging_copy(p, offset, plane.address, row * height, upload);
    for (size_t y = 0; y < height; ++y) {
        uint8_t *address = (uint8_t *)plane.address + y * plane.pitch;
        if (staging_copy(p, offset + y * row, address, row, upload)) return false;
    }
    return true;
}

VkResult nn_venus_blend(struct nn_venus_compositor *compositor,
                        struct nn_venus_plane destination, struct nn_venus_plane source,
                        uint32_t width, uint32_t height, uint8_t opacity) {
    return nn_venus_blend_timed(compositor, destination, source, width, height, opacity, NULL);
}

VkResult nn_venus_blend_timed(struct nn_venus_compositor *compositor,
                              struct nn_venus_plane destination, struct nn_venus_plane source,
                              uint32_t width, uint32_t height, uint8_t opacity, uint64_t *stamps) {
    return nn_venus_blend_layers(compositor, destination, &source, 1, width, height, opacity, stamps);
}

enum { DISPATCH_WORDS = 6 };

void *nn_venus_compositor_page(struct nn_venus_compositor *compositor, size_t index,
                               size_t pixel_offset) {
    if (!compositor || pixel_offset != DISPATCH_WORDS * sizeof(uint32_t)) return NULL;
    struct platform *p = compositor->platform;
    if (p->lost || index >= p->capacity / 4096) return NULL;
    return (void *)nn_venus_page(p->stream->connection, index);
}

static VkResult blend_planes(struct nn_venus_compositor *compositor,
                               struct nn_venus_plane destination, const struct nn_venus_plane *sources,
                               uint32_t layers, uint32_t width, uint32_t height, uint32_t opacity,
                               uint64_t *stamps) {
    if (!compositor || !width || !height || !layers || layers > NN_VENUS_MAX_LAYERS)
        return VK_ERROR_INITIALIZATION_FAILED;
    struct platform *p = compositor->platform;
    if (p->lost) return VK_ERROR_DEVICE_LOST;
    uint64_t count = (uint64_t)width * height;
    uint32_t header[DISPATCH_WORDS];
    if (p->capacity < sizeof(header) || count > (p->capacity - sizeof(header)) / (4 * (layers + 1)) ||
        count > 65535 * 64) return VK_ERROR_OUT_OF_DEVICE_MEMORY;
    size_t row = width * 4;
    if (sources && !plane_fits(destination, row, height)) return VK_ERROR_INITIALIZATION_FAILED;
    for (uint32_t i = 0; sources && i < layers; ++i)
        if (!plane_fits(sources[i], row, height)) return VK_ERROR_INITIALIZATION_FAILED;

    if (stamps) stamps[0] = nn_venus_clock_ns(p->stream->connection);
    header[0] = (count + 63) / 64;
    header[1] = header[2] = 1;
    header[3] = count;
    header[4] = opacity;
    header[5] = layers;
    if (staging_copy(p, 0, header, sizeof(header), true) ||
        (sources && !copy_rows(p, sizeof(header), destination, row, height, true)))
        return VK_ERROR_MEMORY_MAP_FAILED;
    for (uint32_t i = 0; sources && i < layers; ++i)
        if (!copy_rows(p, sizeof(header) + (i + 1) * count * 4, sources[i], row, height, true))
            return VK_ERROR_MEMORY_MAP_FAILED;
    VkSubmitInfo submit = {
        .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1,
        .pCommandBuffers = &compositor->command,
    };
    if (stamps) stamps[1] = nn_venus_clock_ns(p->stream->connection);
    if (!submit_frame(p->stream, p->device, p->queue, &submit, p->copy_done)) {
        p->lost = true;
        return VK_ERROR_DEVICE_LOST;
    }
    if (stamps) stamps[2] = nn_venus_clock_ns(p->stream->connection);
    if (sources && !copy_rows(p, sizeof(header), destination, row, height, false))
        return VK_ERROR_MEMORY_MAP_FAILED;
    if (stamps) stamps[3] = nn_venus_clock_ns(p->stream->connection);
    return VK_SUCCESS;
}

VkResult nn_venus_blend_layers(struct nn_venus_compositor *compositor,
                               struct nn_venus_plane destination, const struct nn_venus_plane *sources,
                               uint32_t layers, uint32_t width, uint32_t height, uint32_t opacity,
                               uint64_t *stamps) {
    if (!sources) return VK_ERROR_INITIALIZATION_FAILED;
    return blend_planes(compositor, destination, sources, layers, width, height, opacity, stamps);
}

VkResult nn_venus_blend_mapped(struct nn_venus_compositor *compositor, uint32_t layers,
                               uint32_t pixels, uint32_t opacity, uint64_t *stamps) {
    return blend_planes(compositor, (struct nn_venus_plane){0}, NULL, layers, pixels, 1,
                        opacity, stamps);
}

int nn_venus_with_compositor(const struct nn_venus_device *session, nn_venus_paint paint,
                             void *user) {
    struct platform *p = session ? platform_of(session->device) : NULL;
    if (!p || p->lost || !paint || p->capacity > session->properties->limits.maxStorageBufferRange)
        return 1;
    struct stream *s = p->stream;
    VkDevice device = p->device;
    struct storage_bindings storage;
    int status = bind_storage(s, device, p->staging, p->capacity, &storage);
    if (status) return status;
    HANDLE(VkShaderModule, module);
    VkShaderModuleCreateInfo shader = {
        .sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
        .codeSize = sizeof(blend_spv), .pCode = blend_spv,
    };
    CHECK(71, vkCreateShaderModule, device, &shader, NULL, &module);
    if (!module) return 71;
    HANDLE(VkPipeline, pipeline);
    VkComputePipelineCreateInfo compute = {
        .sType = VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
        .stage = {
            .sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
            .stage = VK_SHADER_STAGE_COMPUTE_BIT, .module = module, .pName = "main",
        },
        .layout = storage.layout,
    };
    CHECK(72, vkCreateComputePipelines, device, VK_NULL_HANDLE, 1, &compute, NULL, &pipeline);
    if (!pipeline) return 72;
    HANDLE(VkCommandBuffer, cmd);
    VkCommandBufferAllocateInfo allocation = {
        .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
        .commandPool = p->pool, .commandBufferCount = 1, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY,
    };
    CHECK(73, vkAllocateCommandBuffers, device, &allocation, &cmd);
    if (!cmd) return 73;
    VkCommandBufferBeginInfo recording = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
    CHECK(74, vkBeginCommandBuffer, cmd, &recording);
    struct vn_cs_encoder *enc = begin(s, true);
    VkMemoryBarrier barrier = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_BARRIER,
        .srcAccessMask = VK_ACCESS_HOST_WRITE_BIT,
        .dstAccessMask = VK_ACCESS_INDIRECT_COMMAND_READ_BIT | VK_ACCESS_SHADER_READ_BIT |
                         VK_ACCESS_SHADER_WRITE_BIT,
    };
    vn_encode_vkCmdPipelineBarrier(enc, 0, cmd, VK_PIPELINE_STAGE_HOST_BIT,
        VK_PIPELINE_STAGE_DRAW_INDIRECT_BIT | VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
        0, 1, &barrier, 0, NULL, 0, NULL);
    vn_encode_vkCmdBindPipeline(enc, 0, cmd, VK_PIPELINE_BIND_POINT_COMPUTE, pipeline);
    vn_encode_vkCmdBindDescriptorSets(enc, 0, cmd, VK_PIPELINE_BIND_POINT_COMPUTE,
        storage.layout, 0, 1, &storage.set, 0, NULL);
    vn_encode_vkCmdDispatchIndirect(enc, 0, cmd, p->staging, 0);
    barrier.srcAccessMask = VK_ACCESS_SHADER_WRITE_BIT;
    barrier.dstAccessMask = VK_ACCESS_HOST_READ_BIT;
    vn_encode_vkCmdPipelineBarrier(enc, 0, cmd, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
        VK_PIPELINE_STAGE_HOST_BIT, 0, 1, &barrier, 0, NULL, 0, NULL);
    vn_encode_vkEndCommandBuffer(enc, REPLY, cmd);
    if (!RESULT(vkEndCommandBuffer, cmd)) return 75;

    struct nn_venus_compositor compositor = {p, cmd};
    status = paint(&compositor, user);
    if (p->lost) return 76;
    enc = begin(s, false);
    vn_encode_vkFreeCommandBuffers(enc, 0, device, p->pool, 1, &cmd);
    vn_encode_vkDestroyPipeline(enc, 0, device, pipeline, NULL);
    vn_encode_vkDestroyShaderModule(enc, 0, device, module, NULL);
    release_storage(enc, device, &storage);
    return execute(s, VK_COMMAND_TYPE_vkDestroyDescriptorSetLayout_EXT, 0) ? status : 77;
}
