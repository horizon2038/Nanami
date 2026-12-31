/* Private driver ABI. The caller serializes one context, not the device.
 * Shared resource storage stays owned by the caller until detach/destroy.
 * Every successful map has one release callback, also on implicit teardown. */
#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

struct vkr_context;
typedef void (*nn_vkr_retire)(uint32_t, uint32_t, uint64_t);
typedef void (*nn_vkr_release)(void *, void *, size_t);
size_t nn_vkr_caps(void *dst, size_t bytes);
struct vkr_context *nn_vkr_create(uint32_t id, nn_vkr_retire retire);
void nn_vkr_destroy(struct vkr_context *);
bool nn_vkr_submit(struct vkr_context *, const void *commands, size_t bytes);
bool nn_vkr_fence(struct vkr_context *, uint32_t ring, uint64_t id);
/* Queue-specific completion on the private stream. Low half of the
 * poll result is success, high half is failure. Taking a result releases
 * its bit. Closing is terminal and may only cancel unsubmitted work. */
uint32_t nn_vkr_defer(struct vkr_context *, uint32_t ring);
uint64_t nn_vkr_poll(struct vkr_context *, bool take, bool closing);
bool nn_vkr_attach(struct vkr_context *, uint32_t resource, void *data, size_t bytes);
bool nn_vkr_detach(struct vkr_context *, uint32_t resource);
void *nn_vkr_map(struct vkr_context *, uint64_t blob, size_t bytes,
                 nn_vkr_release release, void *cookie);
bool nn_vkr_unmap(struct vkr_context *, uint64_t blob);
uint32_t nn_vkr_share_types(struct vkr_context *, uint64_t blob);
#ifdef NN_PRIVATE_IMPORT
uint32_t nn_vkr_export_bo(struct vkr_context *, uint64_t blob, size_t bytes, uint32_t *memory_types);
#endif
