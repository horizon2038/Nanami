// Keep Mesa's vk_drm_syncobj layout so the batch builders can reference
// private driver handles. This provider never owns a DRM file or sync file.
#include "nanami_intel.h"
#include "vk_drm_syncobj.h"
#include "vk_device.h"
#include "vk_fence.h"
#include "vk_queue.h"
#include "vk_semaphore.h"
#include "native/payload.h"
#include "util/os_time.h"

static uint32_t *slot(struct vk_sync *sync)
{
    return &vk_sync_as_drm_syncobj(sync)->syncobj;
}

static VkResult init(struct vk_device *device, struct vk_sync *sync, uint64_t initial)
{
    struct nn_sync op = {
        .op = NN_CREATE, .timeline = !!(sync->flags & VK_SYNC_IS_TIMELINE), .value = initial,
    };
    int ret = nn_sync(&op);
    if (ret)
        return ret == -3 ? VK_ERROR_DEVICE_LOST : VK_ERROR_OUT_OF_DEVICE_MEMORY;
    *slot(sync) = op.handle;
    return VK_SUCCESS;
}

void vk_drm_syncobj_finish(struct vk_device *device, struct vk_sync *sync)
{
    struct nn_sync op = { .op = NN_DESTROY, .handle = *slot(sync) };
    if (nn_sync(&op))
        vk_device_set_lost(device, "Invalid private sync object");
}

static VkResult set(struct vk_sync *sync, uint64_t value)
{
    struct nn_sync op = {
        .op = NN_SET, .handle = *slot(sync),
        .timeline = !!(sync->flags & VK_SYNC_IS_TIMELINE), .value = value,
    };
    return nn_sync(&op) ? VK_ERROR_DEVICE_LOST : VK_SUCCESS;
}

static VkResult reset(struct vk_device *device, struct vk_sync *sync)
{
    return set(sync, 0);
}

static VkResult signal_sync(struct vk_device *device, struct vk_sync *sync, uint64_t value)
{
    return set(sync, (sync->flags & VK_SYNC_IS_TIMELINE) ? value : 1);
}

static VkResult query(struct vk_device *device, struct vk_sync *sync, uint64_t *value)
{
    struct nn_sync op = { .op = NN_QUERY, .handle = *slot(sync) };
    if (nn_sync(&op) || op.timeline != !!(sync->flags & VK_SYNC_IS_TIMELINE))
        return VK_ERROR_DEVICE_LOST;
    *value = op.value;
    return VK_SUCCESS;
}

// A SYNC_FD export transfers a copy. The guest has already enqueued a
// separate queue completion for the exported payload. Resetting a source
// that has yet to be submitted must also prevent the deferred signal from
// re-signaling its new payload. No hardware work is cancelled. The queue
// and its deferred list belong exclusively to the current producer.
static VkResult consume_binary(struct vk_device *device, struct vk_sync *sync)
{
    if (device->submit_mode != VK_QUEUE_SUBMIT_MODE_DEFERRED ||
        (sync->flags & VK_SYNC_IS_TIMELINE))
        return VK_ERROR_INVALID_EXTERNAL_HANDLE;

    struct vk_queue_submit *pending = NULL;
    uint32_t index = 0;
    vk_foreach_queue(queue, device) {
        list_for_each_entry(struct vk_queue_submit, submit, &queue->submit.submits, link) {
            for (uint32_t i = 0; i < submit->wait_count; ++i)
                if (submit->waits[i].sync == sync)
                    return VK_ERROR_INVALID_EXTERNAL_HANDLE;
            for (uint32_t i = 0; i < submit->signal_count; ++i) {
                if (submit->signals[i].sync != sync)
                    continue;
                if (pending || submit->_signal_points)
                    return VK_ERROR_INVALID_EXTERNAL_HANDLE;
                pending = submit;
                index = i;
            }
        }
    }
    uint64_t value;
    VkResult result = query(device, sync, &value);
    if (result != VK_SUCCESS)
        return result;
    if (pending) {
        if (value)
            return VK_ERROR_INVALID_EXTERNAL_HANDLE;
        // The payload already has value zero. Leave the command buffers,
        // dependencies and every other signal (including the copy) intact.
        --pending->signal_count;
        for (uint32_t i = index; i < pending->signal_count; ++i)
            pending->signals[i] = pending->signals[i + 1];
        return VK_SUCCESS;
    }
    return value ? reset(device, sync) : VK_ERROR_INVALID_EXTERNAL_HANDLE;
}

