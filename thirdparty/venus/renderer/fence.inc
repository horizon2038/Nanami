   /* The Nanami RCS backend waits for the interrupt before returning.
    * Require real fence completion here as well, including when using a
    * host ICD to exercise this adapter. Never signal on loss or timeout. */
   if (result == VK_SUCCESS)
      result = vk->WaitForFences(dev->base.handle.device, 1, &sync->fence,
                                 VK_TRUE, UINT64_C(3000000000));
   if (result != VK_SUCCESS) {
      vkr_context_set_fatal(queue->context);
      vkr_device_free_queue_sync(dev, sync);
      return false;
   }
   vkr_queue_sync_retire(queue, sync);
   return true;
}

#include "nanami_renderer.h"

// The synchronous entry above borrows a callback cookie only for the
// duration of that call. Deferred work instead owns a Vulkan fence and
// one bit in this producer. Never retain a pointer to a caller's stack.
uint32_t nn_vkr_defer(struct vkr_context *ctx, uint32_t ring)
{
   if (!ctx || vkr_context_get_fatal(ctx) || !ring ||
       ring >= ARRAY_SIZE(ctx->sync_queues) || !ctx->sync_queues[ring] ||
       ctx->nn_pending == UINT32_MAX)
      return 0;

   struct vkr_queue *queue = ctx->sync_queues[ring];
   struct vkr_device *dev = queue->device;
   uint32_t free_bits = ~ctx->nn_pending;
   uint32_t bit = free_bits & -free_bits;
   struct vkr_queue_sync *sync = vkr_device_alloc_queue_sync(dev, 0, ring, bit);
   if (!sync)
      return 0;

   // No worker threads enter this producer. A queue marker follows
   // every preceding submission, including a future timeline wait.
   VkResult result = dev->proc_table.QueueSubmit(queue->base.handle.queue, 0, NULL, sync->fence);
   if (result != VK_SUCCESS) {
      vkr_device_free_queue_sync(dev, sync);
      vkr_context_set_fatal(ctx);
      return 0;
   }
   list_addtail(&sync->head, &queue->sync_thread.syncs);
   ctx->nn_pending |= bit;
   return bit;
}

static void nn_collect(struct vkr_queue *queue, bool closing)
{
   struct vkr_context *ctx = queue->context;
   struct vkr_device *dev = queue->device;
   list_for_each_entry_safe (struct vkr_queue_sync, sync, &queue->sync_thread.syncs, head) {
      VkResult status = dev->proc_table.GetFenceStatus(dev->base.handle.device, sync->fence);
      if (status == VK_NOT_READY && !closing)
         continue;
      if (status == VK_SUCCESS)
         ctx->nn_ok |= sync->fence_id;
      else
         ctx->nn_error |= sync->fence_id;
      list_del(&sync->head);
      vkr_device_free_queue_sync(dev, sync);
   }
}

uint64_t nn_vkr_poll(struct vkr_context *ctx, bool take, bool closing)
{
   if (!ctx || !ctx->nn_pending)
      return 0;
#ifndef NN_PRIVATE_IMPORT
   // A host driver can have work outstanding outside our callback.
   // Only the resident ICD retires all posted DMA before returning.
   closing = false;
#endif
   if (ctx->nn_pending & ~(ctx->nn_ok | ctx->nn_error)) {
      for (unsigned i = 1; i < ARRAY_SIZE(ctx->sync_queues); ++i)
         if (ctx->sync_queues[i])
            nn_collect(ctx->sync_queues[i], closing);
   }
   uint64_t result = ((uint64_t)ctx->nn_error << 32) | ctx->nn_ok;
   if (take) {
      ctx->nn_pending &= ~(ctx->nn_ok | ctx->nn_error);
      ctx->nn_error = ctx->nn_ok = 0;
   }
   return result;
}
