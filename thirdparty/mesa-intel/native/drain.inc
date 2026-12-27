// Included in the private Mesa vk_queue.c so cleanup uses the same
// allocation and temporary-payload ownership as normal submission.
#include "native/payload.h"

VkBool32 nn_discard_unposted(VkDevice dev)
{
    VK_FROM_HANDLE(vk_device, device, dev);
    if (device->submit_mode != VK_QUEUE_SUBMIT_MODE_DEFERRED)
        return VK_FALSE;

    // Only device destruction, after the last decoder call. No submit
    // thread or hardware queue owns these entries. The producer completes
    // posted batches synchronously. A future CPU signal cannot arrive now.
    VkBool32 discarded = VK_FALSE;
    vk_foreach_queue(queue, device) {
        list_for_each_entry_safe(struct vk_queue_submit, submit, &queue->submit.submits, link) {
            list_del(&submit->link);
            vk_queue_submit_destroy(queue, submit);
            discarded = VK_TRUE;
        }
    }
    return discarded;
}
