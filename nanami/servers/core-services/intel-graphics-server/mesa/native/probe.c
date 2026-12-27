// A headless end-to-end check for an explicitly selected real ICD.
// No WSI, loader discovery, shader cache, or dependence on a display mode.
#define VK_NO_PROTOTYPES
#include "probe.h"
#include "vert.h"
#include "frag.h"
#include "comp.h"
#include <string.h>

enum { SIDE = 256, PIXELS = SIDE * SIDE, BYTES = PIXELS * 4 };

static uint32_t memory_type(const VkPhysicalDeviceMemoryProperties *mem,
                            VkMemoryRequirements req, VkMemoryPropertyFlags flags)
{
    for (uint32_t i = 0; i < mem->memoryTypeCount; i++)
        if ((req.memoryTypeBits & (1u << i)) && (mem->memoryTypes[i].propertyFlags & flags) == flags)
            return i;
    return UINT32_MAX;
}

static VkResult check_pixels(struct nn_probe *report, const uint32_t *pixels)
{
    for (uint32_t i = 0; i < PIXELS; i++) {
        uint32_t sum = i % SIDE + i / SIDE + 1;
        uint32_t green = 0xff00ff00 ^ i;
        uint32_t red = 0xff0000ff ^ i;
        uint32_t expected = sum < SIDE ? green : red;
        // Accept either edge coverage rule, while checking the compute
        // result and both possible colors even for the diagonal.
        if (pixels[i] != expected && !(sum == SIDE && pixels[i] == green)) {
            report->bad_index = i;
            report->expected = expected;
            report->actual = pixels[i];
            return VK_ERROR_VALIDATION_FAILED_EXT;
        }
        report->checked++;
    }
    return VK_SUCCESS;
}

#define LOAD(name) \
    PFN_vk##name name = (PFN_vk##name)get(instance, "vk" #name); \
    if (!name) return VK_ERROR_INITIALIZATION_FAILED
#define CHECK(call) do { result = (call); if (result != VK_SUCCESS) goto cleanup; } while (0)

