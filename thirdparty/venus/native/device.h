// Read physical properties, memory types and sharing features in one
// ordered Venus exchange. The native API never exports a host pointer.
_Static_assert(sizeof(struct nn_venus_info) == 64, "device info ABI");

// Verify the exact output chain before asking generated code to walk
// application storage. The generated assertions are disabled in release.
static bool consume_chain(struct vn_cs_decoder *view, VkCommandTypeEXT command,
                          const void *output) {
    VkCommandTypeEXT actual = 0;
    vn_decode_VkCommandTypeEXT(view, &actual);
    if (view->failed || actual != command) return false;
    while (output) {
        VkBaseOutStructure header;
        memcpy(&header, output, sizeof(header));
        VkStructureType type = 0;
        if (vn_decode_array_size_unchecked(view) != 1) return false;
        vn_decode_VkStructureType(view, &type);
        if (view->failed || type != header.sType) return false;
        output = header.pNext;
    }
    return vn_decode_array_size_unchecked(view) == 0 && !view->failed;
}

static bool reply_shape(struct vn_cs_decoder view, VkCommandTypeEXT command,
                        const void *output) {
    return consume_chain(&view, command, output);
}

// This is the count-only query. A renderer supplying any array payload
// here must not reach the generated loop with a null destination.
static bool modifier_count(struct vn_cs_decoder *dec, VkFormatProperties2 *format,
                           uint32_t *count) {
    if (!consume_chain(dec, VK_COMMAND_TYPE_vkGetPhysicalDeviceFormatProperties2_EXT, format))
        return false;
    vn_decode_uint32_t(dec, count);
    if (vn_decode_array_size_unchecked(dec)) return false;
    vn_decode_VkFormatProperties2_self(dec, format);
    return !dec->failed;
}

// Some renderers cap the cached core version while Properties2
// forwards the host ICD version. Expose only their common API level.
static bool reconcile_properties(VkPhysicalDeviceProperties *props,
                                 const VkPhysicalDeviceProperties *core) {
    if (core->vendorID != props->vendorID || core->deviceID != props->deviceID ||
        core->deviceType != props->deviceType || core->driverVersion != props->driverVersion ||
        VK_API_VERSION_VARIANT(core->apiVersion) != VK_API_VERSION_VARIANT(props->apiVersion) ||
        VK_API_VERSION_MAJOR(core->apiVersion) != VK_API_VERSION_MAJOR(props->apiVersion))
        return false;
    if (core->apiVersion < props->apiVersion) props->apiVersion = core->apiVersion;
    return props->apiVersion >= VK_API_VERSION_1_2;
}

// Virgl can add an export on allocation of host-visible memory, or
// import a GBM buffer. Do not infer the choice from the PCI vendor.
// A local renderer may map ordinary memory without external handles.
static struct staging_memory staging_memory_types(VkExternalMemoryProperties opaque,
                                                   VkExternalMemoryProperties dma) {
    const VkExternalMemoryHandleTypeFlags fd = VK_EXTERNAL_MEMORY_HANDLE_TYPE_OPAQUE_FD_BIT;
    const VkExternalMemoryHandleTypeFlags buf = VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT;
    const VkExternalMemoryFeatureFlags exportable = VK_EXTERNAL_MEMORY_FEATURE_EXPORTABLE_BIT;
    const VkExternalMemoryFeatureFlags importable = VK_EXTERNAL_MEMORY_FEATURE_IMPORTABLE_BIT;
    const VkExternalMemoryFeatureFlags dedicated = VK_EXTERNAL_MEMORY_FEATURE_DEDICATED_ONLY_BIT;
    bool can_fd = (opaque.compatibleHandleTypes & fd) && (opaque.externalMemoryFeatures & exportable);
    bool can_buf = (dma.compatibleHandleTypes & buf) &&
                   (dma.externalMemoryFeatures & (exportable | importable));
    if (can_buf && can_fd && (dma.compatibleHandleTypes & fd) && (opaque.compatibleHandleTypes & buf))
        return (struct staging_memory){fd | buf, (opaque.externalMemoryFeatures |
                                                 dma.externalMemoryFeatures) & dedicated};
    if (can_buf && ((dma.externalMemoryFeatures & exportable) || !can_fd))
        return (struct staging_memory){buf, dma.externalMemoryFeatures & dedicated};
    if (can_fd)
        return (struct staging_memory){fd, opaque.externalMemoryFeatures & dedicated};
    return (struct staging_memory){0};
}

