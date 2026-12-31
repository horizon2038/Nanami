/* Offscreen Vulkan draw, transfer, compute and checked CPU readback.
 * Explicit driver selection keeps software fallback out of hardware results. */
#define _POSIX_C_SOURCE 200809L
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
#include <vulkan/vulkan.h>
#include "vert.h"
#include "frag.h"
#include "comp.h"
#include "wsi.h"
#include "x11-readback.h"
#include "dri3.h"
#include "engine.h"

enum { SIDE = 256, BYTES = SIDE * SIDE * 4, FRAMES = 64 };

void present_kms(const uint32_t *pixels, uint32_t side, int use_gbm, int atomic);
static VkDevice device;
static VkPhysicalDeviceMemoryProperties memory;

static void check(VkResult result, const char *operation) {
    if (result != VK_SUCCESS) {
        fprintf(stderr, "%s returned %d\n", operation, result);
        exit(EXIT_FAILURE);
    }
}
#define VK(call) check((call), #call)

static uint64_t now_ns(void) {
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t)) {
        perror("clock_gettime");
        exit(EXIT_FAILURE);
    }
    return (uint64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

// An uncached coherent type can precede a cached coherent type. Preserve
// the implementation order within each group and honor the DMA-BUF mask.
static uint32_t memory_type(VkMemoryRequirements req, VkMemoryPropertyFlags required,
                            VkMemoryPropertyFlags preferred) {
    uint32_t first = memory.memoryTypeCount;
    for (uint32_t i = 0; i < memory.memoryTypeCount; ++i) {
        VkMemoryPropertyFlags flags = memory.memoryTypes[i].propertyFlags;
        if (!(req.memoryTypeBits & (1u << i)) || (flags & required) != required) continue;
        if ((flags & preferred) == preferred) return i;
        if (first == memory.memoryTypeCount) first = i;
    }
    if (first != memory.memoryTypeCount) return first;
    fprintf(stderr, "No compatible memory type for flags %#x\n", required);
    exit(EXIT_FAILURE);
}

static VkDeviceMemory allocate(VkMemoryRequirements req, VkMemoryPropertyFlags required,
                               VkMemoryPropertyFlags preferred) {
    VkMemoryAllocateInfo info = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO, .allocationSize = req.size,
        .memoryTypeIndex = memory_type(req, required, preferred),
    };
    VkDeviceMemory allocation;
    VK(vkAllocateMemory(device, &info, NULL, &allocation));
    return allocation;
}

static VkImage linear_target(uint32_t width, uint32_t height) {
    VkImage image;
    VkImageCreateInfo image_info = {
        .sType = VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO,
        .imageType = VK_IMAGE_TYPE_2D, .format = VK_FORMAT_B8G8R8A8_UNORM,
        .extent = {width, height, 1}, .mipLevels = 1, .arrayLayers = 1,
        .samples = VK_SAMPLE_COUNT_1_BIT, .tiling = VK_IMAGE_TILING_LINEAR,
        .usage = VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT,
        .sharingMode = VK_SHARING_MODE_EXCLUSIVE, .initialLayout = VK_IMAGE_LAYOUT_UNDEFINED,
    };
    VK(vkCreateImage(device, &image_info, NULL, &image));
    return image;
}

// Start small before the pressure test leaves any large idle allocations.
// Retire all three images at each size before requesting the next set.
static void resize_targets(uint32_t type) {
    for (unsigned i = 0; i <= 16; ++i) {
        unsigned step = i <= 8 ? 16 + i : 32 - i;
        VkImage images[3];
        VkDeviceMemory storage[3];
        for (unsigned j = 0; j < 3; ++j) {
            images[j] = linear_target(80 * step, 45 * step);
            VkMemoryRequirements req;
            vkGetImageMemoryRequirements(device, images[j], &req);
            storage[j] = allocate(req, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, 0);
            VK(vkBindImageMemory(device, images[j], storage[j], 0));
        }
        if (i == 8) {
            // WebKitWebProcess request seen on UHD 630. With three live
            // FHD targets the total crosses 64 MiB in the 128 MiB pool.
            VkDeviceMemory webkit;
            VkMemoryAllocateInfo info = {
                .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
                .allocationSize = 42840132, .memoryTypeIndex = type,
            };
            VK(vkAllocateMemory(device, &info, NULL, &webkit));
            printf("Observer allocated %" PRIu64 " bytes with three FHD targets\n",
                   info.allocationSize);
            vkFreeMemory(device, webkit, NULL);
        }
        for (unsigned j = 0; j < 3; ++j) {
            vkDestroyImage(device, images[j], NULL);
            vkFreeMemory(device, storage[j], NULL);
        }
    }
    puts("Observer resized three images from 1280x720 to 1920x1080 and back");
}

