/* Intel compiler validation only. Fetch disassembly before recording or
 * submitting a workload. A successful compile is not a rendering result. */
static void inspect_assembly(VkPipeline pipeline, VkShaderStageFlags expected) {
    PFN_vkGetPipelineExecutablePropertiesKHR properties =
        (PFN_vkGetPipelineExecutablePropertiesKHR)
            vkGetDeviceProcAddr(device, "vkGetPipelineExecutablePropertiesKHR");
    PFN_vkGetPipelineExecutableInternalRepresentationsKHR representations =
        (PFN_vkGetPipelineExecutableInternalRepresentationsKHR)
            vkGetDeviceProcAddr(device, "vkGetPipelineExecutableInternalRepresentationsKHR");
    if (!properties || !representations) {
        fprintf(stderr, "Pipeline executable queries unavailable\n");
        exit(EXIT_FAILURE);
    }
    VkPipelineInfoKHR info = {.sType = VK_STRUCTURE_TYPE_PIPELINE_INFO_KHR, .pipeline = pipeline};
    uint32_t count = 0;
    VK(properties(device, &info, &count, NULL));
    VkPipelineExecutablePropertiesKHR *prop = calloc(count, sizeof(*prop));
    if (!prop) exit(EXIT_FAILURE);
    for (uint32_t i = 0; i < count; i++)
        prop[i].sType = VK_STRUCTURE_TYPE_PIPELINE_EXECUTABLE_PROPERTIES_KHR;
    VK(properties(device, &info, &count, prop));
    for (uint32_t i = 0; i < count; i++) {
        VkPipelineExecutableInfoKHR executable = {
            .sType = VK_STRUCTURE_TYPE_PIPELINE_EXECUTABLE_INFO_KHR,
            .pipeline = pipeline, .executableIndex = i,
        };
        uint32_t n = 0;
        VK(representations(device, &executable, &n, NULL));
        VkPipelineExecutableInternalRepresentationKHR *ir = calloc(n, sizeof(*ir));
        if (!ir) exit(EXIT_FAILURE);
        for (uint32_t j = 0; j < n; j++)
            ir[j].sType = VK_STRUCTURE_TYPE_PIPELINE_EXECUTABLE_INTERNAL_REPRESENTATION_KHR;
        VK(representations(device, &executable, &n, ir));
        for (uint32_t j = 0; j < n; j++) {
            if (strcmp(ir[j].name, "GEN Assembly") || !ir[j].isText || !ir[j].dataSize)
                continue;
            ir[j].pData = calloc(1, ir[j].dataSize);
            if (!ir[j].pData) exit(EXIT_FAILURE);
        }
        VK(representations(device, &executable, &n, ir));
        for (uint32_t j = 0; j < n; j++) {
            const char *text = ir[j].pData;
            if (!text) continue;
            if (!memchr(text, 0, ir[j].dataSize) || !strstr(text, "EOT")) {
                fprintf(stderr, "Incomplete Intel assembly for %s\n", prop[i].name);
                exit(EXIT_FAILURE);
            }
            printf("stage=%#x %s assembly-bytes=%zu\n", prop[i].stages, prop[i].name, strlen(text));
            expected &= ~prop[i].stages;
            free(ir[j].pData);
        }
        free(ir);
    }
    free(prop);
    if (expected) {
        fprintf(stderr, "Missing Intel assembly for stage mask %#x\n", expected);
        exit(EXIT_FAILURE);
    }
}