VkResult nn_consume_fence(VkDevice dev, VkFence handle)
{
    VK_FROM_HANDLE(vk_device, device, dev);
    VK_FROM_HANDLE(vk_fence, fence, handle);
    if (!fence || fence->base.device != device || fence->temporary)
        return VK_ERROR_INVALID_EXTERNAL_HANDLE;
    return consume_binary(device, &fence->permanent);
}

VkResult nn_consume_semaphore(VkDevice dev, VkSemaphore handle)
{
    VK_FROM_HANDLE(vk_device, device, dev);
    VK_FROM_HANDLE(vk_semaphore, sem, handle);
    if (!sem || sem->base.device != device || sem->type != VK_SEMAPHORE_TYPE_BINARY)
        return VK_ERROR_INVALID_EXTERNAL_HANDLE;
    if (sem->temporary) {
        vk_semaphore_reset_temporary(device, sem);
        return VK_SUCCESS;
    }
    return consume_binary(device, &sem->permanent);
}

// Venus submits this operation only after waiting for the imported
// sync_file in the guest. A normal queue wait restores the permanent
// payload through Mesa's existing temporary semaphore handling.
VkResult nn_import_ready_semaphore(VkDevice dev, VkSemaphore handle)
{
    VK_FROM_HANDLE(vk_device, device, dev);
    VK_FROM_HANDLE(vk_semaphore, sem, handle);
    if (!sem || sem->base.device != device || sem->type != VK_SEMAPHORE_TYPE_BINARY)
        return VK_ERROR_INVALID_EXTERNAL_HANDLE;
    struct vk_sync *ready;
    VkResult result = vk_sync_create(device, sem->permanent.type, 0, 1, &ready);
    if (result == VK_SUCCESS) {
        vk_semaphore_reset_temporary(device, sem);
        sem->temporary = ready;
    }
    return result;
}

static VkResult move(struct vk_device *device, struct vk_sync *dst, struct vk_sync *src)
{
    if ((src->flags | dst->flags) & (VK_SYNC_IS_TIMELINE | VK_SYNC_IS_SHARED))
        return VK_ERROR_FEATURE_NOT_PRESENT;
    VkResult result = reset(device, dst);
    if (result == VK_SUCCESS) {
        uint32_t tmp = *slot(dst);
        *slot(dst) = *slot(src);
        *slot(src) = tmp;
    }
    return result;
}

static VkResult wait_many(struct vk_device *device, uint32_t count,
                          const struct vk_sync_wait *waits,
                          enum vk_sync_wait_flags flags, uint64_t deadline)
{
    uint32_t ready = 0;
    for (uint32_t i = 0; i < count; i++) {
        uint64_t value;
        VkResult result = query(device, waits[i].sync, &value);
        if (result != VK_SUCCESS)
            return result;
        ready += (waits[i].sync->flags & VK_SYNC_IS_TIMELINE)
            ? value >= waits[i].wait_value : value != 0;
    }
    if (ready == count || (ready && (flags & VK_SYNC_WAIT_ANY)))
        return VK_SUCCESS;
    // The resident producer executes one synchronous queue. No other
    // thread can signal on this VM while it is in a CPU wait. Refuse an
    // unresolved future dependency, never spin or fabricate completion.
    return deadline <= (uint64_t)os_time_get_nano() ? VK_TIMEOUT : VK_ERROR_FEATURE_NOT_PRESENT;
}

VkResult vk_drm_syncobj_copy_payloads(struct vk_device *device,
                                      uint32_t wait_count, const struct vk_sync_wait *waits,
                                      uint32_t signal_count, const struct vk_sync_signal *signals)
{
    VkResult result = wait_many(device, wait_count, waits, 0, UINT64_MAX);
    for (uint32_t i = 0; i < signal_count && result == VK_SUCCESS; i++)
        result = signal_sync(device, signals[i].sync, signals[i].signal_value);
    return result;
}

struct vk_sync_type vk_drm_syncobj_get_type(int unused)
{
    return (struct vk_sync_type) {
        .size = sizeof(struct vk_drm_syncobj),
        .features = VK_SYNC_FEATURE_BINARY | VK_SYNC_FEATURE_TIMELINE |
                    VK_SYNC_FEATURE_GPU_WAIT | VK_SYNC_FEATURE_GPU_MULTI_WAIT |
                    VK_SYNC_FEATURE_CPU_WAIT | VK_SYNC_FEATURE_CPU_RESET |
                    VK_SYNC_FEATURE_CPU_SIGNAL | VK_SYNC_FEATURE_WAIT_ANY |
                    VK_SYNC_FEATURE_WAIT_PENDING,
        .init = init, .finish = vk_drm_syncobj_finish,
        .signal = signal_sync, .reset = reset, .get_value = query,
        .move = move, .wait_many = wait_many,
    };
}
