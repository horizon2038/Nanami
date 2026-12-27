// Private contract with intel-graphics-server/src/mesa/abi.rs, 64-bit.
// Only the resident ICD can call these functions, on its owning VM thread.
// The producer must stop CPU access during execution and after device loss.
#ifndef NANAMI_INTEL_H
#define NANAMI_INTEL_H

#include <stddef.h>
#include <stdint.h>

struct drm_i915_gem_exec_object2;
struct drm_i915_gem_execbuffer2;

struct nn_physical {
    uint64_t budget, address;
    uint32_t context;
    uint16_t device;
    uint8_t revision, generation;
    uint8_t topology[32];
    uint32_t timestamp_hz, reserved;
};
_Static_assert(sizeof(struct nn_physical) == 64 && offsetof(struct nn_physical, topology) == 24 &&
               offsetof(struct nn_physical, timestamp_hz) == 56,
               "Intel inventory");

struct nn_point {
    uint32_t handle, flags;
    uint64_t value;
};

struct nn_packet {
    uint32_t context, object_count;
    uint64_t flags;
    uint32_t batch_start, batch_length;
    const struct drm_i915_gem_exec_object2 *objects;
    const struct nn_point *points;
    uint32_t point_count, reserved;
};

enum { NN_CREATE = 1, NN_DESTROY, NN_QUERY, NN_SET };
struct nn_sync {
    uint32_t op, handle, timeline, reserved;
    uint64_t value;
};

struct nn_resource {
    uint32_t id, op;
    uint64_t bytes;
    uint32_t memory_type, handle;
};

struct nn_intel {
    uint32_t version, bytes;
    void *state;
    int (*create)(void *, uint64_t *, uint32_t *);
    int (*close)(void *, uint32_t);
    void *(*map)(void *, uint32_t, uint64_t, uint64_t);
    int (*unmap)(void *, void *, uint64_t);
    int (*sync)(void *, struct nn_sync *);
    int (*execute)(void *, const struct nn_packet *);
    int (*wait)(void *, uint32_t);
    int (*resource)(void *, struct nn_resource *);
};

_Static_assert(sizeof(struct nn_point) == 16, "point");
_Static_assert(sizeof(struct nn_packet) == 48 && offsetof(struct nn_packet, objects) == 24,
               "packet");
_Static_assert(sizeof(struct nn_sync) == 24, "sync");
_Static_assert(sizeof(struct nn_resource) == 24, "resource");
_Static_assert(sizeof(struct nn_intel) == 80 && offsetof(struct nn_intel, execute) == 56,
               "device callbacks");

typedef int (*nn_consumer)(void *);
// Persistent producer state. Do not retain any pointer to an API table
// or VM borrow across service receives.
struct nn_session {
    uint32_t context;
    int lost;
};
__attribute__((visibility("default")))
int nanami_intel_step(const struct nn_intel *, const struct nn_physical *,
                      struct nn_session *, nn_consumer, void *);
__attribute__((visibility("default")))
int nanami_intel_run(const struct nn_intel *, const struct nn_physical *, nn_consumer, void *);

const struct nn_physical *nn_physical(void);
struct intel_device_info;
int nn_topology(struct intel_device_info *, const struct nn_physical *);
uint32_t nn_open_context(void);
int nn_close_context(uint32_t);

uint32_t nn_create(uint64_t size, uint64_t *actual);
int nn_resource_info(uint32_t id, uint64_t *bytes, uint32_t *memory_types);
uint32_t nn_import(uint32_t id, uint64_t bytes, uint32_t memory_type);
void nn_close(uint32_t handle);
void *nn_map(uint32_t handle, uint64_t offset, uint64_t bytes);
int nn_unmap(void *ptr, uint64_t bytes);
int nn_sync(struct nn_sync *op);
int nn_wait(uint32_t handle);
int nn_execute(const struct drm_i915_gem_execbuffer2 *exec);

#endif
