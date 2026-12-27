// Called on the decoder-owned copy, never the guest's original pNext.
// Export is implemented outside the ICD by the queue completion service.
// Keep ordinary binary payloads on the device. Only SYNC_FD is supported.
#include "payload.h"

static bool nn_prepare_sync(const void *chain, bool semaphore)
{
   bool binary = true, export = false;
   for (const VkBaseInStructure *p = chain; p; p = p->pNext) {
      if (p->sType == VK_STRUCTURE_TYPE_EXPORT_FENCE_CREATE_INFO) {
         VkExportFenceCreateInfo *info = (VkExportFenceCreateInfo *)p;
         if (semaphore || (info->handleTypes & ~VK_EXTERNAL_FENCE_HANDLE_TYPE_SYNC_FD_BIT))
            return false;
         info->handleTypes = 0;
      }
      if (p->sType == VK_STRUCTURE_TYPE_EXPORT_SEMAPHORE_CREATE_INFO) {
         VkExportSemaphoreCreateInfo *info = (VkExportSemaphoreCreateInfo *)p;
         if (!semaphore || (info->handleTypes & ~VK_EXTERNAL_SEMAPHORE_HANDLE_TYPE_SYNC_FD_BIT))
            return false;
         export |= info->handleTypes != 0;
         info->handleTypes = 0;
      }
      if (p->sType == VK_STRUCTURE_TYPE_SEMAPHORE_TYPE_CREATE_INFO)
         binary &= ((const VkSemaphoreTypeCreateInfo *)p)->semaphoreType == VK_SEMAPHORE_TYPE_BINARY;
   }
   return binary || !export;
}