static VkResult draw(PFN_vkGetInstanceProcAddr get, VkInstance instance, struct nn_probe *report)
{
    LOAD(EnumeratePhysicalDevices);
    LOAD(GetPhysicalDeviceProperties);
    LOAD(GetPhysicalDeviceMemoryProperties);
    LOAD(GetPhysicalDeviceQueueFamilyProperties);
    LOAD(CreateDevice);
    LOAD(DestroyDevice);
    LOAD(GetDeviceQueue);
    LOAD(CreateBuffer);
    LOAD(DestroyBuffer);
    LOAD(CreateImage);
    LOAD(DestroyImage);
    LOAD(CreateImageView);
    LOAD(DestroyImageView);
    LOAD(GetBufferMemoryRequirements);
    LOAD(GetImageMemoryRequirements);
    LOAD(AllocateMemory);
    LOAD(FreeMemory);
    LOAD(MapMemory);
    LOAD(UnmapMemory);
    LOAD(BindBufferMemory);
    LOAD(BindImageMemory);
    LOAD(CreateRenderPass);
    LOAD(DestroyRenderPass);
    LOAD(CreateFramebuffer);
    LOAD(DestroyFramebuffer);
    LOAD(CreateDescriptorSetLayout);
    LOAD(DestroyDescriptorSetLayout);
    LOAD(CreateDescriptorPool);
    LOAD(DestroyDescriptorPool);
    LOAD(AllocateDescriptorSets);
    LOAD(UpdateDescriptorSets);
    LOAD(CreatePipelineLayout);
    LOAD(DestroyPipelineLayout);
    LOAD(CreateShaderModule);
    LOAD(DestroyShaderModule);
    LOAD(CreateGraphicsPipelines);
    LOAD(CreateComputePipelines);
    LOAD(DestroyPipeline);
    LOAD(CreateCommandPool);
    LOAD(DestroyCommandPool);
    LOAD(AllocateCommandBuffers);
    LOAD(BeginCommandBuffer);
    LOAD(CmdBeginRenderPass);
    LOAD(CmdBindPipeline);
    LOAD(CmdDraw);
    LOAD(CmdEndRenderPass);
    LOAD(CmdCopyImageToBuffer);
    LOAD(CmdPipelineBarrier);
    LOAD(CmdBindDescriptorSets);
    LOAD(CmdDispatch);
    LOAD(EndCommandBuffer);
    LOAD(QueueSubmit);
    LOAD(QueueWaitIdle);

    VkResult result;
    VkDevice dev = VK_NULL_HANDLE;
    VkBuffer buffer = VK_NULL_HANDLE;
    VkImage image = VK_NULL_HANDLE;
    VkImageView view = VK_NULL_HANDLE;
    VkDeviceMemory host = VK_NULL_HANDLE, storage = VK_NULL_HANDLE;
    VkRenderPass pass = VK_NULL_HANDLE;
    VkFramebuffer fb = VK_NULL_HANDLE;
    VkDescriptorSetLayout sets = VK_NULL_HANDLE;
    VkDescriptorPool pool = VK_NULL_HANDLE;
    VkPipelineLayout layout = VK_NULL_HANDLE;
    VkPipeline graphics = VK_NULL_HANDLE, compute = VK_NULL_HANDLE;
    VkCommandPool commands = VK_NULL_HANDLE;
    VkShaderModule modules[3] = { 0 };
    void *pixels = NULL;

    report->phase = 2;
    uint32_t count = 1;
    VkPhysicalDevice gpu;
    CHECK(EnumeratePhysicalDevices(instance, &count, &gpu));
    if (count != 1)
        return VK_ERROR_INCOMPATIBLE_DRIVER;
    VkPhysicalDeviceProperties props;
    GetPhysicalDeviceProperties(gpu, &props);
    report->vendor = props.vendorID;
    report->pci = props.deviceID;
    report->type = props.deviceType;
    VkQueueFamilyProperties family;
    count = 1;
    GetPhysicalDeviceQueueFamilyProperties(gpu, &count, &family);
    const unsigned required = VK_QUEUE_GRAPHICS_BIT | VK_QUEUE_COMPUTE_BIT;
    if (count != 1 || !family.queueCount || (family.queueFlags & required) != required)
        return VK_ERROR_FEATURE_NOT_PRESENT;
    VkPhysicalDeviceMemoryProperties memory;
    GetPhysicalDeviceMemoryProperties(gpu, &memory);

    report->phase = 3;
    CHECK(CreateDevice(gpu, &(VkDeviceCreateInfo){
        .sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO,
        .queueCreateInfoCount = 1, .pQueueCreateInfos = &(VkDeviceQueueCreateInfo){
            .sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
            .queueCount = 1, .pQueuePriorities = &(float){1},
        },
    }, NULL, &dev));
    VkQueue queue;
    GetDeviceQueue(dev, 0, 0, &queue);
    report->phase = 4;
    CHECK(CreateBuffer(dev, &(VkBufferCreateInfo){
        .sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = BYTES,
        .usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT | VK_BUFFER_USAGE_STORAGE_BUFFER_BIT,
    }, NULL, &buffer));
    VkMemoryRequirements req;
    GetBufferMemoryRequirements(dev, buffer, &req);
    uint32_t index = memory_type(&memory, req, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
                                             VK_MEMORY_PROPERTY_HOST_COHERENT_BIT);
    if (index == UINT32_MAX) {
        result = VK_ERROR_FEATURE_NOT_PRESENT;
        goto cleanup;
    }
    CHECK(AllocateMemory(dev, &(VkMemoryAllocateInfo){
        .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
        .allocationSize = req.size, .memoryTypeIndex = index,
    }, NULL, &host));
    CHECK(BindBufferMemory(dev, buffer, host, 0));
    CHECK(MapMemory(dev, host, 0, BYTES, 0, &pixels));
    memset(pixels, 0x5a, BYTES);

    const VkFormat format = VK_FORMAT_R8G8B8A8_UNORM;
    CHECK(CreateImage(dev, &(VkImageCreateInfo){
        .sType = VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, .imageType = VK_IMAGE_TYPE_2D,
        .format = format, .extent = { SIDE, SIDE, 1 }, .mipLevels = 1, .arrayLayers = 1,
        .samples = VK_SAMPLE_COUNT_1_BIT, .tiling = VK_IMAGE_TILING_OPTIMAL,
        .usage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT,
    }, NULL, &image));
    GetImageMemoryRequirements(dev, image, &req);
    index = memory_type(&memory, req, 0);
    if (index == UINT32_MAX) {
        result = VK_ERROR_FEATURE_NOT_PRESENT;
        goto cleanup;
    }
    CHECK(AllocateMemory(dev, &(VkMemoryAllocateInfo){
        .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
        .allocationSize = req.size, .memoryTypeIndex = index,
    }, NULL, &storage));
    CHECK(BindImageMemory(dev, image, storage, 0));
    CHECK(CreateImageView(dev, &(VkImageViewCreateInfo){
        .sType = VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO,
        .image = image, .viewType = VK_IMAGE_VIEW_TYPE_2D, .format = format,
        .subresourceRange = { VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1 },
    }, NULL, &view));
    CHECK(CreateRenderPass(dev, &(VkRenderPassCreateInfo){
        .sType = VK_STRUCTURE_TYPE_RENDER_PASS_CREATE_INFO,
        .attachmentCount = 1, .pAttachments = &(VkAttachmentDescription){
            .format = format, .samples = VK_SAMPLE_COUNT_1_BIT,
            .loadOp = VK_ATTACHMENT_LOAD_OP_CLEAR, .storeOp = VK_ATTACHMENT_STORE_OP_STORE,
            .stencilLoadOp = VK_ATTACHMENT_LOAD_OP_DONT_CARE,
            .stencilStoreOp = VK_ATTACHMENT_STORE_OP_DONT_CARE,
            .initialLayout = VK_IMAGE_LAYOUT_UNDEFINED,
            .finalLayout = VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
        },
        .subpassCount = 1, .pSubpasses = &(VkSubpassDescription){
            .pipelineBindPoint = VK_PIPELINE_BIND_POINT_GRAPHICS,
            .colorAttachmentCount = 1,
            .pColorAttachments = &(VkAttachmentReference){0, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL},
        },
        .dependencyCount = 1, .pDependencies = &(VkSubpassDependency){
            .srcSubpass = 0, .dstSubpass = VK_SUBPASS_EXTERNAL,
            .srcStageMask = VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
            .srcAccessMask = VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT,
            .dstStageMask = VK_PIPELINE_STAGE_TRANSFER_BIT, .dstAccessMask = VK_ACCESS_TRANSFER_READ_BIT,
        },
    }, NULL, &pass));
    CHECK(CreateFramebuffer(dev, &(VkFramebufferCreateInfo){
        .sType = VK_STRUCTURE_TYPE_FRAMEBUFFER_CREATE_INFO, .renderPass = pass,
        .attachmentCount = 1, .pAttachments = &view, .width = SIDE, .height = SIDE, .layers = 1,
    }, NULL, &fb));

    report->phase = 5;
    CHECK(CreateDescriptorSetLayout(dev, &(VkDescriptorSetLayoutCreateInfo){
        .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO,
        .bindingCount = 1, .pBindings = &(VkDescriptorSetLayoutBinding){
            .descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, .descriptorCount = 1,
            .stageFlags = VK_SHADER_STAGE_COMPUTE_BIT,
        },
    }, NULL, &sets));
    CHECK(CreateDescriptorPool(dev, &(VkDescriptorPoolCreateInfo){
        .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO, .maxSets = 1,
        .poolSizeCount = 1, .pPoolSizes = &(VkDescriptorPoolSize){VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 1},
    }, NULL, &pool));
    VkDescriptorSet set;
    CHECK(AllocateDescriptorSets(dev, &(VkDescriptorSetAllocateInfo){
        .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO,
        .descriptorPool = pool, .descriptorSetCount = 1, .pSetLayouts = &sets,
    }, &set));
    UpdateDescriptorSets(dev, 1, &(VkWriteDescriptorSet){
        .sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, .dstSet = set,
        .descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, .descriptorCount = 1,
        .pBufferInfo = &(VkDescriptorBufferInfo){ buffer, 0, BYTES },
    }, 0, NULL);
    CHECK(CreatePipelineLayout(dev, &(VkPipelineLayoutCreateInfo){
        .sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
        .setLayoutCount = 1, .pSetLayouts = &sets,
    }, NULL, &layout));

    const uint32_t *codes[] = { vert, frag, comp };
    const size_t sizes[] = { sizeof(vert), sizeof(frag), sizeof(comp) };
    const VkShaderStageFlagBits bits[] = {
        VK_SHADER_STAGE_VERTEX_BIT, VK_SHADER_STAGE_FRAGMENT_BIT, VK_SHADER_STAGE_COMPUTE_BIT,
    };
    VkPipelineShaderStageCreateInfo stages[3];
    for (int i = 0; i < 3; i++) {
        CHECK(CreateShaderModule(dev, &(VkShaderModuleCreateInfo){
            .sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO,
            .codeSize = sizes[i], .pCode = codes[i],
        }, NULL, &modules[i]));
        stages[i] = (VkPipelineShaderStageCreateInfo){
            .sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
            .stage = bits[i], .module = modules[i], .pName = "main",
        };
    }
    report->phase = 6;
    CHECK(CreateGraphicsPipelines(dev, VK_NULL_HANDLE, 1, &(VkGraphicsPipelineCreateInfo){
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
    }, NULL, &graphics));
    CHECK(CreateComputePipelines(dev, VK_NULL_HANDLE, 1, &(VkComputePipelineCreateInfo){
        .sType = VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO, .layout = layout, .stage = stages[2],
    }, NULL, &compute));

    report->phase = 7;
    CHECK(CreateCommandPool(dev, &(VkCommandPoolCreateInfo){
        .sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO,
    }, NULL, &commands));
    VkCommandBuffer cmd;
    CHECK(AllocateCommandBuffers(dev, &(VkCommandBufferAllocateInfo){
        .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO, .commandPool = commands,
        .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY, .commandBufferCount = 1,
    }, &cmd));
    CHECK(BeginCommandBuffer(cmd, &(VkCommandBufferBeginInfo){
        .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
        .flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT,
    }));
    CmdBeginRenderPass(cmd, &(VkRenderPassBeginInfo){
        .sType = VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO,
        .renderPass = pass, .framebuffer = fb, .renderArea.extent = {SIDE, SIDE},
        .clearValueCount = 1, .pClearValues = &(VkClearValue){ .color.float32 = {1, 0, 0, 1} },
    }, VK_SUBPASS_CONTENTS_INLINE);
    CmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, graphics);
    CmdDraw(cmd, 3, 1, 0, 0);
    CmdEndRenderPass(cmd);
    CmdCopyImageToBuffer(cmd, image, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, buffer, 1,
        &(VkBufferImageCopy){ .imageSubresource = { VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1 },
                             .imageExtent = {SIDE, SIDE, 1} });
    CmdPipelineBarrier(cmd, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
        0, 1, &(VkMemoryBarrier){
            .sType = VK_STRUCTURE_TYPE_MEMORY_BARRIER, .srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT,
            .dstAccessMask = VK_ACCESS_SHADER_READ_BIT | VK_ACCESS_SHADER_WRITE_BIT,
        }, 0, NULL, 0, NULL);
    CmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, compute);
    CmdBindDescriptorSets(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, layout, 0, 1, &set, 0, NULL);
    CmdDispatch(cmd, PIXELS / 64, 1, 1);
    CmdPipelineBarrier(cmd, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_PIPELINE_STAGE_HOST_BIT,
        0, 1, &(VkMemoryBarrier){
            .sType = VK_STRUCTURE_TYPE_MEMORY_BARRIER, .srcAccessMask = VK_ACCESS_SHADER_WRITE_BIT,
            .dstAccessMask = VK_ACCESS_HOST_READ_BIT,
        }, 0, NULL, 0, NULL);
    CHECK(EndCommandBuffer(cmd));
    report->phase = 8;
    CHECK(QueueSubmit(queue, 1, &(VkSubmitInfo){
        .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &cmd,
    }, VK_NULL_HANDLE));
    report->phase = 9;
    CHECK(QueueWaitIdle(queue));
    report->phase = 10;
    result = check_pixels(report, pixels);
