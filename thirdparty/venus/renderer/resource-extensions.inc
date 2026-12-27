   // Venus uses the supervisor's PRIME and sync_file descriptors.
   // There is no fd in the private Intel ICD.
   const char **exts = NULL;
   VkDeviceCreateInfo *info = (VkDeviceCreateInfo *)args->pCreateInfo;
   if (info->enabledExtensionCount) {
      exts = calloc(info->enabledExtensionCount, sizeof(*exts));
      if (!exts) {
         args->ret = VK_ERROR_OUT_OF_HOST_MEMORY;
         return;
      }
      uint32_t count = 0;
      for (uint32_t i = 0; i < info->enabledExtensionCount; i++) {
         const char *name = info->ppEnabledExtensionNames[i];
         if (strcmp(name, "VK_KHR_external_fence_fd") &&
             strcmp(name, "VK_KHR_external_semaphore_fd") &&
             strcmp(name, "VK_KHR_external_memory_fd") &&
             strcmp(name, "VK_EXT_external_memory_dma_buf"))
            exts[count++] = name;
      }
      info->ppEnabledExtensionNames = exts;
      info->enabledExtensionCount = count;
   }