// Fill the space left by the large requests with the page-rounded size
// of a 1,920,000-byte Zink allocation. Releasing one large allocation
// must allow a new image bind on the same device and memory type.
static void image_under_pressure(uint32_t type, VkDeviceMemory release) {
    enum { IMAGE_BYTES = (800 * 600 * 4 + 4095) & ~4095, LIMIT = (128 << 20) / IMAGE_BYTES + 1 };
    VkImage image = linear_target(800, 600);
    VkMemoryRequirements req;
    vkGetImageMemoryRequirements(device, image, &req);
    if (req.size > IMAGE_BYTES || !(req.memoryTypeBits & (1u << type))) {
        fprintf(stderr, "Linear image requires %" PRIu64 " bytes, memory mask %#x\n",
                req.size, req.memoryTypeBits);
        exit(EXIT_FAILURE);
    }
    VkMemoryAllocateInfo info = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
        .allocationSize = IMAGE_BYTES, .memoryTypeIndex = type,
    };
    VkDeviceMemory live[LIMIT];
    unsigned count = 0;
    while (count < LIMIT) {
        VkResult result = vkAllocateMemory(device, &info, NULL, &live[count]);
        if (result == VK_ERROR_OUT_OF_DEVICE_MEMORY) break;
        VK(result);
        ++count;
    }
    if (count == LIMIT) {
        fprintf(stderr, "Expected device OOM for %u bytes\n", (unsigned)IMAGE_BYTES);
        exit(EXIT_FAILURE);
    }
    vkFreeMemory(device, release, NULL);
    VkDeviceMemory recovered;
    VK(vkAllocateMemory(device, &info, NULL, &recovered));
    VK(vkBindImageMemory(device, image, recovered, 0));
    printf("Observer bound image with %u bytes after device OOM\n", (unsigned)IMAGE_BYTES);
    vkDestroyImage(device, image, NULL);
    vkFreeMemory(device, recovered, NULL);
    while (count) vkFreeMemory(device, live[--count], NULL);
}

// Exercise the bounded Intel observer heap with individually valid requests.
// The caller continues through buffer and image binds on this same device.
static void allocation_pressure(void) {
    uint32_t type = memory_type((VkMemoryRequirements){.memoryTypeBits = UINT32_MAX},
                                VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT, 0);
    VkDeviceSize heap = memory.memoryHeaps[memory.memoryTypes[type].heapIndex].size;
    if (heap < 4 || heap > (128u << 20)) {
        fprintf(stderr, "Expected a bounded observer heap, got %" PRIu64 " bytes\n", heap);
        exit(EXIT_FAILURE);
    }
    resize_targets(type);
    VkMemoryAllocateInfo info = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO,
        .allocationSize = heap / 4, .memoryTypeIndex = type,
    };
    VkDeviceMemory live[5];
    unsigned count = 0;
    for (; count < 5; ++count) {
        VkResult result = vkAllocateMemory(device, &info, NULL, &live[count]);
        if (result == VK_ERROR_OUT_OF_DEVICE_MEMORY) break;
        VK(result);
    }
    if (count == 0 || count == 5) {
        fprintf(stderr, "Expected allocation success followed by device OOM, got %u successes\n", count);
        exit(EXIT_FAILURE);
    }
    printf("Observer device OOM after %u allocations of %" PRIu64 " bytes\n", count, info.allocationSize);
    image_under_pressure(type, live[--count]);
    while (count) vkFreeMemory(device, live[--count], NULL);
}

static VkPipelineShaderStageCreateInfo shader(VkShaderStageFlagBits stage,
                                             const uint32_t *code, size_t size) {
    VkShaderModuleCreateInfo info = {
        .sType = VK_STRUCTURE_TYPE_SHADER_MODULE_CREATE_INFO, .codeSize = size, .pCode = code,
    };
    VkShaderModule module;
    VK(vkCreateShaderModule(device, &info, NULL, &module));
    return (VkPipelineShaderStageCreateInfo){
        .sType = VK_STRUCTURE_TYPE_PIPELINE_SHADER_STAGE_CREATE_INFO,
        .stage = stage, .module = module, .pName = "main",
    };
}

