// Private platform callbacks. No IPC or guest pointers cross this ABI.
#ifndef NANAMI_INTEL_RUNTIME_H
#define NANAMI_INTEL_RUNTIME_H
#include <stdint.h>
#include <stddef.h>

struct nn_system {
    uint32_t version, bytes;
    // Allocate, resize, or release. Always preserve alignment.
    void *(*resize)(void *, size_t, size_t, size_t);
    uint64_t (*now_ns)(void);
    void (*write)(const void *, size_t);
    void (*fatal)(long);
    void (*unsupported)(long);
};
_Static_assert(sizeof(struct nn_system) == 48, "native system");

__attribute__((visibility("default")))
int nanami_intel_init(const struct nn_system *);

extern struct nn_system nn_system;
_Noreturn void nn_fatal(long reason);
#endif