static bool inspect_device(struct stream *s, VkPhysicalDevice physical,
                           VkPhysicalDeviceProperties2 *properties,
                           VkPhysicalDeviceMemoryProperties *memory,
                           struct nn_venus_info *out, struct staging_memory *staging) {
    VkPhysicalDeviceDriverProperties driver = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRIVER_PROPERTIES,
    };
    VkPhysicalDeviceIDProperties identity = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_ID_PROPERTIES, .pNext = &driver,
    };
    properties->pNext = &identity;
    VkPhysicalDeviceTimelineSemaphoreFeatures timeline = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_TIMELINE_SEMAPHORE_FEATURES,
    };
    VkPhysicalDeviceFeatures2 features = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_FEATURES_2, .pNext = &timeline,
    };
    const VkPhysicalDeviceExternalBufferInfo buffer = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_EXTERNAL_BUFFER_INFO,
        .usage = NN_STAGING_USAGE,
        .handleType = VK_EXTERNAL_MEMORY_HANDLE_TYPE_OPAQUE_FD_BIT,
    };
    VkExternalBufferProperties external = {
        .sType = VK_STRUCTURE_TYPE_EXTERNAL_BUFFER_PROPERTIES,
    };
    const bool dma_buf = nn_venus_protocol_extension(s->connection, NN_EXTERNAL_MEMORY_DMA_BUF);
    VkPhysicalDeviceExternalBufferInfo dma = buffer;
    dma.handleType = VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT;
    VkExternalBufferProperties dma_props = external;
    const VkPhysicalDeviceExternalSemaphoreInfo semaphore = {
        .sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_EXTERNAL_SEMAPHORE_INFO,
        .handleType = VK_EXTERNAL_SEMAPHORE_HANDLE_TYPE_OPAQUE_FD_BIT,
    };
    VkExternalSemaphoreProperties sync = {
        .sType = VK_STRUCTURE_TYPE_EXTERNAL_SEMAPHORE_PROPERTIES,
    };

    const bool modifiers = nn_venus_protocol_extension(s->connection, NN_DRM_FORMAT_MODIFIER);
    const VkFormat bgra = VK_FORMAT_B8G8R8A8_UNORM;
    VkDrmFormatModifierPropertiesListEXT list = {
        .sType = VK_STRUCTURE_TYPE_DRM_FORMAT_MODIFIER_PROPERTIES_LIST_EXT,
    };
    VkFormatProperties2 format = {
        .sType = VK_STRUCTURE_TYPE_FORMAT_PROPERTIES_2, .pNext = &list,
    };
    struct vn_cs_encoder *enc = begin(s, true);
    vn_encode_vkGetPhysicalDeviceProperties2(enc, REPLY, physical, properties);
    vn_encode_vkGetPhysicalDeviceFeatures2(enc, REPLY, physical, &features);
    vn_encode_vkGetPhysicalDeviceExternalBufferProperties(enc, REPLY, physical, &buffer, &external);
    if (dma_buf)
        vn_encode_vkGetPhysicalDeviceExternalBufferProperties(enc, REPLY, physical, &dma, &dma_props);
    vn_encode_vkGetPhysicalDeviceExternalSemaphoreProperties(enc, REPLY, physical, &semaphore, &sync);
    if (modifiers)
        vn_encode_vkGetPhysicalDeviceFormatProperties2(enc, REPLY, physical, bgra, &format);
    VkPhysicalDeviceProperties core = {0};
    vn_encode_vkGetPhysicalDeviceProperties(enc, REPLY, physical, &core);
    vn_encode_vkGetPhysicalDeviceMemoryProperties(enc, REPLY, physical, memory);
    size_t bytes = vn_sizeof_vkGetPhysicalDeviceProperties2_reply(physical, properties)
                 + vn_sizeof_vkGetPhysicalDeviceFeatures2_reply(physical, &features)
                 + vn_sizeof_vkGetPhysicalDeviceExternalBufferProperties_reply(physical, &buffer, &external)
                 + vn_sizeof_vkGetPhysicalDeviceExternalSemaphoreProperties_reply(physical, &semaphore, &sync)
                 + vn_sizeof_vkGetPhysicalDeviceProperties_reply(physical, &core)
                 + vn_sizeof_vkGetPhysicalDeviceMemoryProperties_reply(physical, memory);
    if (dma_buf)
        bytes += vn_sizeof_vkGetPhysicalDeviceExternalBufferProperties_reply(physical, &dma, &dma_props);
    if (modifiers)
        bytes += vn_sizeof_vkGetPhysicalDeviceFormatProperties2_reply(physical, bgra, &format);
    if (!execute(s, VK_COMMAND_TYPE_vkGetPhysicalDeviceProperties2_EXT, bytes)) return false;
    struct vn_cs_decoder *dec = &s->dec;
    if (!reply_shape(*dec, VK_COMMAND_TYPE_vkGetPhysicalDeviceProperties2_EXT, properties)) return false;
    vn_decode_vkGetPhysicalDeviceProperties2_reply(dec, physical, properties);
    properties->pNext = NULL;
    if (!reply_shape(*dec, VK_COMMAND_TYPE_vkGetPhysicalDeviceFeatures2_EXT, &features)) return false;
    vn_decode_vkGetPhysicalDeviceFeatures2_reply(dec, physical, &features);
    if (!reply_shape(*dec, VK_COMMAND_TYPE_vkGetPhysicalDeviceExternalBufferProperties_EXT, &external))
        return false;
    vn_decode_vkGetPhysicalDeviceExternalBufferProperties_reply(dec, physical, &buffer, &external);
    if (dma_buf) {
        if (!reply_shape(*dec, VK_COMMAND_TYPE_vkGetPhysicalDeviceExternalBufferProperties_EXT, &dma_props))
            return false;
        vn_decode_vkGetPhysicalDeviceExternalBufferProperties_reply(dec, physical, &dma, &dma_props);
    }
    if (!reply_shape(*dec, VK_COMMAND_TYPE_vkGetPhysicalDeviceExternalSemaphoreProperties_EXT, &sync))
        return false;
    vn_decode_vkGetPhysicalDeviceExternalSemaphoreProperties_reply(dec, physical, &semaphore, &sync);
    uint32_t count = 0;
    if (modifiers && !modifier_count(dec, &format, &count)) return false;
    VkCommandTypeEXT op = 0;
    vn_decode_VkCommandTypeEXT(dec, &op);
    if (dec->failed || op != VK_COMMAND_TYPE_vkGetPhysicalDeviceProperties_EXT ||
        vn_decode_array_size_unchecked(dec) != 1) return false;
    vn_decode_VkPhysicalDeviceProperties(dec, &core);
    if (dec->failed || !reconcile_properties(&properties->properties, &core)) return false;
    vn_decode_VkCommandTypeEXT(dec, &op);
    if (dec->failed || op != VK_COMMAND_TYPE_vkGetPhysicalDeviceMemoryProperties_EXT ||
        vn_decode_array_size_unchecked(dec) != 1) return false;
    vn_decode_VkPhysicalDeviceMemoryProperties(dec, memory);
    const VkPhysicalDeviceProperties *p = &properties->properties;
    if (dec->failed || dec->available || !p->deviceName[0] ||
        !memory->memoryTypeCount || memory->memoryTypeCount > VK_MAX_MEMORY_TYPES ||
        !memory->memoryHeapCount || memory->memoryHeapCount > VK_MAX_MEMORY_HEAPS ||
        timeline.timelineSemaphore > VK_TRUE) return false;

    uint32_t bits = timeline.timelineSemaphore ? NN_TIMELINE_SEMAPHORE : 0;
    for (uint32_t i = 0; i < memory->memoryTypeCount; ++i) {
        if (memory->memoryTypes[i].heapIndex >= memory->memoryHeapCount) return false;
        if (memory->memoryTypes[i].propertyFlags & VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT)
            bits |= NN_HOST_VISIBLE;
    }
    const VkExternalMemoryFeatureFlags sharing =
        VK_EXTERNAL_MEMORY_FEATURE_IMPORTABLE_BIT | VK_EXTERNAL_MEMORY_FEATURE_EXPORTABLE_BIT;
    if ((external.externalMemoryProperties.externalMemoryFeatures & sharing) == sharing)
        bits |= NN_EXTERNAL_MEMORY;
    *staging = staging_memory_types(external.externalMemoryProperties, dma_props.externalMemoryProperties);
    const VkExternalSemaphoreFeatureFlags signaling =
        VK_EXTERNAL_SEMAPHORE_FEATURE_IMPORTABLE_BIT | VK_EXTERNAL_SEMAPHORE_FEATURE_EXPORTABLE_BIT;
    if ((sync.externalSemaphoreFeatures & signaling) == signaling)
        bits |= NN_EXTERNAL_SEMAPHORE;
    *out = (struct nn_venus_info){
        .vendor_id = p->vendorID, .device_id = p->deviceID, .device_type = p->deviceType,
        .api_version = p->apiVersion, .driver_version = p->driverVersion, .driver_id = driver.driverID,
        .features = bits | (count ? NN_IMAGE_MODIFIERS : 0),
        .queried = NN_EXTERNAL_MEMORY | NN_EXTERNAL_SEMAPHORE | NN_TIMELINE_SEMAPHORE |
                   NN_HOST_VISIBLE | (modifiers ? NN_IMAGE_MODIFIERS : 0),
    };
    memcpy(out->device_uuid, identity.deviceUUID, VK_UUID_SIZE);
    memcpy(out->driver_uuid, identity.driverUUID, VK_UUID_SIZE);
    return true;
}
