// The decoder has already checked this attachment. Recheck the grant
   // while resolving the BO inside this producer's active handle table.
   if (nn_resource_id) {
      if (fd_info || !pAllocateInfo->allocationSize ||
          pAllocateInfo->allocationSize > UINT64_MAX - 4095) {
         result = vk_error(device, VK_ERROR_INVALID_EXTERNAL_HANDLE);
         goto fail;
      }
      result = nn_anv_import_bo(device, nn_resource_id,
                                 align64(pAllocateInfo->allocationSize, 4096),
                                 pAllocateInfo->memoryTypeIndex,
                                 alloc_flags | ANV_BO_ALLOC_EXTERNAL,
                                 client_address, &mem->bo);
      if (result != VK_SUCCESS)
         goto fail;
      goto success;
   }
