// Mesa and private libc use the same process-local TLSF heap as the driver.
// Store enough information to reconstruct the exact Rust allocation layout.
#include "runtime.h"
#include <errno.h>
#include <stdlib.h>
#include <string.h>

struct layout {
    size_t size, alignment;
};

static void *resize(void *p, size_t size, size_t align)
{
    struct layout *prev = p ? (struct layout *)p - 1 : NULL;
    if (prev)
        align = prev->alignment;
    if (align < _Alignof(max_align_t))
        align = _Alignof(max_align_t);
    _Static_assert(_Alignof(max_align_t) >= sizeof(struct layout), "header");
    if (align > PTRDIFF_MAX || size > PTRDIFF_MAX - align) {
        errno = ENOMEM;
        return NULL;
    }
    void *base = nn_system.resize(p ? (char *)p - align : NULL,
                                 prev ? prev->size + align : 0, align,
                                 p && size == 0 ? 0 : size + align);
    if (!base) {
        if (!p || size)
            errno = ENOMEM;
        return NULL;
    }
    struct layout *next = (struct layout *)((char *)base + align) - 1;
    *next = (struct layout){ size, align };
    return next + 1;
}

void *malloc(size_t size)
{
    return resize(NULL, size, 0);
}

void *calloc(size_t count, size_t size)
{
    size_t total;
    if (__builtin_mul_overflow(count, size, &total)) {
        errno = ENOMEM;
        return NULL;
    }
    void *p = resize(NULL, total, 0);
    return p ? memset(p, 0, total) : NULL;
}

void *realloc(void *p, size_t size)
{
    return resize(p, size, 0);
}

void free(void *p)
{
    if (p)
        resize(p, 0, 0);
}

void *aligned_alloc(size_t alignment, size_t size)
{
    if (!alignment || (alignment & (alignment - 1))) {
        errno = EINVAL;
        return NULL;
    }
    return resize(NULL, size, alignment);
}

size_t malloc_usable_size(void *p)
{
    return p ? ((struct layout *)p)[-1].size : 0;
}

// musl's internal calls must never select its default brk/mmap allocator.
extern __typeof__(malloc) __libc_malloc __attribute__((alias("malloc")));
extern __typeof__(malloc) __libc_malloc_impl __attribute__((alias("malloc")));
extern __typeof__(calloc) __libc_calloc __attribute__((alias("calloc")));
extern __typeof__(realloc) __libc_realloc __attribute__((alias("realloc")));
extern __typeof__(free) __libc_free __attribute__((alias("free")));
