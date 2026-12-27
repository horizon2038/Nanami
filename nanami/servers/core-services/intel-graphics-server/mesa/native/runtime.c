// Freestanding musl environment for the trusted producer. One execution
// thread owns a device. No FS switch, Linux ABI, or thread creation.
#define _GNU_SOURCE
#include "runtime.h"
#include <elf.h>
#include <errno.h>
#include <linux/futex.h>
#include <pthread.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <sys/uio.h>
#include <time.h>

struct nn_system nn_system;
uintptr_t nn_thread_pointer;
void *__dso_handle = &__dso_handle;
extern void (*const nn_init_start[])(void), (*const nn_init_end[])(void);

int __set_thread_area(void *p)
{
    nn_thread_pointer = (uintptr_t)p;
    return 1; // musl __init_tp: no clone support
}

_Noreturn void nn_fatal(long reason)
{
    if (nn_system.fatal)
        nn_system.fatal(reason);
    __builtin_trap();
}

_Noreturn void abort(void)
{
    nn_fatal(-ECANCELED);
}

// LLVM emutls ABI. Storage lasts for the lifetime of the driver process.
struct tls_key {
    uintptr_t size, align;
    void *value;
    const void *initial;
};
void *__emutls_get_address(struct tls_key *key)
{
    if (!key->value) {
        void *p = aligned_alloc(key->align, key->size);
        if (!p)
            nn_fatal(-ENOMEM);
        if (key->initial)
            memcpy(p, key->initial, key->size);
        else
            memset(p, 0, key->size);
        key->value = p;
    }
    return key->value;
}

extern void __init_libc(char **, char *);

int nanami_intel_init(const struct nn_system *api)
{
    if (nn_thread_pointer || !api || api->version != 1 || api->bytes != sizeof(*api) ||
        !api->resize || !api->now_ns || !api->write || !api->fatal)
        return -1;
    nn_system = *api;
    static struct {
        char *envp[1];
        uintptr_t aux[4];
    } startup = { { NULL }, { AT_PAGESZ, 4096, AT_NULL, 0 } };
    __init_libc(startup.envp, "intel-graphics-server");
    if (!nn_thread_pointer)
        return -1;
    for (void (*const *p)(void) = nn_init_start; p != nn_init_end; ++p)
        (*p)();
    return 0;
}

// Thread creation is a recoverable error for optional Mesa workers.
int pthread_create(pthread_t *thread, const pthread_attr_t *attr,
                   void *(*entry)(void *), void *arg)
{
    return EAGAIN;
}

int pthread_cancel(pthread_t thread)
{
    return ENOTSUP;
}

long nn_os(long op, long a, long b, long c, long d, long e, long f)
{
    switch (op) {
    case SYS_gettid:
    case SYS_getpid:
    case SYS_set_tid_address:
        return 1; // local libc thread namespace
    case SYS_futex:
        // Mesa publishes state-table growth and once-completion via
        // FUTEX_WAKE. This process has one producer and no sleeping peers.
        if ((b & ~FUTEX_PRIVATE_FLAG) == FUTEX_WAKE)
            return 0;
        if ((b & ~FUTEX_PRIVATE_FLAG) == FUTEX_WAIT) {
            if (__atomic_load_n((int *)a, __ATOMIC_ACQUIRE) != (int)c)
                return -EAGAIN;
            // A blocking wait for the sole execution thread is a bug.
            nn_fatal(-EDEADLK);
        }
        return -ENOSYS;
    case SYS_clock_gettime: {
        if (a != CLOCK_MONOTONIC && a != CLOCK_MONOTONIC_RAW &&
            a != CLOCK_BOOTTIME && a != CLOCK_MONOTONIC_COARSE)
            return -EINVAL;
        uint64_t ns = nn_system.now_ns();
        if (ns == UINT64_MAX)
            return -EIO;
        *(struct timespec *)b = (struct timespec){ ns / 1000000000, ns % 1000000000 };
        return 0;
    }
    case SYS_write:
    case SYS_writev: {
        if (a != 1 && a != 2)
            return -EBADF;
        struct iovec direct = { (void *)b, c };
        const struct iovec *iov = op == SYS_write ? &direct : (void *)b;
        long count = op == SYS_write ? 1 : c;
        long written = 0;
        for (long i = 0; i < count; i++) {
            if (iov[i].iov_len)
                nn_system.write(iov[i].iov_base, iov[i].iov_len);
            written += iov[i].iov_len;
        }
        return written;
    }
    case SYS_exit:
    case SYS_exit_group:
        nn_fatal(a);
    default:
        if (nn_system.unsupported)
            nn_system.unsupported(op);
        return -ENOSYS;
    }
}
