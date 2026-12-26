/* Host-only observer for the pinned Mesa DRM test library. No Intel
 * commands execute here. Inspect the producer's native ioctl structures
 * before the no-op handler returns, without changing the ICD or driver. */
#define drm_shim_driver_init init_test_device
#include "intel/tools/intel_noop_drm_shim.c"
#undef drm_shim_driver_init
#include "util/hash_table.h"
#include <inttypes.h>
#include <unistd.h>

static int record_exec(int fd, unsigned long request, void *arg)
{
    const struct drm_i915_gem_execbuffer2 *exec = arg;
    const struct drm_i915_gem_exec_object2 *objects = (void *)(uintptr_t)exec->buffers_ptr;
    struct shim_fd *file = drm_shim_fd_lookup(fd);
    if (!file || !exec->buffer_count || exec->buffer_count > 256)
        abort();
    const struct drm_i915_gem_exec_fence *syncs = (void *)(uintptr_t)exec->cliprects_ptr;
    uint64_t count = exec->num_cliprects;
    const uint64_t *points = NULL;
    if (exec->flags & I915_EXEC_USE_EXTENSIONS) {
        const struct drm_i915_gem_execbuffer_ext_timeline_fences *ext =
            (void *)(uintptr_t)exec->cliprects_ptr;
        if (count || !ext || ext->base.name != DRM_I915_GEM_EXECBUFFER_EXT_TIMELINE_FENCES ||
            ext->base.next_extension || ext->base.flags)
            abort();
        count = ext->fence_count;
        syncs = (void *)(uintptr_t)ext->handles_ptr;
        points = (void *)(uintptr_t)ext->values_ptr;
    }
    if (count > 256 || exec->DR1 || exec->DR4 || exec->rsvd2)
        abort();
    flockfile(stderr);
    fprintf(stderr, "NNM EXEC %llx %llx %x %x %x %" PRIx64 "\n",
            (unsigned long long)exec->rsvd1, (unsigned long long)exec->flags,
            exec->batch_start_offset, exec->batch_len, exec->buffer_count, count);
    for (uint32_t i = 0; i < exec->buffer_count; ++i) {
        const struct drm_i915_gem_exec_object2 *obj = objects + i;
        // Observe without mutating the shim's reference counts. The
        // submitter owns these handles until the ioctl has returned.
        mtx_lock(&file->handle_lock);
        struct hash_entry *entry = _mesa_hash_table_search(
            file->handles, (void *)(uintptr_t)obj->handle);
        if (!entry || obj->relocation_count || obj->relocs_ptr || obj->rsvd1 || obj->rsvd2)
            abort();
        const struct shim_bo *bo = entry->data;
        uint32_t size = bo->size;
        uint64_t address = bo->mem_addr;
        mtx_unlock(&file->handle_lock);
        fprintf(stderr, "NNM BO %x %x %llx %llx %llx\n",
                obj->handle, size, (unsigned long long)obj->offset,
                (unsigned long long)obj->flags, (unsigned long long)obj->alignment);
        if (i + 1 == exec->buffer_count) {
            uint32_t start = exec->batch_start_offset;
            uint32_t bytes = exec->batch_len ? exec->batch_len : size - start;
            if (start > size || bytes > size - start || bytes > (1u << 20))
                abort();
            uint32_t *words = malloc(bytes);
            if (!words || bytes % 4 ||
                pread(shim_device.mem_fd, words, bytes, address + start) != bytes)
                abort();
            fputs("NNM BATCH", stderr);
            for (unsigned j = 0; j < bytes / 4; ++j)
                fprintf(stderr, " %x", words[j]);
            fputc('\n', stderr);
            free(words);
        }
    }
    for (uint64_t i = 0; i < count; i++)
        fprintf(stderr, "NNM SYNC %x %x %" PRIx64 "\n",
                syncs[i].handle, syncs[i].flags, points ? points[i] : UINT64_C(0));
    funlockfile(stderr);
    return i915_ioctl_noop(fd, request, arg);
}

void drm_shim_driver_init(void);
void drm_shim_driver_init(void)
{
    init_test_device();
    driver_ioctls[DRM_I915_GEM_EXECBUFFER2] = record_exec;
}
