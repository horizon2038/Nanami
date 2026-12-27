#ifdef NN_PRIVATE_IMPORT
   uint32_t types;
   uint64_t bytes;
   if (!args->pMemoryResourceProperties ||
       nn_resource_info(args->resourceId, &bytes, &types)) {
      args->ret = VK_ERROR_INVALID_EXTERNAL_HANDLE;
      return;
   }
   args->pMemoryResourceProperties->memoryTypeBits = types;
   VkMemoryResourceAllocationSizePropertiesMESA *size =
      vkr_find_struct(args->pMemoryResourceProperties->pNext,
                      VK_STRUCTURE_TYPE_MEMORY_RESOURCE_ALLOCATION_SIZE_PROPERTIES_MESA);
   if (size)
      size->allocationSize = bytes;
   args->ret = VK_SUCCESS;
#else
   args->ret = VK_ERROR_INVALID_EXTERNAL_HANDLE;
#endif