static VkPipeline graphics(VkPipelineLayout layout, VkRenderPass pass, VkPipelineCreateFlags flags) {
    VkPipelineShaderStageCreateInfo stages[] = {
        shader(VK_SHADER_STAGE_VERTEX_BIT, vert, sizeof(vert)),
        shader(VK_SHADER_STAGE_FRAGMENT_BIT, frag, sizeof(frag)),
    };
    VkGraphicsPipelineCreateInfo info = {
        .sType = VK_STRUCTURE_TYPE_GRAPHICS_PIPELINE_CREATE_INFO,
        .flags = flags, .stageCount = 2, .pStages = stages, .layout = layout, .renderPass = pass,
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
    VkPipeline pipeline;
    VK(vkCreateGraphicsPipelines(device, VK_NULL_HANDLE, 1, &info, NULL, &pipeline));
    for (size_t i = 0; i < 2; ++i) {
        vkDestroyShaderModule(device, stages[i].module, NULL);
    }
    return pipeline;
}

static void barrier(VkCommandBuffer cmd, VkPipelineStageFlags source, VkAccessFlags writes,
                    VkPipelineStageFlags target, VkAccessFlags access) {
    VkMemoryBarrier b = {
        .sType = VK_STRUCTURE_TYPE_MEMORY_BARRIER, .srcAccessMask = writes, .dstAccessMask = access,
    };
    vkCmdPipelineBarrier(cmd, source, target, 0, 1, &b, 0, NULL, 0, NULL);
}

static void verify(const uint32_t *pixels, VkFormat format, unsigned client, int xrgb) {
    uint32_t background = ((format == VK_FORMAT_B8G8R8A8_UNORM) != (client != 0)) ? 0xffff0000 : 0xff0000ff;
    for (unsigned i = 0; i < SIDE * SIDE; ++i) {
        unsigned sum = i % SIDE + i / SIDE + 1;
        if (sum == SIDE) {
            continue; // Ignore the rasterization edge.
        }
        uint32_t expected = sum < SIDE ? 0xff00ff00 : background;
        expected ^= xrgb ? (i ^ (i >> 8)) << 24 : i;
        if (pixels[i] != expected) {
            fprintf(stderr, "Pixel %u expected %#x after compute, got %#x\n", i, expected, pixels[i]);
            exit(EXIT_FAILURE);
        }
    }
}

static uint32_t select_queue(VkPhysicalDevice gpu, uint32_t *timestamp_bits) {
    uint32_t count;
    vkGetPhysicalDeviceQueueFamilyProperties(gpu, &count, NULL);
    VkQueueFamilyProperties *props = calloc(count, sizeof(*props));
    if (!props) {
        exit(EXIT_FAILURE);
    }
    vkGetPhysicalDeviceQueueFamilyProperties(gpu, &count, props);
    VkQueueFlags required = VK_QUEUE_GRAPHICS_BIT | VK_QUEUE_COMPUTE_BIT;
    for (uint32_t i = 0; i < count; ++i) {
        if ((props[i].queueFlags & required) == required) {
            *timestamp_bits = props[i].timestampValidBits;
            free(props);
            return i;
        }
    }
    fprintf(stderr, "Missing graphics and compute queue\n");
    exit(EXIT_FAILURE);
}

static VkPhysicalDevice select_device(VkInstance instance, const char *target) {
    uint32_t count = 0;
    VK(vkEnumeratePhysicalDevices(instance, &count, NULL));
    VkPhysicalDevice *devices = calloc(count, sizeof(*devices));
    if (!devices) {
        exit(EXIT_FAILURE);
    }
    VK(vkEnumeratePhysicalDevices(instance, &count, devices));
    for (uint32_t i = 0; i < count; ++i) {
        VkPhysicalDeviceProperties props;
        vkGetPhysicalDeviceProperties(devices[i], &props);
        if (props.apiVersion < VK_API_VERSION_1_2) {
            continue;
        }
        VkPhysicalDeviceDriverProperties driver = {
            .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRIVER_PROPERTIES,
        };
        VkPhysicalDeviceProperties2 query = {
            .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2, .pNext = &driver,
        };
        vkGetPhysicalDeviceProperties2(devices[i], &query);
        printf("device=%s type=%u driver=%s driver-id=%u vendor=%#x pci=%#x\n",
               props.deviceName, props.deviceType, driver.driverName, driver.driverID,
               props.vendorID, props.deviceID);
        int cpu = props.deviceType == VK_PHYSICAL_DEVICE_TYPE_CPU;
        int intel = props.deviceType == VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU && props.vendorID == 0x8086;
        int venus = driver.driverID == VK_DRIVER_ID_MESA_VENUS;
        if ((!strcmp(target, "lvp") && cpu && driver.driverID == VK_DRIVER_ID_MESA_LLVMPIPE) ||
            (!strcmp(target, "venus-lvp") && cpu && venus && strstr(props.deviceName, "llvmpipe")) ||
            (!strcmp(target, "intel") && intel && driver.driverID == VK_DRIVER_ID_INTEL_OPEN_SOURCE_MESA) ||
            (!strcmp(target, "venus-intel") && intel && venus)) {
            VkPhysicalDevice selected = devices[i];
            free(devices);
            return selected;
        }
    }
    fprintf(stderr, "Required Vulkan 1.2 driver %s missing\n", target);
    exit(EXIT_FAILURE);
}

#include "multi.h"
#include "external.h"
#include "timeline.h"
#include "timestamp.h"
#include "record.h"
#include "intel-compile.h"

int main(int argc, char **argv) {
    if (sharing_mode(argc, argv) != NO_SHARING)
        return share_memory(argv);
    if (argc == 3 && (!strcmp(argv[2], "multi") || !strcmp(argv[2], "recovery")))
        return multi(argv, !strcmp(argv[2], "recovery"));
    return render(argc, argv, 0, -1, 0);
}

static int render(int argc, char **argv, unsigned client, int gate, int abrupt) {
    enum sharing_mode external = sharing_mode(argc, argv);
    int sync_fd = queue_test(external) || external == SHARED_SYNC;
    int fence_fd = queue_test(external) || external == SHARED_FENCE;
    int compile = argc == 3 && !strcmp(argv[1], "intel") && !strcmp(argv[2], "compile");
    int timestamp = argc == 3 && !strcmp(argv[2], "timestamp");
    int record = argc == 3 && !strcmp(argv[2], "record");
    int transfer = argc == 3 && !strcmp(argv[2], "transfer");
    int timeline = transfer || (argc == 3 && !strcmp(argv[2], "timeline"));
    int pressure = argc == 4 && !strcmp(argv[1], "venus-intel") &&
                   !strcmp(argv[2], "future") && !strcmp(argv[3], "--pressure");
    int future = pressure || (argc == 3 && !strcmp(argv[2], "future"));
    int imported = argc == 3 && !strcmp(argv[2], "dri3-vk");
    int stream = imported || (argc == 3 && !strcmp(argv[2], "dri3-cpu"));
    int flips = argc == 3 && !strcmp(argv[2], "dri3-flip");
    int dri3 = stream || flips || (argc == 3 && !strcmp(argv[2], "dri3"));
    int xfce = argc == 3 && !strcmp(argv[2], "xfce");
    int x11 = xfce || (argc == 3 && !strcmp(argv[2], "x11"));
    enum wsi_platform platform = x11 ? XCB : HEADLESS;
#ifdef NANAMI_VK_WAYLAND
    if (argc == 3 && !strcmp(argv[2], "wayland")) platform = WAYLAND;
#endif
    int swap = platform != HEADLESS || (argc == 3 && !strcmp(argv[2], "swap"));
    int gbm = argc == 3 && !strcmp(argv[2], "gbm");
    int atomic = argc == 3 && !strcmp(argv[2], "atomic");
    int kms = argc == 3 && !strcmp(argv[2], "kms");
    if (argc != 2 && !swap && !kms && !gbm && !dri3 && !atomic && !timeline && !record && !timestamp && !future && !compile && !external) {
        fprintf(stderr, "Usage: %s lvp|venus-lvp|intel|venus-intel [kms|gbm|swap|x11|wayland|dri3|dri3-cpu|dri3-vk|dri3-flip|atomic|xfce|multi|recovery|timeline|transfer|record|timestamp|future [--pressure]|external|external-map|external-queue|external-abandon|external-sync|external-fence|compile]\n", argv[0]);
        return 2;
    }
    uint64_t start = now_ns();
    const char *extensions[] = {VK_KHR_SURFACE_EXTENSION_NAME,
                                platform == WAYLAND ? "VK_KHR_wayland_surface" :
                                x11 ? VK_KHR_XCB_SURFACE_EXTENSION_NAME : VK_EXT_HEADLESS_SURFACE_EXTENSION_NAME};
    const char *device_ext = compile ? VK_KHR_PIPELINE_EXECUTABLE_PROPERTIES_EXTENSION_NAME :
                                      VK_KHR_SWAPCHAIN_EXTENSION_NAME;
    const char *fd_exts[4] = {VK_KHR_EXTERNAL_MEMORY_FD_EXTENSION_NAME,
                              VK_EXT_EXTERNAL_MEMORY_DMA_BUF_EXTENSION_NAME};
    uint32_t fd_count = 2;
    if (sync_fd || (fence_fd && !strcmp(argv[1], "intel")))
        fd_exts[fd_count++] = VK_KHR_EXTERNAL_SEMAPHORE_FD_EXTENSION_NAME;
    if (fence_fd) fd_exts[fd_count++] = VK_KHR_EXTERNAL_FENCE_FD_EXTENSION_NAME;
    VkInstance instance;
    VK(vkCreateInstance(&(VkInstanceCreateInfo){
        .sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO,
        .enabledExtensionCount = swap ? 2 : 0, .ppEnabledExtensionNames = extensions,
        .pApplicationInfo = &(VkApplicationInfo){
            .sType = VK_STRUCTURE_TYPE_APPLICATION_INFO, .apiVersion = VK_API_VERSION_1_2,
        },
    }, NULL, &instance));
    VkPhysicalDevice gpu = select_device(instance, argv[1]);
    vkGetPhysicalDeviceMemoryProperties(gpu, &memory);
    uint32_t timestamp_bits;
    uint32_t family = select_queue(gpu, &timestamp_bits);
    VkPhysicalDeviceTimelineSemaphoreFeatures features = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_TIMELINE_SEMAPHORE_FEATURES,
    };
    if (timeline || future || fence_fd) {
        VkPhysicalDeviceFeatures2 query = {
            .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2, .pNext = &features,
        };
        vkGetPhysicalDeviceFeatures2(gpu, &query);
        if (!features.timelineSemaphore) {
            fprintf(stderr, "Timeline semaphores unavailable\n");
            return EXIT_FAILURE;
        }
    }
    VkPhysicalDevicePipelineExecutablePropertiesFeaturesKHR capture = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PIPELINE_EXECUTABLE_PROPERTIES_FEATURES_KHR,
        .pipelineExecutableInfo = VK_TRUE,
    };
    VK(vkCreateDevice(gpu, &(VkDeviceCreateInfo){
        .pNext = (timeline || future || fence_fd) ? (void *)&features : compile ? (void *)&capture : NULL,
        .sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO, .queueCreateInfoCount = 1,
        .enabledExtensionCount = (external || imported) ? fd_count : (swap || compile) ? 1 : 0,
        .ppEnabledExtensionNames = (external || imported) ? fd_exts : &device_ext,
        .pQueueCreateInfos = &(VkDeviceQueueCreateInfo){
            .sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
            .queueFamilyIndex = family, .queueCount = 1, .pQueuePriorities = &(float){1},
        },
    }, NULL, &device));
    VkQueue queue;
    vkGetDeviceQueue(device, family, 0, &queue);
    if (pressure) allocation_pressure();
    if (timeline || external || record) {
        if (external) external_buffer(gpu, queue, family, gate, client, external, argv[1]);
        else if (record) record_commands(queue, family, argv[1]);
        else timeline_transfers(queue, family, transfer, argv[1]);
        vkDestroyDevice(device, NULL);
        vkDestroyInstance(instance, NULL);
        return EXIT_SUCCESS;
    }
    uint64_t ready = now_ns();
    struct draw_clock clock = {0};
    if (timestamp) start_draw_clock(&clock, gpu, timestamp_bits);
    const size_t readback = BYTES + (timestamp ? CLOCK_BYTES : 0);
    struct dri3_target *target = stream ? open_dri3(SIDE) : NULL;
    VkBuffer out;
    VkDeviceMemory host;
    VkMemoryRequirements req;
    const VkBufferUsageFlags usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT | VK_BUFFER_USAGE_STORAGE_BUFFER_BIT;
    if (imported) {
        // The compute shader and descriptor address consecutive pixels.
        external_require(dri3_stride(target) == SIDE * 4, "tightly packed XRGB rows");
        host = external_storage(gpu, dri3_fd(target), dri3_size(target), usage, 0, &out);
    } else {
        VK(vkCreateBuffer(device, &(VkBufferCreateInfo){
            .sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO, .size = readback, .usage = usage,
        }, NULL, &out));
        vkGetBufferMemoryRequirements(device, out, &req);
        host = allocate(req, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT,
                        VK_MEMORY_PROPERTY_HOST_CACHED_BIT);
        VK(vkBindBufferMemory(device, out, host, 0));
    }
    void *mapping = NULL;
    if (!imported) VK(vkMapMemory(device, host, 0, readback, 0, &mapping));

    struct swapchain chain = {0};
    VkFormat format = (platform != HEADLESS || dri3) ? VK_FORMAT_B8G8R8A8_UNORM : VK_FORMAT_R8G8B8A8_UNORM;
    VkImage offscreen = VK_NULL_HANDLE;
    VkDeviceMemory storage = VK_NULL_HANDLE;
    if (swap) {
        open_swapchain(&chain, instance, gpu, device, family, format, SIDE, platform, xfce);
    } else {
        VK(vkCreateImage(device, &(VkImageCreateInfo){
            .sType = VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO, .imageType = VK_IMAGE_TYPE_2D,
            .format = format, .extent = {SIDE, SIDE, 1}, .mipLevels = 1, .arrayLayers = 1,
            .samples = VK_SAMPLE_COUNT_1_BIT, .tiling = VK_IMAGE_TILING_OPTIMAL,
            .usage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT,
        }, NULL, &offscreen));
        vkGetImageMemoryRequirements(device, offscreen, &req);
        storage = allocate(req, 0, 0);
        VK(vkBindImageMemory(device, offscreen, storage, 0));
    }
    VkRenderPass pass;
    VK(vkCreateRenderPass(device, &(VkRenderPassCreateInfo){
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
        .dependencyCount = future ? 2 : 1, .pDependencies = (VkSubpassDependency[]){
            {
                .srcSubpass = 0, .dstSubpass = VK_SUBPASS_EXTERNAL,
                .srcStageMask = VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
                .srcAccessMask = VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT,
                .dstStageMask = VK_PIPELINE_STAGE_TRANSFER_BIT, .dstAccessMask = VK_ACCESS_TRANSFER_READ_BIT,
            },
            {
                // The next host signal carries no image dependency.
                // Finish the prior copy before the automatic transition.
                .srcSubpass = VK_SUBPASS_EXTERNAL, .dstSubpass = 0,
                .srcStageMask = VK_PIPELINE_STAGE_TRANSFER_BIT, .srcAccessMask = VK_ACCESS_TRANSFER_READ_BIT,
                .dstStageMask = VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
                .dstAccessMask = VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT,
            },
        },
    }, NULL, &pass));
    VkDescriptorSetLayout set_layout;
    VK(vkCreateDescriptorSetLayout(device, &(VkDescriptorSetLayoutCreateInfo){
        .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO, .bindingCount = 1,
        .pBindings = &(VkDescriptorSetLayoutBinding){
            .descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, .descriptorCount = 1,
            .stageFlags = VK_SHADER_STAGE_COMPUTE_BIT,
        },
    }, NULL, &set_layout));
    VkDescriptorPool pool;
    VK(vkCreateDescriptorPool(device, &(VkDescriptorPoolCreateInfo){
        .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO, .maxSets = 1, .poolSizeCount = 1,
        .pPoolSizes = &(VkDescriptorPoolSize){ VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 1 },
    }, NULL, &pool));
    VkDescriptorSet set;
    VK(vkAllocateDescriptorSets(device, &(VkDescriptorSetAllocateInfo){
        .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO, .descriptorPool = pool,
        .descriptorSetCount = 1, .pSetLayouts = &set_layout,
    }, &set));
    vkUpdateDescriptorSets(device, 1, &(VkWriteDescriptorSet){
        .sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, .dstSet = set, .descriptorCount = 1,
        .descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
        .pBufferInfo = &(VkDescriptorBufferInfo){out, 0, BYTES},
    }, 0, NULL);
    VkPipelineLayout layout;
    VK(vkCreatePipelineLayout(device, &(VkPipelineLayoutCreateInfo){
        .sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
        .setLayoutCount = 1, .pSetLayouts = &set_layout,
    }, NULL, &layout));
    VkPipelineCreateFlags flags = compile ? VK_PIPELINE_CREATE_CAPTURE_INTERNAL_REPRESENTATIONS_BIT_KHR : 0;
    VkPipeline draw = graphics(layout, pass, flags);
    VkPipeline compute;
    VkPipelineShaderStageCreateInfo stage = shader(VK_SHADER_STAGE_COMPUTE_BIT, comp, sizeof(comp));
    const uint32_t xrgb = 1;
    const VkSpecializationInfo specialization = {
        .mapEntryCount = 1, .pMapEntries = &(VkSpecializationMapEntry){
            .constantID = 0, .offset = 0, .size = sizeof(xrgb),
        },
        .dataSize = sizeof(xrgb), .pData = &xrgb,
    };
    if (stream) stage.pSpecializationInfo = &specialization;
    VK(vkCreateComputePipelines(device, VK_NULL_HANDLE, 1, &(VkComputePipelineCreateInfo){
        .sType = VK_STRUCTURE_TYPE_COMPUTE_PIPELINE_CREATE_INFO, .flags = flags, .stage = stage, .layout = layout,
    }, NULL, &compute));
    vkDestroyShaderModule(device, stage.module, NULL);

    if (compile) {
        inspect_assembly(draw, VK_SHADER_STAGE_VERTEX_BIT | VK_SHADER_STAGE_FRAGMENT_BIT);
        inspect_assembly(compute, VK_SHADER_STAGE_COMPUTE_BIT);
        puts("PASS Intel pipeline compilation only, no draw or compute submitted");
        goto destroy_pipelines;
    }

    VkCommandPool commands;
    VK(vkCreateCommandPool(device, &(VkCommandPoolCreateInfo){
        .sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO, .queueFamilyIndex = family,
    }, NULL, &commands));
    struct frame {
        VkImageView view;
        VkFramebuffer framebuffer;
        VkCommandBuffer cmd;
        VkSemaphore rendered;
    };
    // Alternate the background to detect stale pixmaps on reuse.
    uint32_t count = swap ? chain.count : stream ? 2 : 1;
    struct frame *frames = calloc(count, sizeof(*frames));
    if (!frames) exit(EXIT_FAILURE);
    for (uint32_t i = 0; i < count; ++i) {
        unsigned blue = stream ? i : client;
        VkImage image = swap ? chain.images[i] : offscreen;
        VkImageView view;
        VK(vkCreateImageView(device, &(VkImageViewCreateInfo){
            .sType = VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO, .image = image,
            .viewType = VK_IMAGE_VIEW_TYPE_2D, .format = format,
            .subresourceRange = { VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1 },
        }, NULL, &view));
        VkFramebuffer framebuffer;
        VK(vkCreateFramebuffer(device, &(VkFramebufferCreateInfo){
            .sType = VK_STRUCTURE_TYPE_FRAMEBUFFER_CREATE_INFO,
            .renderPass = pass, .attachmentCount = 1, .pAttachments = &view,
            .width = SIDE, .height = SIDE, .layers = 1,
        }, NULL, &framebuffer));
        VkCommandBuffer cmd;
        VK(vkAllocateCommandBuffers(device, &(VkCommandBufferAllocateInfo){
            .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO,
            .commandPool = commands, .commandBufferCount = 1, .level = VK_COMMAND_BUFFER_LEVEL_PRIMARY,
        }, &cmd));
        VK(vkBeginCommandBuffer(cmd, &(VkCommandBufferBeginInfo){
            .sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO,
        }));
        if (timestamp) {
            vkCmdResetQueryPool(cmd, clock.pool, 0, 2);
            vkCmdWriteTimestamp(cmd, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, clock.pool, 0);
        }
        vkCmdBeginRenderPass(cmd, &(VkRenderPassBeginInfo){
            .sType = VK_STRUCTURE_TYPE_RENDER_PASS_BEGIN_INFO, .framebuffer = framebuffer,
            .renderPass = pass, .renderArea.extent = {SIDE, SIDE}, .clearValueCount = 1,
            .pClearValues = &(VkClearValue){.color.float32 = {!blue, 0, blue, 1}},
        }, VK_SUBPASS_CONTENTS_INLINE);
        vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_GRAPHICS, draw);
        vkCmdDraw(cmd, 3, 1, 0, 0);
        vkCmdEndRenderPass(cmd);
        VkBufferMemoryBarrier ownership = {
            .sType = VK_STRUCTURE_TYPE_BUFFER_MEMORY_BARRIER,
            .buffer = out, .size = VK_WHOLE_SIZE,
            .srcQueueFamilyIndex = VK_QUEUE_FAMILY_EXTERNAL,
            .dstQueueFamilyIndex = family, .dstAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT,
        };
        // Present IdleNotify for the previous use precedes submission.
        if (imported)
            vkCmdPipelineBarrier(cmd, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT,
                                 0, 0, NULL, 1, &ownership, 0, NULL);
        vkCmdCopyImageToBuffer(cmd, image, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, out, 1,
            &(VkBufferImageCopy){.imageSubresource = { VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1 },
                                 .imageExtent = {SIDE, SIDE, 1}});
        barrier(cmd, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_ACCESS_TRANSFER_WRITE_BIT,
                VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_ACCESS_SHADER_READ_BIT | VK_ACCESS_SHADER_WRITE_BIT);
        vkCmdBindPipeline(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, compute);
        vkCmdBindDescriptorSets(cmd, VK_PIPELINE_BIND_POINT_COMPUTE, layout, 0, 1, &set, 0, NULL);
        vkCmdDispatch(cmd, SIDE * SIDE / 64, 1, 1);
        if (timestamp) write_draw_clock(&clock, cmd, out);
        if (imported) {
            ownership.srcQueueFamilyIndex = family;
            ownership.dstQueueFamilyIndex = VK_QUEUE_FAMILY_EXTERNAL;
            ownership.srcAccessMask = VK_ACCESS_SHADER_WRITE_BIT;
            ownership.dstAccessMask = 0;
            vkCmdPipelineBarrier(cmd, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT,
                                 0, 0, NULL, 1, &ownership, 0, NULL);
        } else if (future) {
            // Reuse the readback buffer after both writers. Include
            // the next copy in the same barrier as the host read.
            barrier(cmd, VK_PIPELINE_STAGE_TRANSFER_BIT | VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
                    VK_ACCESS_TRANSFER_WRITE_BIT | VK_ACCESS_SHADER_WRITE_BIT,
                    VK_PIPELINE_STAGE_TRANSFER_BIT | VK_PIPELINE_STAGE_HOST_BIT,
                    VK_ACCESS_TRANSFER_WRITE_BIT | VK_ACCESS_HOST_READ_BIT);
        } else {
            barrier(cmd, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT, VK_ACCESS_SHADER_WRITE_BIT,
                    VK_PIPELINE_STAGE_HOST_BIT, VK_ACCESS_HOST_READ_BIT);
        }
        if (swap) {
            // Present waits belong to an image until that image is reacquired.
            VK(vkCreateSemaphore(device, &(VkSemaphoreCreateInfo){
                .sType = VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO,
            }, NULL, &frames[i].rendered));
            VkImageMemoryBarrier present = {
                .sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER,
                .oldLayout = VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
                .newLayout = VK_IMAGE_LAYOUT_PRESENT_SRC_KHR,
                .srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED,
                .dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED,
                .srcAccessMask = VK_ACCESS_TRANSFER_READ_BIT, .image = image,
                .subresourceRange = { VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1 },
            };
            vkCmdPipelineBarrier(cmd, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT,
                                 0, 0, NULL, 0, NULL, 1, &present);
        }
        VK(vkEndCommandBuffer(cmd));
        frames[i].cmd = cmd;
        frames[i].view = view;
        frames[i].framebuffer = framebuffer;
    }
    VkFence fence;
    VK(vkCreateFence(device, &(VkFenceCreateInfo){.sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO}, NULL, &fence));
    VkSemaphore permit = VK_NULL_HANDLE;
    uint64_t point = UINT64_C(1) << 33;
    if (future) {
        VK(vkCreateSemaphore(device, &(VkSemaphoreCreateInfo){
            .sType = VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO,
            .pNext = &(VkSemaphoreTypeCreateInfo){
                .sType = VK_STRUCTURE_TYPE_SEMAPHORE_TYPE_CREATE_INFO,
                .semaphoreType = VK_SEMAPHORE_TYPE_TIMELINE, .initialValue = point,
            },
        }, NULL, &permit));
    }
    uint64_t copy_ns = 0;
    uint64_t submit_ns = 0, wait_ns = 0, acquire_ns = 0, present_ns = 0;
    unsigned measured = gate >= 0 ? PASSES * FRAMES : FRAMES;
