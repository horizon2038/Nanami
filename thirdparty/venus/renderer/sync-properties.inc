// The supervisor creates sync_files from queue completions. There is
// no opaque fd and no transport for a shared timeline payload.
static bool nn_binary(const void *chain)
{
   for (const VkBaseInStructure *p = chain; p; p = p->pNext) {
      if (p->sType == VK_STRUCTURE_TYPE_SEMAPHORE_TYPE_CREATE_INFO &&
          ((const VkSemaphoreTypeCreateInfo *)p)->semaphoreType != VK_SEMAPHORE_TYPE_BINARY)
         return false;
   }
   return true;
}

static void nn_fence_properties(const VkPhysicalDeviceExternalFenceInfo *info,
                                VkExternalFenceProperties *props)
{
   bool supported = info->handleType == VK_EXTERNAL_FENCE_HANDLE_TYPE_SYNC_FD_BIT;
   props->compatibleHandleTypes = props->exportFromImportedHandleTypes =
      supported ? info->handleType : 0;
   props->externalFenceFeatures = supported ?
      VK_EXTERNAL_FENCE_FEATURE_IMPORTABLE_BIT | VK_EXTERNAL_FENCE_FEATURE_EXPORTABLE_BIT : 0;
}

static void nn_semaphore_properties(const VkPhysicalDeviceExternalSemaphoreInfo *info,
                                    VkExternalSemaphoreProperties *props)
{
   bool supported = info->handleType == VK_EXTERNAL_SEMAPHORE_HANDLE_TYPE_SYNC_FD_BIT &&
                    nn_binary(info->pNext);
   props->compatibleHandleTypes = props->exportFromImportedHandleTypes =
      supported ? info->handleType : 0;
   props->externalSemaphoreFeatures = supported ?
      VK_EXTERNAL_SEMAPHORE_FEATURE_IMPORTABLE_BIT | VK_EXTERNAL_SEMAPHORE_FEATURE_EXPORTABLE_BIT : 0;
}
