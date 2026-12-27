// The table is scoped to one trusted producer. No process-wide device,
// fallback ioctl, reentrancy, or cross-thread borrowing of Rust VM state.
#include "nanami_intel.h"
#include "drm-uapi/i915_drm.h"
#include <errno.h>
#include <stdlib.h>
#include <sys/mman.h>

_Static_assert(sizeof(struct drm_i915_gem_exec_object2) == 56 &&
               offsetof(struct drm_i915_gem_exec_object2, offset) == 24 &&
               offsetof(struct drm_i915_gem_exec_object2, flags) == 32,
               "Binding must match Mesa's softpin layout");

static _Thread_local const struct nn_intel *device;
static _Thread_local const struct nn_physical *inventory;
static _Thread_local uint32_t open_context;
static _Thread_local int lost;

const struct nn_physical *nn_physical(void)
{
    return device && !lost ? inventory : NULL;
}

uint32_t nn_open_context(void)
{
    if (open_context || !nn_physical())
        return 0;
    return open_context = inventory->context;
}

int nn_close_context(uint32_t context)
{
    if (!device || !open_context || context != open_context)
        return 0;
    open_context = 0;
    return 1;
}

int nanami_intel_step(const struct nn_intel *api, const struct nn_physical *physical,
                      struct nn_session *session, nn_consumer consume, void *arg)
{
    if (!physical || !physical->context || !physical->budget ||
        !api || api->version != 3 || api->bytes != sizeof(*api) || !api->resource ||
        !physical->timestamp_hz || physical->reserved ||
        !api->state || !api->create || !api->close || !api->map || !api->unmap ||
        !api->sync || !api->execute || !api->wait || !consume || device)
        return -1;
    if (!session || (session->context && session->context != physical->context))
        return -1;
    inventory = physical;
    open_context = session->context;
    device = api;
    lost = session->lost;
    int result = consume(arg);
    device = NULL;
    inventory = NULL;
    session->context = open_context;
    session->lost = lost;
    open_context = 0;
    return lost ? -3 : result;
}

int nanami_intel_run(const struct nn_intel *api, const struct nn_physical *physical,
                     nn_consumer consume, void *arg)
{
    struct nn_session session = {0};
    int result = nanami_intel_step(api, physical, &session, consume, arg);
    return session.context ? -3 : result;
}

uint32_t nn_create(uint64_t size, uint64_t *actual)
{
    uint32_t handle;
    if (!device || lost || device->create(device->state, &size, &handle))
        return 0;
    if (actual)
        *actual = size;
    return handle;
}

int nn_resource_info(uint32_t id, uint64_t *bytes, uint32_t *memory_types)
{
    struct nn_resource request = { .id = id };
    if (!device || lost || device->resource(device->state, &request))
        return -1;
    *bytes = request.bytes;
    *memory_types = request.memory_type;
    return 0;
}

uint32_t nn_import(uint32_t id, uint64_t bytes, uint32_t memory_type)
{
    struct nn_resource request = {
        .id = id, .op = 1, .bytes = bytes, .memory_type = memory_type,
    };
    if (!device || lost || device->resource(device->state, &request))
        return 0;
    return request.handle;
}

void nn_close(uint32_t handle)
{
    if (!device || device->close(device->state, handle))
        lost = 1;
}

void *nn_map(uint32_t handle, uint64_t offset, uint64_t bytes)
{
    void *mapping = device && !lost ? device->map(device->state, handle, offset, bytes) : NULL;
    return mapping ? mapping : MAP_FAILED;
}

int nn_unmap(void *ptr, uint64_t bytes)
{
    if (!device || device->unmap(device->state, ptr, bytes)) {
        lost = 1;
        return -1;
    }
    return 0;
}

int nn_sync(struct nn_sync *op)
{
    if (!device || (lost && op->op != NN_DESTROY))
        return -3;
    int ret = device->sync(device->state, op);
    if (ret == -3 || (op->op == NN_DESTROY && ret))
        lost = 1;
    return ret;
}

static int fail(int error)
{
    errno = error;
    return -1;
}

int nn_wait(uint32_t handle)
{
    if (!device || lost || device->wait(device->state, handle))
        return fail(EIO);
    return 0;
}

// Borrow the producer's object table without copying command or state data.
// Decode only the two fence layouts actually supported by the driver.
int nn_execute(const struct drm_i915_gem_execbuffer2 *e)
{
    if (!device || lost || !open_context || open_context != e->rsvd1)
        return fail(EIO);
    const uint64_t base = I915_EXEC_NO_RELOC | I915_EXEC_HANDLE_LUT;
    const uint64_t mode = e->flags & (I915_EXEC_FENCE_ARRAY | I915_EXEC_USE_EXTENSIONS);
    if (e->flags != (base | mode) || mode == (I915_EXEC_FENCE_ARRAY | I915_EXEC_USE_EXTENSIONS) ||
        e->DR1 || e->DR4 || e->rsvd2 || e->rsvd1 > UINT32_MAX ||
        !e->buffer_count || !e->buffers_ptr)
        return fail(EINVAL);

    uint64_t n = e->num_cliprects;
    const struct drm_i915_gem_exec_fence *fences = (void *)(uintptr_t)e->cliprects_ptr;
    const uint64_t *values = NULL;
    if (mode == I915_EXEC_USE_EXTENSIONS) {
        const struct drm_i915_gem_execbuffer_ext_timeline_fences *ext =
            (void *)(uintptr_t)e->cliprects_ptr;
        if (n || !ext || ext->base.name != DRM_I915_GEM_EXECBUFFER_EXT_TIMELINE_FENCES ||
            ext->base.flags || ext->base.next_extension || !ext->values_ptr)
            return fail(EINVAL);
        for (size_t i = 0; i < sizeof(ext->base.rsvd) / sizeof(ext->base.rsvd[0]); i++)
            if (ext->base.rsvd[i])
                return fail(EINVAL);
        n = ext->fence_count;
        fences = (void *)(uintptr_t)ext->handles_ptr;
        values = (void *)(uintptr_t)ext->values_ptr;
    }
    if (n > UINT32_MAX || (!!mode != !!n) || (!!fences != !!n))
        return fail(EINVAL);
    struct nn_point small[8];
    struct nn_point *points = n <= 8 ? small : calloc(n, sizeof(*points));
    if (!points)
        return fail(ENOMEM);
    for (uint32_t i = 0; i < n; i++)
        points[i] = (struct nn_point){ fences[i].handle, fences[i].flags, values ? values[i] : 0 };
    struct nn_packet packet = {
        .context = e->rsvd1, .flags = e->flags,
        .batch_start = e->batch_start_offset, .batch_length = e->batch_len,
        .objects = (void *)(uintptr_t)e->buffers_ptr, .object_count = e->buffer_count,
        .points = points, .point_count = n,
    };
    int ret = device->execute(device->state, &packet);
    if (points != small)
        free(points);
    if (ret == -3)
        lost = 1;
    return ret ? fail(ret == 1 ? EAGAIN : ret == -1 ? EINVAL : EIO) : 0;
}
