/* Compiled inside vkr_context.c to share the upstream resource table. */
#include "nanami_renderer.h"
#ifdef NN_PRIVATE_IMPORT
#include "resource.h"
#endif

size_t nn_vkr_caps(void *dst, size_t bytes)
{
   const size_t required = vkr_get_capset(NULL, 0);
   if (dst && bytes >= required)
      vkr_get_capset(dst, 0);
   return required;
}

struct vkr_context *nn_vkr_create(uint32_t id, nn_vkr_retire retire)
{
   if (!id || !retire)
      return NULL;
   return vkr_context_create(id, retire, 6, "Nanami");
}

void nn_vkr_destroy(struct vkr_context *ctx)
{
   if (ctx)
      vkr_context_destroy(ctx);
}

bool nn_vkr_submit(struct vkr_context *ctx, const void *cmd, size_t bytes)
{
   return ctx && cmd && !((uintptr_t)cmd % 4) && bytes && !(bytes % 4) &&
          bytes <= VKR_RING_BUFFER_MAX_SIZE && vkr_context_submit_cmd(ctx, cmd, bytes);
}

bool nn_vkr_fence(struct vkr_context *ctx, uint32_t ring, uint64_t id)
{
   return ctx && !vkr_context_get_fatal(ctx) &&
          vkr_context_submit_fence(ctx, 0, ring, id);
}

bool nn_vkr_attach(struct vkr_context *ctx, uint32_t res, void *data, size_t bytes)
{
   if (!ctx || !res || !data || !bytes || (uintptr_t)data % 4 ||
       vkr_context_get_fatal(ctx) || vkr_context_get_resource(ctx, res))
      return false;
   return vkr_context_import_resource_internal(ctx, res, bytes,
                                                VIRGL_RESOURCE_FD_SHM, -1, data);
}

bool nn_vkr_detach(struct vkr_context *ctx, uint32_t res)
{
   if (!ctx || !res || !vkr_context_get_resource(ctx, res))
      return false;
   vkr_context_destroy_resource(ctx, res);
   /* A client exiting with a live ring poisons the decoder and destroys
    * that ring. Confirm resource removal independently. The fatal bit
    * still blocks further work, but must not prevent teardown of the
    * remaining resources in this context.
    */
   return vkr_context_get_resource(ctx, res) == NULL;
}

static struct vkr_device_memory *lookup_memory(struct vkr_context *ctx, uint64_t blob)
{
   if (!ctx || !blob)
      return NULL;
   struct vkr_object *obj = vkr_context_get_object(ctx, blob);
   if (!obj || obj->type != VK_OBJECT_TYPE_DEVICE_MEMORY)
      return NULL;
   return (struct vkr_device_memory *)obj;
}

void *nn_vkr_map(struct vkr_context *ctx, uint64_t blob, size_t bytes,
                 nn_vkr_release release, void *cookie)
{
   const uint32_t flags = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
                          VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
   struct vkr_device_memory *mem = lookup_memory(ctx, blob);
   if (!mem || !bytes || !release || mem->mapping || vkr_context_get_fatal(ctx) ||
       (mem->property_flags & flags) != flags)
      return NULL;
   size_t logical = bytes;
   if (bytes > mem->allocation_size) {
#ifdef NN_PRIVATE_IMPORT
      // VirtGPU rounds the requested mmap up to whole pages. The KMD
      // separately proves this is a complete, dedicated allocation.
      if (!mem->allocation_size || mem->allocation_size > SIZE_MAX - 4095 ||
          bytes != ((mem->allocation_size + 4095) & ~UINT64_C(4095)))
         return NULL;
      logical = mem->allocation_size;
#else
      return NULL;
#endif
   }
   void *data = NULL;
   struct vkr_device *dev = mem->device;
   if (dev->proc_table.MapMemory(dev->base.handle.device, mem->base.handle.device_memory,
                                 0, logical, 0, &data) != VK_SUCCESS)
      return NULL;
   mem->release = release;
   mem->cookie = cookie;
   mem->bytes = bytes;
   mem->mapping = data;
   return data;
}

uint32_t nn_vkr_share_types(struct vkr_context *ctx, uint64_t blob)
{
   struct vkr_device_memory *mem = lookup_memory(ctx, blob);
   return mem && mem->mapping && mem->might_export && mem->memory_type_index < 32
      ? 1u << mem->memory_type_index : 0;
}

#ifdef NN_PRIVATE_IMPORT
/* A shareable device-local allocation can lack HOST_VISIBLE. Resolve its
 * backing object without mapping it or installing a CPU release callback.
 * The caller pins this handle in the same producer before the next submit.
 */
uint32_t nn_vkr_export_bo(struct vkr_context *ctx, uint64_t blob, size_t bytes,
                          uint32_t *memory_types)
{
   struct vkr_device_memory *mem = lookup_memory(ctx, blob);
   if (!mem || !memory_types || !mem->might_export || mem->mapping ||
       vkr_context_get_fatal(ctx) || mem->memory_type_index >= 32 ||
       !mem->allocation_size || mem->allocation_size > UINT64_MAX - 4095 ||
       bytes != ((mem->allocation_size + 4095) & ~UINT64_C(4095)))
      return 0;

   *memory_types = 1u << mem->memory_type_index;
   return nn_anv_export_bo(mem->base.handle.device_memory);
}
#endif

bool nn_vkr_unmap(struct vkr_context *ctx, uint64_t blob)
{
   struct vkr_device_memory *mem = lookup_memory(ctx, blob);
   if (!mem || !mem->mapping)
      return false;
   vkr_device_memory_release(mem);
   return true;
}
