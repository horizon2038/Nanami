// Native Venus exercise with the same GLSL and pixel oracle as vulkan.c.
// This translation unit has no Linux ABI or host Vulkan loader dependency.
#include "vert.h"
#include "frag.h"
#include "comp.h"

enum { SIDE = 256, FRAME_BYTES = SIDE * SIDE * 4, FRAME_COUNT = 64 };

static bool frame_matches(struct stream *s, struct nn_report *report) {
    const unsigned words = 4096 / sizeof(uint32_t);
    for (unsigned base = 0; base < SIDE * SIDE; base += words) {
        const volatile uint32_t *page = nn_venus_page(s->connection, base / words);
        if (!page) return false;
        for (unsigned j = 0; j < words; ++j) {
            const unsigned i = base + j;
            const unsigned sum = i % SIDE + i / SIDE + 1;
            uint32_t expected = sum < SIDE ? 0xff00ff00 : 0xffff0000;
            if (sum == SIDE) continue;
            if ((page[j] ^ i) != expected) return false;
            ++report->checked;
        }
    }
    return true;
}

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

static int render_frames(struct stream *s, struct nn_report *report, VkDevice device,
                         const VkPhysicalDeviceMemoryProperties *properties,
                         VkQueue queue, VkBuffer out, VkCommandPool commands, VkFence fence) {
    VkFormat format = VK_FORMAT_B8G8R8A8_UNORM;
    HANDLE(VkImage, image);
    VkImageCreateInfo image_info = {
        .sType = VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, .imageType = VK_IMAGE_TYPE_2D,
        .format = format, .extent = {SIDE, SIDE, 1}, .mipLevels = 1, .arrayLayers = 1,
        .samples = VK_SAMPLE_COUNT_1_BIT, .tiling = VK_IMAGE_TILING_OPTIMAL,
        .usage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT,
    };
    CHECK(32, vkCreateImage, device, &image_info, NULL, &image);
    if (!image) return 32;
    VkMemoryRequirements req = {0};
    vn_encode_vkGetImageMemoryRequirements(begin(s,true), REPLY, device, image, &req);
    if (!CALL(vkGetImageMemoryRequirements, device, image, &req)) return 33;
    vn_decode_vkGetImageMemoryRequirements_reply(&s->dec, device, image, &req);
    if (s->dec.failed || s->dec.available || !req.size || !req.memoryTypeBits) return 33;
    VkMemoryAllocateInfo alloc = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = req.size,
        .memoryTypeIndex = (uint32_t)__builtin_ctz(req.memoryTypeBits),
    };
    if (alloc.memoryTypeIndex >= properties->memoryTypeCount) return 34;
    HANDLE(VkDeviceMemory, storage);
    CHECK(34, vkAllocateMemory, device, &alloc, NULL, &storage);
    if (!storage) return 34;
    CHECK(35, vkBindImageMemory, device, image, storage, 0);
    HANDLE(VkRenderPass, pass);
    VkRenderPassCreateInfo pass_info = {
        .sType = VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO, .attachmentCount = 1,
        .pAttachments = &(VkAttachmentDescription){
            .format = format, .samples = VK_SAMPLE_COUNT_1_BIT,
            .loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR, .storeOp = VK_ATTACHMENT_STORE_OP_STORE,
            .stencilLoadOp = VK_ATTACHMENT_LOAD_OP_DONT_CARE,
            .stencilStoreOp = VK_ATTACHMENT_STORE_OP_DONT_CARE,
            .initialLayout = VK_IMAGE_LAYOUT_UNDEFINED,
            .finalLayout = VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
        },
        .subpassCount = 1, .pSubpasses = &(VkSubpassDescription){
            .pipelineBindPoint = VK_PIPELINE_BIND_POINT_GRAPHICS, .colorAttachmentCount = 1,
            .pColorAttachments = &(VkAttachmentReference){0, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL},
        },
        .dependencyCount = 1, .pDependencies = &(VkSubpassDependency){
            .srcSubpass = 0, .dstSubpass = VK_SUBPASS_EXTERNAL,
            .srcStageMask = VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
            .srcAccessMask = VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT,
            .dstStageMask = VK_PIPELINE_STAGE_TRANSFER_BIT, .dstAccessMask = VK_ACCESS_TRANSFER_READ_BIT,
        },
    };
    CHECK(36, vkCreateRenderPass, device, &pass_info, NULL, &pass);
    if (!pass) return 36;
    HANDLE(VkDescriptorSetLayout, set_layout);
    VkDescriptorSetLayoutCreateInfo set_layout_info = {
        .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO, .bindingCount = 1,
        .pBindings = &(VkDescriptorSetLayoutBinding){
            .descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, .descriptorCount = 1,
            .stageFlags = VK_SHADER_STAGE_COMPUTE_BIT,
        },
    };
    CHECK(37, vkCreateDescriptorSetLayout, device, &set_layout_info, NULL, &set_layout);
    if (!set_layout) return 37;
    HANDLE(VkDescriptorPool, pool);
    VkDescriptorPoolCreateInfo pool_info = {
        .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO, .maxSets = 1, .poolSizeCount = 1,
        .pPoolSizes = &(VkDescriptorPoolSize){ VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 1 },
    };
    CHECK(38, vkCreateDescriptorPool, device, &pool_info, NULL, &pool);
    if (!pool) return 38;
    HANDLE(VkDescriptorSet, set);
    VkDescriptorSetAllocateInfo set_info = {
        .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO, .descriptorPool = pool,
        .descriptorSetCount = 1, .pSetLayouts = &set_layout,
    };
    CHECK(39, vkAllocateDescriptorSets, device, &set_info, &set);
    if (!set) return 39;
    vn_encode_vkUpdateDescriptorSets(begin(s,false), 0, device, 1, &(VkWriteDescriptorSet){
        .sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, .dstSet = set, .descriptorCount = 1,
        .descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
        .pBufferInfo = &(VkDescriptorBufferInfo){out, 0, FRAME_BYTES},
    }, 0, NULL);
    if (!execute(s, VK_COMMAND_TYPE_vkUpdateDescriptorSets_EXT, 0)) return 40;
    HANDLE(VkPipelineLayout, layout);
    VkPipelineLayoutCreateInfo layout_info = {
        .sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
        .setLayoutCount = 1, .pSetLayouts = &set_layout,
    };
    CHECK(41, vkCreatePipelineLayout, device, &layout_info, NULL, &layout);
    if (!layout) return 41;

    const uint32_t *codes[] = {vert, frag, comp};
    const size_t lengths[] = {sizeof(vert), sizeof(frag), sizeof(comp)};
    const VkShaderStageFlagBits flags[] = {
        VK_SHADER_STAGE_VERTEX_BIT, VK_SHADER_STAGE_FRAGMENT_BIT, VK_SHADER_STAGE_COMPUTE_BIT,
    };
    struct nn_object shader_ids[3];
    VkPipelineShaderStageCreateInfo stages[3];
    for (unsigned i = 0; i < 3; ++i) {
        shader_ids[i].id = ++s->last_id;
        VkShaderModule module = (VkShaderModule)&shader_ids[i];
        VkShaderModuleCreateInfo shader = {
            .sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
            .codeSize = lengths[i], .pCode = codes[i],
        };
        CHECK(42, vkCreateShaderModule, device, &shader, NULL, &module);
        if (!module) return 42;
        stages[i] = (VkPipelineShaderStageCreateInfo){
            .sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
            .stage = flags[i], .module = module, .pName = "main",
        };
    }
    VkGraphicsPipelineCreateInfo info = {
        .sType = VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
        .stageCount = 2, .pStages = stages, .layout = layout, .renderPass = pass,
        .pVertexInputState = &(VkPipelineVertexInputStateCreateInfo){
            .sType = VK_STRUCTURE_TYPE_PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO,
        },
        .pInputAssemblyState = &(VkPipelineInputAssemblyStateCreateInfo){
            .sType = VK_STRUCTURE_TYPE_PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO,
            .topology = VK_PRIMITIVE_TOPOLOGY_TRIANGLE_LIST,
        },
        .pViewportState = &(VkPipelineViewportStateCreateInfo){
            .sType = VK_STRUCTURE_TYPE_PIPELINE_VIEWPORT_STATE_CREATE_INFO,
            .viewportCount = 1, .pViewports = &(VkViewport){0, 0, SIDE, SIDE, 0, 1},
            .scissorCount = 1, .pScissors = &(VkRect2D){.extent = {SIDE, SIDE}},
        },
        .pRasterizationState = &(VkPipelineRasterizationStateCreateInfo){
            .sType = VK_STRUCTURE_TYPE_PIPELINE_RASTERIZATION_STATE_CREATE_INFO,
            .polygonMode = VK_POLYGON_MODE_FILL, .lineWidth = 1,
        },
        .pMultisampleState = &(VkPipelineMultisampleStateCreateInfo){
            .sType = VK_STRUCTURE_TYPE_PIPELINE_MULTISAMPLE_STATE_CREATE_INFO,
            .rasterizationSamples = VK_SAMPLE_COUNT_1_BIT,
        },
        .pColorBlendState = &(VkPipelineColorBlendStateCreateInfo){
            .sType = VK_STRUCTURE_TYPE_PIPELINE_COLOR_BLEND_STATE_CREATE_INFO,
            .attachmentCount = 1, .pAttachments = &(VkPipelineColorBlendAttachmentState){
                .colorWriteMask = VK_COLOR_COMPONENT_R_BIT | VK_COLOR_COMPONENT_G_BIT |
                                  VK_COLOR_COMPONENT_B_BIT | VK_COLOR_COMPONENT_A_BIT,
            },
        },
    };
    HANDLE(VkPipeline, draw);
    CHECK(43, vkCreateGraphicsPipelines, device, VK_NULL_HANDLE, 1, &info, NULL, &draw);
    if (!draw) return 43;
    VkComputePipelineCreateInfo compute_info = {
        .sType = VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO,
        .stage = stages[2], .layout = layout,
    };
    HANDLE(VkPipeline, compute);
    CHECK(44, vkCreateComputePipelines, device, VK_NULL_HANDLE, 1, &compute_info, NULL, &compute);
    if (!compute) return 44;
    HANDLE(VkImageView, view);
    VkImageViewCreateInfo view_info = {
        .sType = VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, .image = image,
        .viewType = VK_IMAGE_VIEW_TYPE_2D, .format = format,
        .subresourceRange = { VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1 },
    };
    CHECK(45, vkCreateImageView, device, &view_info, NULL, &view);
    if (!view) return 45;
    HANDLE(VkFramebuffer, framebuffer);
    VkFramebufferCreateInfo framebuffer_info = {
        .sType = VK_STRUCTURE_TYPE_FRAMEBUFFER_CREATE_INFO,
        .renderPass = pass, .attachmentCount = 1, .pAttachments = &view,
        .width = SIDE, .height = SIDE, .layers = 1,
    };
    CHECK(46, vkCreateFramebuffer, device, &framebuffer_info, NULL, &framebuffer);
    if (!framebuffer) return 46;
    HANDLE(VkCommandBuffer, cmd);
    VkCommandBufferAllocateInfo cmd_info = {
        .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
        .commandPool = commands, .commandBufferCount = 1, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY,
    };
    CHECK(47, vkAllocateCommandBuffers, device, &cmd_info, &cmd);
    if (!cmd) return 47;
    VkCommandBufferBeginInfo recording = {.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
    CHECK(48, vkBeginCommandBuffer, cmd, &recording);
    struct vn_cs_encoder *enc = begin(s,true);
    vn_encode_vkCmdBeginRenderPass(enc, 0, cmd, &(VkRenderPassBeginInfo){
        .sType = VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO, .framebuffer = framebuffer,
        .renderPass = pass, .renderArea.extent = {SIDE, SIDE}, .clearValueCount = 1,
        .pClearValues = &(VkClearValue){.color.float32 = {1, 0, 0, 1}},
    }, VK_SUBPASS_CONTENTS_INLINE);
    vn_encode_vkCmdBindPipeline(enc, 0, cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, draw);
    vn_encode_vkCmdDraw(enc, 0, cmd, 3, 1, 0, 0);
    vn_encode_vkCmdEndRenderPass(enc, 0, cmd);
    vn_encode_vkCmdCopyImageToBuffer(enc, 0, cmd, image, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, out, 1,
        &(VkBufferImageCopy){.imageSubresource = { VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1 },
                             .imageExtent = {SIDE, SIDE, 1}});
    VkMemoryBarrier barrier = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_BARRIER, .srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT,
        .dstAccessMask = VK_ACCESS_SHADER_READ_BIT | VK_ACCESS_SHADER_WRITE_BIT,
    };
    vn_encode_vkCmdPipelineBarrier(enc, 0, cmd, VK_PIPELINE_STAGE_TRANSFER_BIT,
        VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, 0, 1, &barrier, 0, NULL, 0, NULL);
    vn_encode_vkCmdBindPipeline(enc, 0, cmd, VK_PIPELINE_BIND_POINT_COMPUTE, compute);
    vn_encode_vkCmdBindDescriptorSets(enc, 0, cmd, VK_PIPELINE_BIND_POINT_COMPUTE,
        layout, 0, 1, &set, 0, NULL);
    vn_encode_vkCmdDispatch(enc, 0, cmd, SIDE * SIDE / 64, 1, 1);
    barrier.srcAccessMask = VK_ACCESS_SHADER_WRITE_BIT;
    barrier.dstAccessMask = VK_ACCESS_HOST_READ_BIT;
    vn_encode_vkCmdPipelineBarrier(enc, 0, cmd, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
        VK_PIPELINE_STAGE_HOST_BIT, 0, 1, &barrier, 0, NULL, 0, NULL);
    vn_encode_vkEndCommandBuffer(enc, REPLY, cmd);
    if (!RESULT(vkEndCommandBuffer, cmd)) return 49;

    VkSubmitInfo submit = {
        .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &cmd,
    };
    for (unsigned i = 0; i < FRAME_COUNT; ++i) {
        for (unsigned j = 0; j < FRAME_BYTES / 4096; ++j) {
            volatile uint32_t *page = nn_venus_page(s->connection, j);
            if (!page) return 50;
            for (unsigned k = 0; k < 4096 / sizeof(*page); ++k) page[k] = 0;
        }
        const uint64_t start = nn_venus_clock_ns(s->connection);
        if (!submit_frame(s, device, queue, &submit, fence)) return 51;
        const uint64_t end = nn_venus_clock_ns(s->connection);
        if (!start || end <= start) return 54;
        report->render_ns += end - start;
        if (!frame_matches(s, report)) return 55;
        ++report->frames;
    }

    // Preserve the computed readback checks. Present a fresh copy of the
    // attachment after them so the compositor receives unmodified BGRA.
    HANDLE(VkCommandBuffer, copy);
    CHECK(57, vkAllocateCommandBuffers, device, &cmd_info, &copy);
    if (!copy) return 57;
    CHECK(58, vkBeginCommandBuffer, copy, &recording);
    enc = begin(s, true);
    vn_encode_vkCmdCopyImageToBuffer(enc, 0, copy, image, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
        out, 1, &(VkBufferImageCopy){
            .imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1}, .imageExtent = {SIDE, SIDE, 1},
        });
    barrier.srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT;
    vn_encode_vkCmdPipelineBarrier(enc, 0, copy, VK_PIPELINE_STAGE_TRANSFER_BIT,
        VK_PIPELINE_STAGE_HOST_BIT, 0, 1, &barrier, 0, NULL, 0, NULL);
    vn_encode_vkEndCommandBuffer(enc, REPLY, copy);
    if (!RESULT(vkEndCommandBuffer, copy)) return 59;
    submit.pCommandBuffers = &copy;
    if (!submit_frame(s, device, queue, &submit, fence)) return 60;
    if (nn_venus_present(s->connection, SIDE, SIDE)) return 61;

    enc = begin(s, false);
    vn_encode_vkFreeCommandBuffers(enc, 0, device, commands, 1, &copy);
    vn_encode_vkFreeCommandBuffers(enc, 0, device, commands, 1, &cmd);
    vn_encode_vkDestroyFramebuffer(enc, 0, device, framebuffer, NULL);
    vn_encode_vkDestroyImageView(enc, 0, device, view, NULL);
    vn_encode_vkDestroyPipeline(enc, 0, device, compute, NULL);
    vn_encode_vkDestroyPipeline(enc, 0, device, draw, NULL);
    for (unsigned i = 0; i < 3; ++i)
        vn_encode_vkDestroyShaderModule(enc, 0, device, stages[i].module, NULL);
    vn_encode_vkDestroyPipelineLayout(enc, 0, device, layout, NULL);
    vn_encode_vkDestroyDescriptorPool(enc, 0, device, pool, NULL);
    vn_encode_vkDestroyDescriptorSetLayout(enc, 0, device, set_layout, NULL);
    vn_encode_vkDestroyRenderPass(enc, 0, device, pass, NULL);
    vn_encode_vkDestroyImage(enc, 0, device, image, NULL);
    vn_encode_vkFreeMemory(enc, 0, device, storage, NULL);
    return execute(s, VK_COMMAND_TYPE_vkFreeMemory_EXT, 0) ? 0 : 56;
}
