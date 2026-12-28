"""Source adapters for Mesa's private single-RCS Vulkan instance."""
from pathlib import Path

ANV = "intel/vulkan/"
DEV = "intel/dev/intel_device_info.c"
FUSES = "intel/dev/i915/intel_device_info.c"
HW = ANV + "anv_physical_device.c"
INSTANCE = ANV + "anv_instance.c"
DEVICE = ANV + "anv_device.c"
I915 = ANV + "i915/anv_device.c"
BDW = "intel/vulkan_hasvk/anv_device.c"
SOURCES = (DEV, FUSES, HW, INSTANCE, DEVICE, I915, BDW)
HERE = Path(__file__).resolve().parent


def splice(text, start, end, replacement):
    a = text.index(start)
    b = text.index(end, a)
    return text[:a] + replacement + text[b:]


def adapt(name, text, body, once):
    if name == DEV:
        text = body(text, "intel_get_device_info_from_fd", (HERE / "inventory.inc").read_text())
        return splice(text, "bool intel_device_info_update_memory_info(", "\n}\n",
                      """bool intel_device_info_update_memory_info(struct intel_device_info *devinfo, int fd)
{
   return false;""")
    if name == FUSES:
        return text + (HERE / "topology.inc").read_text()
    if name == HW:
        # The private inventory supplies the capped BO pool, not physical RAM.
        # Keep a quarter for internal objects, including the command streams.
        text = body(text, "anv_restrict_sys_heap_size",
                    "return (kmd_reported_sram / 4 * 3) & ~UINT64_C(4095);")
    if name in (INSTANCE, BDW):
        text = once(text, "VkResult anv_CreateInstance(", """static VkResult
nn_enumerate(struct vk_instance *instance)
{
   struct vk_physical_device *physical;
   VkResult result = anv_physical_device_try_create(instance, NULL, &physical);
   if (result == VK_SUCCESS)
      list_addtail(&physical->link, &instance->physical_devices.list);
   return result;
}

VkResult anv_CreateInstance(""")
        text = once(text, "instance->vk.physical_devices.try_create_for_drm = anv_physical_device_try_create;",
                    "instance->vk.physical_devices.enumerate = nn_enumerate;")
    if name in (HW, BDW):
        text = splice(text, "   if (!(drm_device->available_nodes", "   struct intel_device_info devinfo;",
                      """   if (!nn_physical())
      return VK_ERROR_INCOMPATIBLE_DRIVER;
   const char *path = "";
   int fd = -1, master_fd = -1;
   VkResult result;
   process_intel_debug_variable();

""")
        if name == BDW:
            text = splice(text, "   device->cmd_parser_version = -1;", "   device->gtt_size = ",
                          """   device->cmd_parser_version = -1;
   device->use_relocations = false;
   device->max_context_priority = I915_CONTEXT_DEFAULT_PRIORITY;
""")
        text = splice(text, "   device->has_reg_timestamp = intel_gem_read_render_timestamp",
                      ";\n", "   device->has_reg_timestamp = false")
        text = splice(text, "   if (instance->vk.enabled_extensions.KHR_display) {",
                      "   anv_physical_device_init_queue_families(device);",
                      """   device->master_fd = -1;
   device->engine_info = calloc(1, sizeof(*device->engine_info) +
                                   sizeof(device->engine_info->engines[0]));
   if (!device->engine_info) {
      result = VK_ERROR_OUT_OF_HOST_MEMORY;
      goto fail_compiler;
   }
   device->engine_info->num_engines = 1;
   device->engine_info->engines[0].engine_class = INTEL_ENGINE_CLASS_RENDER;
""")
        text = once(text, "   anv_physical_device_init_perf(device, fd);", "")
        text = splice(text, "   /* Gather major/minor before WSI. */",
                      "   get_device_extensions(device, &device->vk.supported_extensions);", "")
        # The private driver has no Linux descriptor or WSI surface.
        text = once(text, "   get_features(device, &device->vk.supported_features);",
                    (HERE / "extensions.inc").read_text() +
                    "   get_features(device, &device->vk.supported_features);")
        text = splice(text, "   result = anv_init_wsi(device);", "   anv_measure_device_init(device);", "")
        text = text.replace("   anv_finish_wsi(device);", "")
        text = splice(text, "\nfail_perf:\n", "\nfail_compiler:\n", "")
        text = text.replace("   close(device->local_fd);", "")
        text = text.replace("fail_fd:\n   close(fd);", "fail_fd:")
    if name == I915:
        text = body(text, "anv_i915_physical_device_get_parameters",
                    """device->max_context_priority = VK_QUEUE_GLOBAL_PRIORITY_MEDIUM_KHR;
   device->has_vm_control = false;
   return VK_SUCCESS;""")
    if name in (I915, BDW):
        prefix = "anv_i915_" if name == I915 else "anv_"
        text = body(text, prefix + "device_setup_context",
                    """if (num_queues != 1 || pCreateInfo->queueCreateInfoCount != 1 ||
       pCreateInfo->pQueueCreateInfos[0].queueFamilyIndex != 0 ||
       pCreateInfo->pQueueCreateInfos[0].flags)
      return VK_ERROR_FEATURE_NOT_PRESENT;
   device->context_id = nn_open_context();
   return device->context_id ? VK_SUCCESS : VK_ERROR_TOO_MANY_OBJECTS;""")
        text = body(text, prefix + "device_check_status",
                    'return nn_physical() ? VK_SUCCESS : vk_device_set_lost(vk_device, "RCS lost");')
    if name in (DEVICE, BDW):
        # A heap rejection never reaches the buffer allocator in the server.
        text = once(text, """   if (mem_heap_used + aligned_alloc_size > mem_heap->size)
      return vk_error(device, VK_ERROR_OUT_OF_DEVICE_MEMORY);""",
                    r"""   if (mem_heap_used + aligned_alloc_size > mem_heap->size) {
      fprintf(stderr, "[intel-graphics] Vulkan heap full bytes=%" PRIu64
              " used=%" PRIu64 " limit=%" PRIu64 "\n",
              aligned_alloc_size, mem_heap_used, mem_heap->size);
      return vk_error(device, VK_ERROR_OUT_OF_DEVICE_MEMORY);
   }""")
        text = splice(text, "   device->fd = open(physical_device->path,", "\n   }\n\n",
                      "   device->fd = -1;\n   if (!nn_physical()) {\n"
                      "      result = VK_ERROR_DEVICE_LOST;\n      goto fail_device;")
        text = once(text, "   vk_device_set_drm_fd(&device->vk, device->fd);", "")
        text = text.replace("   close(device->fd);", "")
        if name == BDW:
            text = text.replace("intel_gem_destroy_context(device->fd, device->context_id);",
                                "nn_close_context(device->context_id);")
        else:
            text = body(text, "anv_device_destroy_context_or_vm",
                        "return nn_close_context(device->context_id);")
    return text