#ifdef __linux__
    struct engine_snapshot engine = {0};
#endif
    for (unsigned i = 0; i <= measured; ++i) {
#ifdef __linux__
        if (i == 1 && !engine_check(&engine, argv[1], 0)) return EXIT_FAILURE;
#endif
        if (gate >= 0 && i % FRAMES == 1)
            exchange(gate, abrupt ? 'A' : 'S', 0);
        // A skipped submission must not pass on the previous frame's bytes.
        if (!stream) memset(mapping, 0, readback);
        VK(vkResetFences(device, 1, &fence));
        uint32_t index = stream ? i % count : 0;
        uint64_t acquiring = swap ? now_ns() : 0;
        if (swap) {
            VK(vkAcquireNextImageKHR(device, chain.handle, 10000000000ULL, chain.acquired,
                                     VK_NULL_HANDLE, &index));
            if (index >= count) exit(EXIT_FAILURE);
        }
        struct frame *frame = &frames[index];
        VkPipelineStageFlags stages = future ? VK_PIPELINE_STAGE_ALL_COMMANDS_BIT :
                                              VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT;
        VkTimelineSemaphoreSubmitInfo wait = {
            .sType = VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO,
            .waitSemaphoreValueCount = 1, .pWaitSemaphoreValues = &point,
        };
        if (future) ++point;
        uint64_t before = now_ns();
        VK(vkQueueSubmit(queue, 1, &(VkSubmitInfo){
            .sType = VK_STRUCTURE_TYPE_SUBMIT_INFO, .commandBufferCount = 1, .pCommandBuffers = &frame->cmd,
            .pNext = future ? &wait : NULL,
            .waitSemaphoreCount = swap || future, .pWaitSemaphores = future ? &permit : &chain.acquired,
            .pWaitDstStageMask = &stages,
            .signalSemaphoreCount = swap, .pSignalSemaphores = &frame->rendered,
        }, fence));
        if (future) {
            // A single host thread must be able to release the queue
            // *after* submission. The fence cannot have completed yet.
            if (vkGetFenceStatus(device, fence) != VK_NOT_READY ||
                vkWaitForFences(device, 1, &fence, VK_TRUE, 0) != VK_TIMEOUT) {
                fprintf(stderr, "future wait did not keep the fence pending\n");
                exit(EXIT_FAILURE);
            }
            if (!i) fprintf(stderr, "fence pending before host signal\n");
            VK(vkSignalSemaphore(device, &(VkSemaphoreSignalInfo){
                .sType = VK_STRUCTURE_TYPE_SEMAPHORE_SIGNAL_INFO,
                .semaphore = permit, .value = point,
            }));
        }
        if (abrupt && i == 1)
            _exit(ABRUPT_EXIT);
        uint64_t submitted = now_ns();
        VK(vkWaitForFences(device, 1, &fence, VK_TRUE, 10000000000ULL));
        uint64_t completed = now_ns();
        if (future) {
            uint64_t value;
            VK(vkGetSemaphoreCounterValue(device, permit, &value));
            if (value != point) {
                fprintf(stderr, "future point expected %" PRIu64 ", got %" PRIu64 "\n", point, value);
                exit(EXIT_FAILURE);
            }
        }
        if (timestamp) read_draw_clock(&clock, mapping, i);
        if (!target) verify(mapping, format, client, 0);
        if (target) {
            if (!imported) {
                uint64_t copying = now_ns();
                copy_dri3(target, mapping);
                if (i) copy_ns += now_ns() - copying;
            }
            verify(read_dri3(target), format, index, 1);
            end_read_dri3(target);
            uint64_t presenting = now_ns();
            show_dri3(target);
            if (i) present_ns += now_ns() - presenting;
        }
        if (gate >= 0 && i % FRAMES == 0) {
            exchange(gate, i ? 'D' : 'R', 1);
            if (i == measured)
                exchange(gate, 'X', 0);
        }
        if (swap) {
            uint64_t presenting = now_ns();
            VK(vkQueuePresentKHR(queue, &(VkPresentInfoKHR){
                .sType = VK_STRUCTURE_TYPE_PRESENT_INFO_KHR, .swapchainCount = 1,
                .pSwapchains = &chain.handle, .pImageIndices = &index,
                .waitSemaphoreCount = 1, .pWaitSemaphores = &frame->rendered,
            }));
            if (i) {
                acquire_ns += before - acquiring;
                present_ns += now_ns() - presenting;
            }
#ifdef NANAMI_VK_WAYLAND
            if (chain.wayland) dispatch_wayland(chain.wayland);
#endif
        }
        if (i) {
            submit_ns += submitted - before;
            wait_ns += completed - submitted;
        }
    }
