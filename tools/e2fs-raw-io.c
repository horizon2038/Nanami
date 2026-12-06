/* Keep e2fsprogs' sync barriers when using macOS raw disk devices. */
#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/disk.h>
#include <sys/ioctl.h>
#include <sys/stat.h>
#include <unistd.h>

__attribute__((constructor))
static void confirm_loaded(void)
{
    if (getenv("NANAMI_E2FS_RAW_IO_CHECK") != NULL)
    {
        fputs("NANAMI_E2FS_RAW_IO_READY\n", stderr);
    }
}

static int raw_fsync(int descriptor)
{
    struct stat info;
    if (fstat(descriptor, &info) != 0)
    {
        return -1;
    }
    if (!S_ISCHR(info.st_mode))
    {
        return fsync(descriptor);
    }

    uint32_t sector_bytes = 0;
    if (ioctl(descriptor, DKIOCGETBLOCKSIZE, &sector_bytes) != 0)
    {
        return -1;
    }
    if (sector_bytes != 512)
    {
        errno = EINVAL;
        return -1;
    }
    int result = ioctl(descriptor, DKIOCSYNCHRONIZECACHE);
    int error = errno;
    if (getenv("NANAMI_E2FS_SYNC_TRACE") != NULL)
    {
        fprintf(stderr, "[e2fs-raw-io] disk cache sync: %d\n", result);
    }
    errno = error;
    return result;
}

/* dyld leaves references from this image bound to the original fsync. */
__attribute__((used, section("__DATA,__interpose")))
static const struct
{
    const void *replacement;
    const void *original;
} fsync_interposition = {(const void *)raw_fsync, (const void *)fsync};