cleanup:
    if (dev) {
        if (commands) DestroyCommandPool(dev, commands, NULL);
        if (compute) DestroyPipeline(dev, compute, NULL);
        if (graphics) DestroyPipeline(dev, graphics, NULL);
        for (int i = 0; i < 3; i++)
            if (modules[i]) DestroyShaderModule(dev, modules[i], NULL);
        if (layout) DestroyPipelineLayout(dev, layout, NULL);
        if (pool) DestroyDescriptorPool(dev, pool, NULL);
        if (sets) DestroyDescriptorSetLayout(dev, sets, NULL);
        if (fb) DestroyFramebuffer(dev, fb, NULL);
        if (pass) DestroyRenderPass(dev, pass, NULL);
        if (view) DestroyImageView(dev, view, NULL);
        if (image) DestroyImage(dev, image, NULL);
        if (storage) FreeMemory(dev, storage, NULL);
        if (pixels) UnmapMemory(dev, host);
        if (buffer) DestroyBuffer(dev, buffer, NULL);
        if (host) FreeMemory(dev, host, NULL);
        DestroyDevice(dev, NULL);
    }
    return result;
}

int nn_check_rendering(PFN_vkGetInstanceProcAddr get, struct nn_probe *report)
{
    if (!get || !report)
        return VK_ERROR_INITIALIZATION_FAILED;
    *report = (struct nn_probe){ .phase = 1 };
    VkInstance instance = VK_NULL_HANDLE;
    LOAD(CreateInstance);
    VkResult result = CreateInstance(&(VkInstanceCreateInfo){
        .sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
        .pApplicationInfo = &(VkApplicationInfo){
            .sType = VK_STRUCTURE_TYPE_APPLICATION_INFO,
            .pApplicationName = "Nanami RCS", .apiVersion = VK_API_VERSION_1_2,
        },
    }, NULL, &instance);
    if (result != VK_SUCCESS)
        return result;
    LOAD(DestroyInstance);
    result = draw(get, instance, report);
    DestroyInstance(instance, NULL);
    return result;
}