#ifdef __linux__
    if (!engine_check(&engine, argv[1], 1)) return EXIT_FAILURE;
#endif
    if (swap) {
        VK(vkDeviceWaitIdle(device));
        printf("%s WSI images=%u acquire-mean-ns=%" PRIu64 " present-mean-ns=%" PRIu64 "\n",
               platform == WAYLAND ? "Wayland" : x11 ? "XCB" : "Headless", count, acquire_ns / FRAMES, present_ns / FRAMES);
    }
    if (platform != HEADLESS) sleep(5); // Leave the window mapped for the independent QEMU pixel check.
    if (x11 && getenv("NANAMI_CHECK_X11")) {
        xcb_get_image_reply_t *displayed = xcb_get_image_reply(chain.connection,
            xcb_get_image(chain.connection, XCB_IMAGE_FORMAT_Z_PIXMAP, chain.window,
                          0, 0, SIDE, SIDE, UINT32_MAX), NULL);
        int valid = displayed && displayed->depth == 24 &&
                    xcb_get_image_data_length(displayed) == SIDE * SIDE * 4 &&
                    check_x11_pixels(xcb_get_image_data(displayed), SIDE, SIDE * 4);
        free(displayed);
        if (!valid) {
            fprintf(stderr, "Vulkan window presentation failed\n");
            exit(EXIT_FAILURE);
        }
    }
    if (target) {
        printf("DRI3 %s frames=%u cpu-copy-ns=%" PRIu64 " present-ns=%" PRIu64 "\n",
               imported ? "Vulkan" : "CPU", measured, copy_ns / measured, present_ns / measured);
        close_dri3(target);
    } else if (flips) {
        present_dri3_flips();
    } else if (dri3) {
        present_dri3(mapping, SIDE);
    }
    if (kms || gbm || atomic) {
        present_kms(mapping, SIDE, gbm, atomic);
    }
    if (future) {
        vkDestroySemaphore(device, permit, NULL);
        printf("PASS wait before signal points=%u final=%" PRIu64 "\n", measured + 1, point);
    }
    printf("PASS triangle+compute backend=%s frames=%d init-ns=%" PRIu64
           " submit-mean-ns=%" PRIu64 " fence-mean-ns=%" PRIu64 "\n",
           argv[1], measured, ready - start, submit_ns / measured, wait_ns / measured);
    vkDestroyFence(device, fence, NULL);
    vkDestroyCommandPool(device, commands, NULL);
    if (timestamp) {
        printf("PASS timestamp bits=%u period-ns=%.6g frames=%u mean-ns=%.0f min-ns=%.0f max-ns=%.0f\n",
               clock.bits, clock.period, measured, clock.total / measured, clock.min, clock.max);
        vkDestroyQueryPool(device, clock.pool, NULL);
    }
    for (uint32_t i = 0; i < count; ++i) {
        vkDestroySemaphore(device, frames[i].rendered, NULL);
        vkDestroyFramebuffer(device, frames[i].framebuffer, NULL);
        vkDestroyImageView(device, frames[i].view, NULL);
    }
    free(frames);
destroy_pipelines:
    vkDestroyPipeline(device, compute, NULL);
    vkDestroyPipeline(device, draw, NULL);
    vkDestroyPipelineLayout(device, layout, NULL);
    vkDestroyDescriptorPool(device, pool, NULL);
    vkDestroyDescriptorSetLayout(device, set_layout, NULL);
    vkDestroyRenderPass(device, pass, NULL);
    if (swap) {
        close_swapchain(&chain, instance, device);
    } else {
        vkDestroyImage(device, offscreen, NULL);
        vkFreeMemory(device, storage, NULL);
    }
    if (mapping) vkUnmapMemory(device, host);
    vkDestroyBuffer(device, out, NULL);
    vkFreeMemory(device, host, NULL);
    vkDestroyDevice(device, NULL);
    vkDestroyInstance(instance, NULL);
    return 0;
}
