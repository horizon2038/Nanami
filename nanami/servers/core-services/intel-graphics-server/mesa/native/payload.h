// Private Venus operations. No Linux sync_file or external fd crosses
// this boundary. The guest supervisor owns the exported completion.
#pragma once
#ifdef NN_PRIVATE_IMPORT
#include "venus-protocol/vulkan.h"
#else
#include <vulkan/vulkan_core.h>
#endif

VkResult nn_consume_fence(VkDevice device, VkFence fence);
VkResult nn_consume_semaphore(VkDevice device, VkSemaphore semaphore);
VkResult nn_import_ready_semaphore(VkDevice device, VkSemaphore semaphore);
VkBool32 nn_discard_unposted(VkDevice device);
