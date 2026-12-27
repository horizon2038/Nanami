   const VkImportMemoryResourceInfoMESA *import =
      vkr_find_struct(alloc_info->pNext, VK_STRUCTURE_TYPE_IMPORT_MEMORY_RESOURCE_INFO_MESA);
   const VkExportMemoryAllocateInfo *export =
      vkr_find_struct(alloc_info->pNext, VK_STRUCTURE_TYPE_EXPORT_MEMORY_ALLOCATE_INFO);
#ifdef NN_PRIVATE_IMPORT
   _Static_assert(VK_STRUCTURE_TYPE_IMPORT_MEMORY_RESOURCE_INFO_MESA ==
                  NN_IMPORT_MEMORY_RESOURCE_INFO_MESA, "resource sType");
   _Static_assert(sizeof(*import) == sizeof(struct nn_import_memory) &&
                  offsetof(VkImportMemoryResourceInfoMESA, resourceId) ==
                  offsetof(struct nn_import_memory, resource), "resource layout");
   if (export && (export->handleTypes & ~VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT)) {
      args->ret = VK_ERROR_INVALID_EXTERNAL_HANDLE;
      return;
   }
   if (import) {
      uint64_t bytes;
      uint32_t types;
      if (!alloc_info->allocationSize || alloc_info->allocationSize > UINT64_MAX - 4095 ||
          nn_resource_info(import->resourceId, &bytes, &types) ||
          bytes != ((alloc_info->allocationSize + 4095) & ~UINT64_C(4095)) ||
          mem_type_index >= 32 || types != (1u << mem_type_index)) {
         args->ret = VK_ERROR_INVALID_EXTERNAL_HANDLE;
         return;
      }
   }
#else
   if (import || export) {
      args->ret = VK_ERROR_INVALID_EXTERNAL_HANDLE;
      return;
   }
#endif
   struct vkr_device_memory *mem = vkr_device_memory_create_and_add(ctx, args);
   if (!mem) {
      vkr_log("vkAllocateMemory ctx=%u id=%" PRIu64 " bytes=%" PRIu64
              " type=%u import=%u result=%d",
              ctx->ctx_id, vkr_cs_handle_load_id((const void **)args->pMemory,
                                                 VK_OBJECT_TYPE_DEVICE_MEMORY),
              alloc_info->allocationSize, mem_type_index, import ? 1u : 0u, args->ret);
      return;
   }
   mem->property_flags =
      physical_dev->memory_properties.memoryTypes[mem_type_index].propertyFlags;
   mem->udmabuf_fd = -1;
   mem->might_export = !import && export && export->handleTypes;
